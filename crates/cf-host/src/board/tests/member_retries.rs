//! Host-level regressions for independent routing and owner recovery. All data is
//! disposable. The host sees real dispatch calls, file-backed stores and synthetic
//! refusal evidence. Unix tests additionally observe child processes via Stand.

use super::*;
use cf_ledger::project_incarnation_receipt_scope;
use cf_proto::{board::task_label, Availability, BlockAction, RetryKey, TaskState};

fn person(rt: &Arc<BoardRuntime>, op: &str, call: BoardCall) -> Result<BoardReply, BoardError> {
    rt.handle(None, Some("p"), None, Some(op), call)
}

fn blocked(rt: &BoardRuntime, member: i64) -> (RetryKey, Option<String>, Option<u64>, Vec<BlockAction>) {
    let member = rt.board.ledger().member(member).unwrap().unwrap();
    let shown = rt.member_view(&member, Viewer::Person).unwrap();
    let Availability::Blocked { key, task, retry_at_ms, actions, .. } = shown.availability else {
        panic!("expected a block: {shown:?}");
    };
    (key, task, retry_at_ms, actions)
}

fn schedule(key: RetryKey, at_ms: Option<u64>) -> BoardCall {
    BoardCall::MemberRetrySchedule { name: "w1".into(), key, at_ms }
}

fn new_task(assignee: Option<&str>, needs: Option<Vec<String>>) -> BoardCall {
    BoardCall::TaskNew {
        title: "Work".into(),
        brief: "Do the work.".into(),
        assignee: assignee.map(str::to_owned),
        role: assignee.is_none().then_some(MemberRole::Worker),
        tier: assignee.is_none().then_some(Tier::Standard),
        needs,
        after: None,
        for_feature: None,
        checks: None,
        blind: false,
    }
}

fn held(rt: &BoardRuntime, p: &cf_ledger::Project, name: &str) -> PaneKey {
    let member = member_on(rt, p, name, MemberRole::Worker, "mock", None);
    let key = routed_task_on(rt, p, &member);
    block_on(rt.board.ledger(), key);
    proven_stop(rt.board.ledger(), key);
    key
}

fn with_harnesses(tmp: &Path, clock: Arc<ManualClock>) -> Arc<BoardRuntime> {
    make_runtime_with(tmp, clock, vec![Arc::new(MockHarness("mock")), Arc::new(MockHarness("other"))])
}

fn switch(name: &str) -> BoardCall {
    BoardCall::MemberSwitch {
        name: name.into(),
        harness: "other".into(),
        model: None,
        effort: None,
        read: None,
        now: true,
        skip_history: false,
    }
}

/// A coordinator that actually owns the work can route it. Direct name and
/// owner-control requests on the very same grant must have zero effects.
#[tokio::test]
async fn chief_and_lead_may_route_owned_work_but_cannot_direct_or_retry_it() {
    for role in [MemberRole::Chief, MemberRole::Lead] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = with_harnesses(tmp.path(), Arc::new(ManualClock::at(NOW)));
        let p = project_with_chief(&rt, tmp.path(), "p");
        let l = rt.board.ledger();
        let lead = member_on(&rt, &p, "lead", MemberRole::Lead, "mock", None);
        let chief = l.chief(p.id).unwrap().unwrap();
        let coordinator = if role == MemberRole::Lead {
            routed_task_on(&rt, &p, &lead);
            &lead
        } else {
            &chief
        };
        let pass = issue_grant(&rt, coordinator, None, "coordinator");
        let coordinator_scope = format!("m:{}", coordinator.id);
        let recovery_scope = project_incarnation_receipt_scope(&p, &coordinator_scope);
        let owner_scope = project_incarnation_receipt_scope(&p, "person");
        let grant = |op: &str, call| rt.handle(Some(&pass), Some("p"), None, Some(op), call);
        let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
        let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None);
        let BoardReply::Task { task } = grant("route", new_task(None, None)).unwrap() else { panic!() };
        assert_eq!(task.assignee.as_deref(), Some("w1"));
        let id = cf_proto::board::parse_label('T', &task.id).unwrap();
        let key = PaneKey { member: w1.id, task: Some(id) };
        block_on(l, key);
        proven_stop(l, key);
        let initial = blocked(&rt, w1.id).0;
        person(&rt, "schedule", schedule(initial, Some(NOW + 1000))).unwrap();
        let active = blocked(&rt, w1.id).0;
        let snapshot = || {
            (
                l.tasks(p.id).unwrap(),
                l.messages_of(p.id).unwrap(),
                l.member_block(w1.id).unwrap(),
                l.pending_handoff_get(id).unwrap(),
                l.refusal_provenance_of_task(id).unwrap(),
                l.member(lead.id).unwrap().unwrap().harness,
                l.member(w1.id).unwrap().unwrap().harness,
                rt.slots().values().filter(|s| s.live.is_some()).count(),
            )
        };
        let before = snapshot();
        let named_with_route = BoardCall::TaskAssign {
            task_id: task.id.clone(),
            member: Some("w2".into()),
            role: Some(MemberRole::Worker),
            tier: Some(Tier::Standard),
        };
        let forbidden = [
            new_task(Some("w2"), None),
            assign_to(&task.id, "w2"),
            named_with_route.clone(),
            BoardCall::MemberChange {
                name: "w1".into(),
                new_name: None,
                harness: "other".into(),
                model: None,
                effort: None,
                read: None,
                args: vec![],
            },
            switch("lead"),
            BoardCall::MemberSwitchNow { name: "lead".into() },
            retry_call(l, w1.id),
            schedule(active, Some(NOW + 2000)),
            BoardCall::MemberRetryCancel { name: "w1".into(), key: active },
            BoardCall::ProjectRetryQuota,
        ];
        for (index, request) in forbidden.into_iter().enumerate() {
            let op = format!("denied-{index}");
            let scope = match &request {
                BoardCall::MemberRetry { .. }
                | BoardCall::MemberRetrySchedule { .. }
                | BoardCall::MemberRetryCancel { .. }
                | BoardCall::ProjectRetryQuota => &recovery_scope,
                _ => &coordinator_scope,
            };
            let result = grant(&op, request.clone());
            assert!(
                matches!(result, Err(BoardError::NotAllowed(_) | BoardError::Refused(_))),
                "{role:?} {request:?}: {result:?}"
            );
            assert!(l.operation_receipt_get(scope, &op).unwrap().is_none(), "{role:?} {request:?}");
            assert_eq!(snapshot(), before, "{role:?} {request:?}");
        }
        assert!(person(&rt, "mixed", named_with_route).is_err());
        assert!(person(&rt, "bound-probe", BoardCall::MemberVerifyAccess { name: "w1".into(), key: active }).is_err());
        assert!(l.operation_receipt_get("person", "mixed").unwrap().is_none());
        assert!(l.operation_receipt_get(&owner_scope, "bound-probe").unwrap().is_none());
        assert_eq!(snapshot(), before);
        let routed = BoardCall::TaskAssign {
            task_id: task.id,
            member: None,
            role: Some(MemberRole::Worker),
            tier: Some(Tier::Standard),
        };
        let reply = grant("move", routed.clone()).unwrap();
        assert_eq!(grant("move", routed).unwrap(), reply);
        assert_eq!(l.task(id).unwrap().unwrap().assignee, Some(w2.id));
        let provenance = l.refusal_provenance_of_task(id).unwrap();
        assert_eq!(provenance.len(), 1);
        assert_eq!(provenance[0].by, cf_ledger::Party::Member(coordinator.id));
        let (key, task, at, actions) = blocked(&rt, w1.id);
        assert_eq!((task, at), (None, None));
        assert!(!actions.contains(&BlockAction::VerifyAccess), "mock has no isolated check");
        assert!(!actions
            .iter()
            .any(|a| matches!(a, BlockAction::TryAgain | BlockAction::ScheduleRetry | BlockAction::Reassign)));
        let verify = BoardCall::MemberVerifyAccess { name: "w1".into(), key };
        let moved = snapshot();
        assert!(matches!(grant("probe", verify.clone()), Err(BoardError::NotAllowed(_) | BoardError::Refused(_))));
        assert!(l.operation_receipt_get(&recovery_scope, "probe").unwrap().is_none());
        for (op, call) in [
            ("unsupported", verify),
            ("unbound", retry_call(l, w1.id)),
            ("unbound-schedule", schedule(key, Some(NOW + 3000))),
        ] {
            assert!(matches!(person(&rt, op, call), Err(BoardError::Refused(_))));
            assert!(l.operation_receipt_get(&owner_scope, op).unwrap().is_none());
        }
        assert_eq!(
            person(&rt, "all", BoardCall::ProjectRetryQuota).unwrap(),
            BoardReply::QuotaRetries { requested: 0 }
        );
        assert!(l.operation_receipt_get(&owner_scope, "all").unwrap().is_some());
        assert_eq!(snapshot(), moved);
    }
}

/// T-1977. T-1 moves to w4. Completing it frees w4, never the exhausted source.
/// The other worker remains blocked and a third worker is busy.
#[tokio::test]
async fn dependent_uses_the_recipients_free_slot_after_the_held_task_finishes() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let l = rt.board.ledger();
    let first = held(&rt, &p, "w1");
    let second = held(&rt, &p, "w2");
    let w3 = member_on(&rt, &p, "w3", MemberRole::Worker, "mock", None);
    let w4 = member_on(&rt, &p, "w4", MemberRole::Worker, "mock", None);
    let BoardReply::Task { task } = person(&rt, "dependency", new_task(None, Some(vec!["T-1".into()]))).unwrap() else {
        panic!()
    };
    assert_eq!((task.id.as_str(), task.state), ("T-3", TaskState::Lined));
    let mut busy = new_task(None, None);
    if let BoardCall::TaskNew { title, .. } = &mut busy {
        *title = "Separate work".into();
    }
    let BoardReply::Task { task } = person(&rt, "busy", busy).unwrap() else { panic!() };
    assert_eq!(task.assignee.as_deref(), Some("w3"));
    let request = assign_to("T-1", "w4");
    let moved = person(&rt, "move", request.clone()).unwrap();
    assert_eq!(person(&rt, "move", request).unwrap(), moved);
    assert_eq!(l.task(1).unwrap().unwrap().assignee, Some(w4.id));
    rt.board.inbox(&Caller::Member(w4.clone()), &p).unwrap();
    rt.board.task_finish(&Caller::Member(w4.clone()), first.task, "ready").unwrap();
    assert_eq!(l.task(3).unwrap().unwrap().state, TaskState::Lined);
    person(&rt, "accept", BoardCall::TaskAccept { task_id: "T-1".into(), outcome: None }).unwrap();
    rt.board.give_project_in_line(p.id).unwrap();
    let released = l.task(3).unwrap().unwrap();
    assert_eq!((released.state, released.assignee), (TaskState::Queued, Some(w4.id)));
    assert_eq!(l.task_dependencies_of(3).unwrap(), [1]);
    assert_eq!(l.task(4).unwrap().unwrap().assignee, Some(w3.id));
    assert_eq!(l.member_block(first.member).unwrap().unwrap().task_id, None);
    assert_eq!(l.member_block(second.member).unwrap().unwrap().task_id, second.task);
    let assignments: Vec<_> = l
        .messages_of(p.id)
        .unwrap()
        .into_iter()
        .filter(|m| m.task_id == Some(3) && m.kind == cf_proto::MessageKind::Task)
        .map(|m| m.to)
        .collect();
    assert_eq!(assignments, [cf_ledger::Party::Member(w4.id)]);
}

#[tokio::test]
async fn no_reset_or_stale_key_can_replace_a_schedule_or_redirect_it_to_a_sibling() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = make_runtime(tmp.path(), clock.clone());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let l = rt.board.ledger();
    let owner_scope = project_incarnation_receipt_scope(&p, "person");
    let first = held(&rt, &p, "w1");
    let w1 = l.member(first.member).unwrap().unwrap();
    let sibling = routed_task_on(&rt, &p, &w1);
    proven_stop(l, sibling);
    block_on(l, sibling);
    let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None);
    let (key, target, _, _) = blocked(&rt, first.member);
    assert_eq!(target, first.task.map(task_label));
    let request = schedule(key, Some(NOW + 100));
    let saved = person(&rt, "first", request.clone()).unwrap();
    assert!(l.operation_receipt_get(&owner_scope, "first").unwrap().is_some());
    let (old, _, at, _) = blocked(&rt, first.member);
    assert_eq!(at, Some(NOW + 100));
    assert!(person(&rt, "missing-reset", schedule(old, None)).is_err());
    assert_eq!(blocked(&rt, first.member).0, old);
    person(&rt, "replace", schedule(old, Some(NOW + 200))).unwrap();
    let current = l.member_block(first.member).unwrap().unwrap();
    assert_eq!(person(&rt, "first", request).unwrap(), saved);
    assert!(person(&rt, "late", BoardCall::MemberRetryCancel { name: "w1".into(), key: old }).is_err());
    for op in ["missing-reset", "late"] {
        assert!(l.operation_receipt_get(&owner_scope, op).unwrap().is_none());
    }
    clock.advance(100);
    rt.run_due_retries();
    assert_eq!(l.member_block(first.member).unwrap().unwrap(), current);
    let stale = retry_call(l, first.member);
    person(&rt, "move", assign_to("T-1", "w2")).unwrap();
    assert_eq!(l.task(1).unwrap().unwrap().assignee, Some(w2.id));
    let (next, task, at, _) = blocked(&rt, first.member);
    assert_eq!((task, at), (sibling.task.map(task_label), None));
    assert_ne!(next.version, u64::try_from(current.version).unwrap());
    assert!(matches!(person(&rt, "stale", stale), Err(BoardError::Refused(_))));
    assert!(l.operation_receipt_get(&owner_scope, "stale").unwrap().is_none());
    clock.advance(100);
    rt.run_due_retries();
    let kept = l.member_block(first.member).unwrap().unwrap();
    assert_eq!(kept.task_id, sibling.task);
    assert!(kept.attempt.is_none());
    assert!(rt.slots().values().all(|slot| slot.live.is_none()));
}

fn pause_task(rt: &BoardRuntime, p: &cf_ledger::Project, id: i64) {
    let input = cf_engine::NativeSpecCreateInput {
        slug: "hold",
        title: "Hold",
        priority: cf_proto::NativeSpecPriority::High,
        objective: "Keep on hold",
        body_md: "",
        milestones: &[],
        criteria: &[cf_proto::SpecCriterionInput { seq: None, text: "Done".into() }],
    };
    rt.board.native_spec_create(&Caller::Person, p, &input).unwrap();
    rt.board.native_spec_link_task(&Caller::Person, p, "hold", id).unwrap();
    rt.board.native_spec_set_status(&Caller::Person, p, "hold", cf_proto::NativeSpecStatus::Paused).unwrap();
}

#[tokio::test]
async fn retry_without_a_stop_record_still_respects_live_slots_guards_and_handoffs() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let l = rt.board.ledger();
    let member = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let other = member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None);
    let key = routed_task_on(&rt, &p, &member);
    let id = key.task.unwrap();
    let block = block_on(l, key);
    assert!(l.latest_stop(member.id, key.task).unwrap().is_none());
    let actions = blocked(&rt, member.id).3;
    assert!(actions.contains(&BlockAction::TryAgain) && actions.contains(&BlockAction::ScheduleRetry));
    person(&rt, "set", schedule(retry_key(&block), Some(NOW + 100))).unwrap();
    let current = l.member_block(member.id).unwrap().unwrap();
    let eligible = || rt.retry_eligible(&member, &current).unwrap();
    attach_live_grant(&rt, &member, key.task, "live", "live");
    assert!(!eligible());
    rt.slots().remove(&key);
    BoardRuntime::stop_guard_begin(rt.slots().entry(key).or_default(), "ending", 1);
    assert!(!eligible());
    rt.slots().remove(&key);
    stage_handoff(l, id, member.id, other.id);
    assert!(!eligible());
    let stage = l.pending_handoff_get(id).unwrap().unwrap();
    l.pending_handoff_discard(id, stage.stage_id).unwrap();
    assert!(eligible());

    let run = cf_ledger::StopRun {
        member_id: member.id,
        task_id: key.task,
        pane_id: "older".into(),
        run_gen: 1,
        host_open: l.host_open(),
    };
    l.protect_stop(&run).unwrap();
    assert!(!eligible());
    let proven = proven_stop(l, key);
    assert!(!eligible(), "a newer proof cannot release an older unconfirmed stop");
    assert!(l.record_stop_proof(&run, NOW).unwrap());
    assert!(eligible());

    let request = cf_ledger::HandoffRequest {
        task_id: id,
        from_member: member.id,
        to_member: other.id,
        why: "move",
        asked_by: cf_ledger::Party::Person,
        run: cf_ledger::HandoffRun::Join(&proven),
        reservation: None,
    };
    let stage = l.pending_handoff_stage(request, None, None, NOW).unwrap();
    assert!(!eligible(), "the move is still in flight");
    l.pending_handoff_finish(id, stage, cf_ledger::HandoffOutcome::Blocked, None, NOW).unwrap();
    assert!(eligible(), "only a matching proof can release a failed move");
    let later = cf_ledger::StopRun { run_gen: 2, ..proven };
    l.protect_stop(&later).unwrap();
    assert!(l.record_stop_proof(&later, NOW).unwrap());
    assert!(!eligible(), "the latest proof belongs to another run");
}

#[tokio::test]
async fn stale_timer_cannot_reopen_retired_work_or_override_stop_or_pause() {
    for case in ["stop", "closed", "archived", "spec", "cancel", "reported", "finished", "left", "changed"] {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(NOW));
        let rt = make_runtime(tmp.path(), clock.clone());
        let p = project_with_chief(&rt, tmp.path(), "p");
        let l = rt.board.ledger();
        let target = held(&rt, &p, "w1");
        let id = target.task.unwrap();
        let key = blocked(&rt, target.member).0;
        person(&rt, "set", schedule(key, Some(NOW + 1000))).unwrap();
        let stale = retry_call(l, target.member);
        match case {
            "stop" => {
                person(&rt, "stop", BoardCall::MemberStop { name: "w1".into() }).unwrap();
            }
            "closed" => rt.set_paused(p.id, true),
            "archived" => l.project_set_archived(p.id, Some(NOW + 500)).unwrap(),
            "spec" => pause_task(&rt, &p, id),
            "cancel" => {
                person(&rt, "cancel", BoardCall::TaskCancel { task_id: task_label(id), reason: None }).unwrap();
            }
            "reported" => l.task_set_state(id, TaskState::Done, NOW + 500).unwrap(),
            "finished" => l.task_set_state(id, TaskState::Finished, NOW + 500).unwrap(),
            "left" => {
                l.task_set_state(id, TaskState::Cancelled, NOW + 500).unwrap();
                l.member_leave(target.member, NOW + 500).unwrap();
            }
            "changed" => l.member_change(target.member, "mock", Some("new"), None, None, &[]).unwrap(),
            _ => unreachable!(),
        }
        let task = l.task(id).unwrap().unwrap();
        let before = l.member_block(target.member).unwrap();
        clock.advance(1000);
        rt.run_due_retries();
        assert!(person(&rt, "old", stale).is_err(), "{case}");
        rt.run_due_retries();
        assert_eq!(l.task(id).unwrap().unwrap(), task, "{case}");
        assert!(rt.slots().values().all(|slot| slot.live.is_none()), "{case}");
        let after = l.member_block(target.member).unwrap();
        assert_eq!(before.as_ref().map(|b| b.incident), after.as_ref().map(|b| b.incident), "{case}");
        assert!(after.is_none_or(|b| b.attempt.is_none()), "{case}");
    }
}

#[tokio::test]
async fn claims_interrupted_by_a_new_host_cannot_finish_or_launch_on_either_host() {
    for trigger in
        [cf_ledger::RetryTrigger::Manual, cf_ledger::RetryTrigger::Scheduled, cf_ledger::RetryTrigger::VerifyAccess]
    {
        let tmp = tempfile::tempdir().unwrap();
        let (old, _) = file_runtime(tmp.path());
        let p = project_with_chief(&old, tmp.path(), "p");
        let target = held(&old, &p, "w1");
        let l = old.board.ledger();
        let id = target.task.unwrap();
        if trigger == cf_ledger::RetryTrigger::VerifyAccess {
            l.task_set_state(id, TaskState::Cancelled, NOW).unwrap();
        } else {
            person(&old, "set", schedule(blocked(&old, target.member).0, Some(NOW + 100))).unwrap();
        }
        let block = l.member_block(target.member).unwrap().unwrap();
        let stale = if trigger == cf_ledger::RetryTrigger::VerifyAccess {
            BoardCall::MemberVerifyAccess { name: "w1".into(), key: blocked(&old, target.member).0 }
        } else {
            retry_call(l, target.member)
        };
        let attempt = l.member_retry_claim(block.key(), trigger, NOW + 100).unwrap();
        let (new, _) = file_runtime_at(tmp.path(), Arc::new(ManualClock::at(NOW + 200)));
        let db = new.board.ledger();
        let restored = db.member_block(target.member).unwrap().unwrap();
        assert_eq!(restored.incident, block.incident);
        assert!(restored.version > attempt.version);
        assert!(restored.scheduled.is_none() && restored.attempt.is_none());
        assert!(l.member_block_recovered(&attempt).is_err());
        assert!(db.member_retry_failed(&attempt, None).is_err());
        new.set_paused(p.id, false);
        assert!(person(&new, "stale", stale).is_err());
        let fenced = if trigger == cf_ledger::RetryTrigger::VerifyAccess {
            BoardCall::MemberVerifyAccess { name: "w1".into(), key: blocked(&old, target.member).0 }
        } else {
            retry_call(l, target.member)
        };
        assert!(person(&old, "fenced", fenced).is_err());
        for host in [&old, &new] {
            host.run_due_retries();
            assert!(host.slots().values().all(|slot| slot.live.is_none()));
        }
        assert_eq!(db.member_block(target.member).unwrap().unwrap(), restored);
    }
}

#[tokio::test]
async fn switch_invalidates_a_standing_deadline_without_recovering_the_member() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = with_harnesses(tmp.path(), clock.clone());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let lead = member_on(&rt, &p, "lead", MemberRole::Lead, "mock", None);
    let l = rt.board.ledger();
    let key = PaneKey::own(lead.id);
    proven_stop(l, key);
    let original = block_on(l, key);
    let owner_scope = project_incarnation_receipt_scope(&p, "person");
    let retry = blocked(&rt, lead.id).0;
    assert!(person(&rt, "standing-probe", BoardCall::MemberVerifyAccess { name: "lead".into(), key: retry }).is_err());
    assert!(l.operation_receipt_get(&owner_scope, "standing-probe").unwrap().is_none());
    let schedule = BoardCall::MemberRetrySchedule { name: "lead".into(), key: retry, at_ms: Some(NOW + 500) };
    person(&rt, "schedule", schedule).unwrap();
    let stale = retry_call(l, lead.id);
    let request = switch("lead");
    let done = person(&rt, "switch", request.clone()).unwrap();
    assert_eq!(person(&rt, "switch", request).unwrap(), done);
    assert_eq!(l.member(lead.id).unwrap().unwrap().harness, "other");
    assert!(matches!(person(&rt, "stale", stale), Err(BoardError::Refused(_))));
    assert!(l.operation_receipt_get(&owner_scope, "stale").unwrap().is_none());
    clock.advance(500);
    rt.deliver();
    let current = l.member_block(lead.id).unwrap().unwrap();
    assert_eq!(current.incident, original.incident);
    assert!(current.scheduled.is_none() && current.attempt.is_none());
    assert!(rt.slots().get(&key).is_none_or(|slot| slot.live.is_none()));
}

/// A retired Lead stays gone across resumes. The remaining Lead still launches on demand.
#[tokio::test]
async fn retired_backup_lead_cannot_receive_work_after_upgrade_and_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("board.sqlite3");
    {
        let sql = rusqlite::Connection::open(&db).unwrap();
        sql.execute_batch(concat!(include_str!("../../../../cf-ledger/layouts/46.sql"), "PRAGMA user_version=46;"))
            .unwrap();
        sql.execute(
            "INSERT INTO projects(id, slug, name, dir, created_at_ms) VALUES(1, 'p', 'Project', ?1, 1)",
            [tmp.path().to_string_lossy().to_string()],
        )
        .unwrap();
        sql.execute_batch(r#"INSERT INTO members(id, project_id, name, role, harness, args, pass, created_at_ms, stopped, roles, backup_of)
            VALUES (1, 1, 'chief', 'chief', 'mock', '[]', 'p1', 1, 1, '["chief"]', NULL),
                   (2, 1, 'lead', 'lead', 'mock', '[]', 'p2', 1, 0, '["lead"]', NULL),
                   (3, 1, 'former', 'lead', 'mock', '[]', 'p3', 1, 0, '[]', 2);
            INSERT INTO switches (member_id, harness, asked_at_ms, swap, skip_history)
            VALUES (2, 'mock', 3000, 1, 0);"#).unwrap();
    }
    let starts = Arc::new(projects::Starts::interactive());
    for first in [true, false] {
        let rt = recovery::disk_runtime_with(tmp.path(), NOW, starts.clone());
        let l = rt.board.ledger();
        let member = l.member(3).unwrap().unwrap();
        assert!(member.left);
        assert!(l.member_by_name(1, "former").unwrap().is_none());
        assert!(l.switches().unwrap().is_empty());
        assert_eq!(l.unread_for_person(1).unwrap().len(), 1);
        assert!(rt.slots().values().all(|s| s.live.is_none()));
        person(&rt, if first { "resume" } else { "resume-again" }, BoardCall::ProjectResume).unwrap();
        assert!(!rt.is_paused(1));
        rt.deliver();
        assert!(rt.slots().values().all(|s| s.live.is_none()));
        assert!(starts.launch_dirs().is_empty());
        if first {
            continue;
        }
        let send = BoardCall::Say { to: "former".into(), body: "First delivery".into(), task_id: None };
        let chief = l.chief(1).unwrap().unwrap();
        l.member_set_stopped(chief.id, false).unwrap();
        let pass = issue_grant(&rt, &chief, None, "chief");
        assert!(matches!(rt.handle(Some(&pass), Some("p"), None, Some("retired"), send), Err(BoardError::NotFound(_))));
        let send = BoardCall::Say { to: "lead".into(), body: "First delivery".into(), task_id: None };
        let say = |call| rt.handle(Some(&pass), Some("p"), None, Some("hello"), call);
        let reply = say(send.clone()).unwrap();
        assert_eq!(say(send).unwrap(), reply);
        rt.deliver();
        assert_eq!(starts.launch_dirs().len(), 1);
        let key = PaneKey::own(2);
        let pass = rt.slots()[&key].live.as_ref().unwrap().grant.clone();
        let grant = l.run_grant_lookup(&pass).unwrap().unwrap();
        assert_eq!((grant.member_id, grant.task_id), (2, None));
        let BoardReply::Inbox { messages, .. } =
            rt.handle(Some(&pass), Some("p"), None, Some("read"), BoardCall::Inbox).unwrap()
        else {
            panic!()
        };
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].body, "First delivery");
        assert!(l.unread_for_member(3).unwrap().is_empty());
        rt.panes.kill_all();
        assert_eq!(l.unread_for_person(1).unwrap().len(), 1);
    }
}

#[cfg(unix)]
mod observed {
    use super::super::teardown::{Ends, PATIENCE};
    use super::*;

    fn scheduled(e: &Ends) -> BoardCall {
        let l = e.rt.board.ledger();
        block_on(l, e.key);
        proven_stop(l, e.key);
        let key = blocked(&e.rt, e.seat).0;
        person(&e.rt, "set", BoardCall::MemberRetrySchedule { name: "seat".into(), key, at_ms: Some(NOW + 500) })
            .unwrap();
        retry_call(l, e.seat)
    }

    #[tokio::test]
    async fn unbound_lead_retry_accepts_only_the_current_key_and_respects_paused_features() {
        for paused in [false, true] {
            let clock = Arc::new(ManualClock::at(NOW));
            let e = Ends::by_clock(MemberRole::Lead, clock.clone());
            let rt = &e.rt;
            let l = rt.board.ledger();
            let original = routed_task_on(rt, &e.project, &e.member());
            block_on(l, original);
            proven_stop(l, e.key);
            let stale = retry_call(l, e.seat);
            l.task_set_state(original.task.unwrap(), TaskState::Cancelled, NOW).unwrap();
            let feature = routed_task_on(rt, &e.project, &e.member()).task.unwrap();
            let (key, target, _, actions) = blocked(rt, e.seat);
            assert_eq!(target, None);
            assert!(actions.contains(&BlockAction::TryAgain) && actions.contains(&BlockAction::ScheduleRetry));
            assert!(matches!(person(rt, "old", stale), Err(BoardError::Refused(_))));
            stage_handoff(l, feature, e.seat, e.owner);
            assert!(person(rt, "moving", retry_call(l, e.seat)).is_err());
            discard_handoff(l, feature);
            let schedule = BoardCall::MemberRetrySchedule { name: "seat".into(), key, at_ms: Some(NOW + 100) };
            person(rt, "schedule", schedule).unwrap();
            clock.advance(100);
            if paused {
                pause_task(rt, &e.project, feature);
                rt.run_due_retries();
                assert!(e.launches().is_empty());
                assert!(person(rt, "paused", retry_call(l, e.seat)).is_err());
                e.queue(e.key, "Unrelated note");
            }
            rt.run_due_retries();
            assert_eq!(e.launches().len(), 1);
            let inbox = l.unread_for_member(e.seat).unwrap();
            assert_eq!(inbox.len(), 1);
            if paused {
                assert_eq!(inbox[0].body, "Unrelated note");
            } else {
                assert_eq!(inbox[0].task_id, Some(feature));
                assert_eq!(inbox[0].kind, cf_proto::MessageKind::Nudge);
            }
        }
    }

    #[tokio::test]
    async fn scheduled_retry_wakes_a_sleeping_host_without_another_board_event() {
        let e = Ends::by_clock(MemberRole::Worker, Arc::new(cf_base::time::SystemClock));
        let rt = &e.rt;
        let l = rt.board.ledger();
        block_on(l, e.key);
        proven_stop(l, e.key);
        let key = blocked(rt, e.seat).0;
        let at = rt.board.now() + 500;
        person(rt, "schedule", BoardCall::MemberRetrySchedule { name: "seat".into(), key, at_ms: Some(at) }).unwrap();
        rt.wake.notify_one();
        rt.wake.notified().await;
        assert!(e.launches().is_empty());
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let looping = tokio::spawn(Arc::clone(rt).run(stopped));
        tokio::time::timeout(PATIENCE, e.stand.launched.notified()).await.expect("no wake at the scheduled time");
        assert!(rt.board.now() >= at);
        stop.send(true).unwrap();
        tokio::time::timeout(PATIENCE, looping).await.unwrap().unwrap();
        let block = l.member_block(e.seat).unwrap().unwrap();
        assert_eq!(block.attempt.unwrap().trigger, cf_ledger::RetryTrigger::Scheduled);
        assert!(block.scheduled.is_none());
        e.passes();
        assert_eq!(e.launches().len(), 1);
    }

    /// Competing callers race the same due opportunity. A claim's exact attempt and
    /// pane, and only that combination, can settle the block.
    #[tokio::test]
    async fn manual_and_project_retry_racing_due_work_start_one_child_and_keep_one_receipt() {
        for all in [false, true] {
            let clock = Arc::new(ManualClock::at(NOW));
            let e = Ends::by_clock(MemberRole::Worker, clock.clone());
            let l = e.rt.board.ledger();
            let manual = scheduled(&e);
            let request = if all { BoardCall::ProjectRetryQuota } else { manual.clone() };
            clock.advance(500);
            let barrier = std::sync::Barrier::new(2);
            let response = std::thread::scope(|scope| {
                scope.spawn(|| {
                    barrier.wait();
                    e.rt.run_due_retries();
                });
                barrier.wait();
                person(&e.rt, "manual", request.clone())
            });
            let current = l.member_block(e.seat).unwrap().unwrap();
            let attempt = current.attempt.unwrap();
            let timer_won = attempt.trigger == cf_ledger::RetryTrigger::Scheduled;
            if all {
                assert_eq!(response.as_ref().unwrap(), &BoardReply::QuotaRetries { requested: u32::from(!timer_won) });
            } else {
                assert_eq!(response.is_err(), timer_won, "{response:?}");
            }
            if let Ok(saved) = response {
                assert_eq!(person(&e.rt, "manual", request).unwrap(), saved);
            }
            assert!(current.scheduled.is_none());
            assert!(person(&e.rt, "late", manual).is_err());
            e.passes();
            assert_eq!(e.launches().len(), 1);
            let pane = e.started(e.key);
            pane.assert_runs();
            assert_eq!(e.rt.slots()[&e.key].retry_attempt.as_ref(), Some(&attempt));
            let recipient = member_on(&e.rt, &e.project, "peer", MemberRole::Worker, "stand", None);
            let assign = assign_to(task_label(e.key.task.unwrap()), &recipient.name);
            assert!(person(&e.rt, "concurrent-move", assign).is_err());
            assert!(l.pending_handoff_get(e.key.task.unwrap()).unwrap().is_none());
            {
                let _turn = e.rt.turn.lock().unwrap();
                e.rt.retry_ended(e.key, "old-run", true);
                assert_eq!(l.member_block(e.seat).unwrap().unwrap().attempt.as_ref(), Some(&attempt));
                e.rt.retry_ended(e.key, &pane.id, true);
                assert!(l.member_block(e.seat).unwrap().is_none());
                e.rt.retry_ended(e.key, &pane.id, false);
            }
            assert!(l.member_block(e.seat).unwrap().is_none());
            assert_eq!(e.rt.member_view(&e.member(), Viewer::Person).unwrap().availability, Availability::Available);
            e.passes();
            assert_eq!(e.launches().len(), 1);
        }
    }

    #[tokio::test]
    async fn verifying_an_unbound_worker_cannot_deliver_the_previous_task_or_reuse_its_session() {
        let e = Ends::new(MemberRole::Worker);
        let rt = &e.rt;
        let l = rt.board.ledger();
        let task = e.key.task.unwrap();
        block_on(l, e.key);
        proven_stop(l, e.key);
        l.conversation_set(e.seat, e.key.task, "stand", "old-conversation", NOW).unwrap();
        let old_mail = e.queue(e.key, "belongs to the old task only");
        l.task_set_state(task, TaskState::Cancelled, NOW).unwrap();
        let before = l.tasks(e.project.id).unwrap();
        let (key, target, deadline, actions) = blocked(rt, e.seat);
        assert_eq!((target, deadline), (None, None));
        assert!(actions.contains(&BlockAction::VerifyAccess));
        e.passes();
        assert!(e.launches().is_empty());
        let request = BoardCall::MemberVerifyAccess { name: "seat".into(), key };
        let counsel = member_on(rt, &e.project, "counsel", MemberRole::Counsel, "stand", None);
        let pass = issue_grant(rt, &counsel, None, "counsel");
        let counsel_scope = project_incarnation_receipt_scope(&e.project, &format!("m:{}", counsel.id));
        let owner_scope = project_incarnation_receipt_scope(&e.project, "person");
        let from_counsel = || rt.handle(Some(&pass), Some("p"), None, Some("verify"), request.clone());
        let denied = || {
            assert!(matches!(from_counsel(), Err(BoardError::NotAllowed(_) | BoardError::Refused(_))));
            assert!(l.operation_receipt_get(&counsel_scope, "verify").unwrap().is_none());
        };
        denied();
        assert!(l.operation_receipt_get(&owner_scope, "verify").unwrap().is_none());
        assert_eq!(blocked(rt, e.seat).0, key);
        assert!(e.launches().is_empty());
        let scratch = tempfile::tempdir().unwrap();
        let report = scratch.path().join("probe-cwd");
        use std::io::Write;
        let mut gate = e.stand.gate_access_in(scratch.path());
        assert!(e.stand.access_requests().is_empty());
        let mut events = rt.subscribe();
        let reply = person(rt, "verify", request.clone()).unwrap();
        let BoardReply::Member { member } = &reply else { panic!("{reply:?}") };
        let Availability::Blocked { retrying: true, task: None, key: claimed, .. } = &member.availability else {
            panic!("expected unbound verification claim: {reply:?}");
        };
        let receipt = l.operation_receipt_get(&owner_scope, "verify").unwrap().unwrap();
        let active = l.member_block(e.seat).unwrap().unwrap();
        assert_eq!(*claimed, retry_key(&active));
        assert_eq!(active.attempt.as_ref().unwrap().trigger, cf_ledger::RetryTrigger::VerifyAccess);
        assert!(rt.checking_access(e.seat));
        assert!(rt.slots().iter().all(|(k, slot)| k.member != e.seat || slot.live.is_none()));
        assert!(e.launches().is_empty());
        denied();
        let other = BoardCall::MemberVerifyAccess { name: "seat".into(), key: *claimed };
        assert!(person(rt, "verify", other.clone()).is_err());
        assert!(matches!(person(rt, "concurrent", other), Err(BoardError::Refused(_))));
        assert!(l.operation_receipt_get(&owner_scope, "concurrent").unwrap().is_none());
        assert_eq!(person(rt, "verify", request.clone()).unwrap(), reply);
        assert_eq!(e.stand.access_requests().len(), 1);
        assert_eq!(l.member_block(e.seat).unwrap(), Some(active));
        writeln!(gate, "release").unwrap();
        tokio::time::timeout(PATIENCE, async {
            while l.member_block(e.seat).unwrap().is_some() {
                events.recv().await.unwrap();
                if let Some(block) = l.member_block(e.seat).unwrap() {
                    assert_eq!(block.attempt.unwrap().trigger, cf_ledger::RetryTrigger::VerifyAccess);
                }
            }
        })
        .await
        .expect("isolated access check did not settle");
        assert_eq!(person(rt, "verify", request.clone()).unwrap(), reply);
        assert!(matches!(person(rt, "another", request), Err(BoardError::Refused(_))));
        assert!(l.operation_receipt_get(&owner_scope, "another").unwrap().is_none());
        assert_eq!(l.operation_receipt_get(&owner_scope, "verify").unwrap(), Some(receipt));
        e.passes();
        assert!(!rt.checking_access(e.seat));
        assert!(e.launches().is_empty(), "verification must never use a member terminal");
        assert!(rt.slots().iter().all(|(k, slot)| k.member != e.seat || slot.live.is_none()));
        let inputs = e.stand.access_requests();
        assert_eq!(inputs.len(), 1);
        let probe = &inputs[0];
        assert_eq!((&probe.model, &probe.effort), (&None, &None));
        assert!(probe.args.is_empty());
        for private in [e.project.dir.as_str(), "belongs to the old task only", "old-conversation", "CF4_MEMBER"] {
            assert!(!probe.prompt.contains(private));
        }
        let cwd = std::fs::read_to_string(report).unwrap();
        let cwd = Path::new(cwd.trim_end());
        assert!(cwd.is_absolute() && !cwd.starts_with(&e.project.dir));
        assert!(!cwd.exists(), "the private probe directory should have been removed");
        assert_eq!(l.tasks(e.project.id).unwrap(), before);
        assert!(l.message(old_mail).unwrap().unwrap().read_at_ms.is_none());
        assert_eq!(rt.member_view(&e.member(), Viewer::Person).unwrap().availability, Availability::Available);
    }

    #[tokio::test]
    async fn cancelled_deadline_stays_cancelled_and_retry_all_skips_ineligible_work() {
        let clock = Arc::new(ManualClock::at(NOW));
        let e = Ends::by_clock(MemberRole::Worker, clock.clone());
        let rt = &e.rt;
        let l = rt.board.ledger();
        let stale = scheduled(&e);
        let key = blocked(rt, e.seat).0;
        let cancel = BoardCall::MemberRetryCancel { name: "seat".into(), key };
        let saved = person(rt, "cancel", cancel.clone()).unwrap();
        assert_eq!(person(rt, "cancel", cancel).unwrap(), saved);
        clock.advance(HOUR_MS);
        e.passes();
        assert!(e.launches().is_empty());
        assert!(person(rt, "late", stale).is_err());

        let other = project_of(rt, Path::new(&e.project.dir), "other");
        let mut skipped = Vec::new();
        for (project, name) in [(&other, "seat"), (&e.project, "stopped"), (&e.project, "unbound")] {
            let worker = member_on(rt, project, name, MemberRole::Worker, "stand", None);
            let task = routed_task_on(rt, project, &worker);
            block_on(l, task);
            proven_stop(l, task);
            if name == "stopped" {
                l.member_set_stopped(worker.id, true).unwrap();
            }
            if name == "unbound" {
                l.task_set_state(task.task.unwrap(), TaskState::Cancelled, NOW).unwrap();
            }
            skipped.push(l.member_block(worker.id).unwrap().unwrap());
        }
        let peer = member_on(rt, &e.project, "peer", MemberRole::Worker, "stand", None);
        let sibling = routed_task_on(rt, &e.project, &peer);
        let pane = e.pane(sibling);
        e.live(sibling, |live| live.telling.status(1, Some(ProgramState::Error)));
        let reply = person(rt, "all", BoardCall::ProjectRetryQuota).unwrap();
        assert_eq!(reply, BoardReply::QuotaRetries { requested: 1 });
        assert_eq!(person(rt, "all", BoardCall::ProjectRetryQuota).unwrap(), reply);
        e.passes();
        assert_eq!(e.launches().len(), 1);
        e.started(e.key).assert_runs();
        pane.assert_runs();
        for block in skipped {
            assert_eq!(l.member_block(block.member_id).unwrap().unwrap(), block);
        }
    }

    #[tokio::test]
    async fn rehydrated_deadline_runs_once_after_resume() {
        let tmp = tempfile::tempdir().unwrap();
        let (p, key, scheduled) = {
            let (rt, _) = file_runtime_at(tmp.path(), Arc::new(ManualClock::at(NOW)));
            let p = project_with_chief(&rt, tmp.path(), "p");
            let key = held(&rt, &p, "w1");
            let initial = blocked(&rt, key.member).0;
            person(&rt, "set", schedule(initial, Some(NOW + 1000))).unwrap();
            let snapshot = rt.board.ledger().member_block(key.member).unwrap().unwrap();
            (p, key, snapshot)
        };
        // The clock moved backwards over restart. Check that the rehydrated deadline
        // tracks that clock, then start the live event loop exactly when it is due.
        let clock = Arc::new(ManualClock::at(NOW - 500));
        let (rt, _) = file_runtime_at(tmp.path(), clock.clone());
        let l = rt.board.ledger();
        assert_eq!(l.member_block(key.member).unwrap().unwrap(), scheduled);
        rt.set_paused(p.id, false);
        rt.run_due_retries();
        assert!(!rt.slots().contains_key(&key));
        let instant = Instant::now();
        assert_eq!(rt.next_delivery_deadline(rt.uptime_ms(), instant), Some(instant + Duration::from_millis(1500)));
        let mut events = rt.changed.subscribe();
        let (shutdown, stopped) = tokio::sync::watch::channel(false);
        clock.advance(1500);
        let looping = tokio::spawn(rt.clone().run(stopped));
        tokio::time::timeout(PATIENCE, async {
            while l.member_block(key.member).unwrap().unwrap().scheduled.is_some() {
                events.recv().await.unwrap();
            }
        })
        .await
        .unwrap();
        shutdown.send(true).unwrap();
        tokio::time::timeout(PATIENCE, looping).await.unwrap().unwrap();
        let after = l.member_block(key.member).unwrap().unwrap();
        assert!(after.scheduled.is_none());
        assert!(after.version > scheduled.version);
        let grants = || {
            rusqlite::Connection::open(tmp.path().join("board.sqlite3"))
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM run_grants WHERE member_id=?1 AND task_id=?2",
                    [key.member, key.task.unwrap()],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap()
        };
        assert_eq!(grants(), 1);
        clock.advance(HOUR_MS);
        rt.run_due_retries();
        assert_eq!(grants(), 1);
    }

    #[tokio::test]
    async fn failed_launch_publishes_the_settled_block_but_replays_the_claim() {
        for case in ["scheduled", "manual", "all", "verify"] {
            let clock = Arc::new(ManualClock::at(NOW));
            let e = Ends::by_clock(MemberRole::Worker, clock.clone());
            let rt = &e.rt;
            let l = rt.board.ledger();
            let manual = scheduled(&e);
            let owner_scope = project_incarnation_receipt_scope(&e.project, "person");
            if case == "verify" {
                l.task_set_state(e.key.task.unwrap(), TaskState::Cancelled, NOW).unwrap();
            }
            let before = l.member_block(e.seat).unwrap().unwrap();
            let proof = l.latest_stop(e.seat, e.key.task).unwrap().unwrap();
            let stale = match case {
                "verify" => BoardCall::MemberVerifyAccess { name: "seat".into(), key: retry_key(&before) },
                _ => manual,
            };
            e.not_installed(true);
            let mut events = rt.subscribe();
            let receipt = if case == "scheduled" {
                clock.advance(500);
                e.passes();
                None
            } else {
                let call = if case == "all" { BoardCall::ProjectRetryQuota } else { stale.clone() };
                let reply = person(rt, "attempt", call.clone()).unwrap();
                if case == "all" {
                    assert_eq!(reply, BoardReply::QuotaRetries { requested: 1 });
                } else {
                    let original = retry_key(&before);
                    assert!(
                        matches!(&reply, BoardReply::Member { member }
                        if matches!(&member.availability, Availability::Blocked {
                            retrying: true, retry_at_ms: None, key, task, ..
                        } if key.incident == original.incident && key.version > original.version
                            && *task == before.task_id.map(task_label))),
                        "{case}: {reply:?}"
                    );
                }
                Some((call, reply))
            };
            assert_eq!(e.launches().len(), usize::from(case != "verify"), "{case}");
            assert_eq!(e.stand.access_requests().len(), usize::from(case == "verify"), "{case}");
            assert_eq!(events.try_recv().unwrap().0, e.project.slug);
            let failed = l.member_block(e.seat).unwrap().unwrap();
            assert_eq!((failed.incident, failed.task_id), (before.incident, before.task_id));
            assert!(failed.version > before.version && failed.attempt.is_none() && failed.scheduled.is_none());
            let shown = rt.member_view(&e.member(), Viewer::Person).unwrap();
            assert!(
                matches!(shown.availability, Availability::Blocked {
                retrying: false, retry_at_ms: None, key, ..
            } if key == retry_key(&failed)),
                "{case}"
            );
            assert_eq!(l.latest_stop(e.seat, e.key.task).unwrap(), Some(proof));
            e.not_installed(false);
            if let Some((call, reply)) = receipt {
                assert_eq!(person(rt, "attempt", call).unwrap(), reply);
            }
            assert!(matches!(person(rt, "late", stale), Err(BoardError::Refused(_))));
            assert!(l.operation_receipt_get(&owner_scope, "late").unwrap().is_none());
            clock.advance(HOUR_MS);
            e.passes();
            assert_eq!(e.launches().len(), usize::from(case != "verify"), "{case}");
            assert_eq!(e.stand.access_requests().len(), usize::from(case == "verify"), "{case}");
            assert_eq!(l.member_block(e.seat).unwrap().unwrap(), failed);
        }
    }
}
