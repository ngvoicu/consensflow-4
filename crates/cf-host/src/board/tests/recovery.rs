//! Recovery: a cut turn given again, grants an earlier host issued, and terminals recovered once
//! their quota rest ended.

use super::*;

#[tokio::test]
async fn recover_cut_turn_requeues_coordinator_host_cut_message_once() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(1)));
    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let ledger = rt.board.ledger();
    let project = ledger.project_add("demo", "Demo", &proj_dir.to_string_lossy(), 1).unwrap();
    let chief = ledger
        .member_add(
            &cf_ledger::NewMember {
                project_id: project.id,
                name: "chief",
                role: MemberRole::Chief,
                roles: &[MemberRole::Chief],
                tier: None,
                harness: "mock",
                model: None,
                model_name: None,
                effort: None,
                args: &[],
                pass: "p-chief",
                backup_of: None,
                own_hands: false,
            },
            1,
        )
        .unwrap();
    let worker = ledger
        .member_add(
            &cf_ledger::NewMember {
                project_id: project.id,
                name: "w1",
                role: MemberRole::Worker,
                roles: &[MemberRole::Worker],
                tier: Some(Tier::Standard),
                harness: "mock",
                model: None,
                model_name: None,
                effort: None,
                args: &[],
                pass: "p-w1",
                backup_of: None,
                own_hands: false,
            },
            1,
        )
        .unwrap();
    let task = ledger.task_add(project.id, "Build thing", "Details", 2).unwrap();
    ledger.task_set_state(task.id, cf_proto::TaskState::Done, 4).unwrap();
    let msg = ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: project.id,
                to: cf_ledger::Party::Member(chief.id),
                from: cf_ledger::Party::Member(worker.id),
                task_id: Some(task.id),
                kind: cf_proto::MessageKind::Result,
                body: "done",
                reply_to: None,
            },
            5,
        )
        .unwrap();
    ledger.mark_read(&[msg.id], 6).unwrap();
    ledger.turn_began(chief.id, 6).unwrap();
    ledger.turn_read(chief.id, msg.id).unwrap();

    // First reopen after CutBy::Host with an empty inbox re-queues m-<n> and clears turns_under_way.
    assert_eq!(
        lifecycle::recover_cut_turn(&rt.board, chief.id, None).unwrap(),
        Some(lifecycle::CutTurnRecovery::Requeued(msg.id))
    );
    assert!(ledger.message(msg.id).unwrap().unwrap().read_at_ms.is_none());
    assert!(ledger.turn_under_way(chief.id).unwrap().is_none());
    // Second reopen does not loop.
    assert_eq!(lifecycle::recover_cut_turn(&rt.board, chief.id, None).unwrap(), None);

    // When a newer unread message is already queued, emit a StandingNotice instead of pushing
    // m-<n> ahead of the newer message.
    ledger.mark_read(&[msg.id], 7).unwrap();
    let newer = ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: project.id,
                to: cf_ledger::Party::Member(chief.id),
                from: cf_ledger::Party::Person,
                task_id: None,
                kind: cf_proto::MessageKind::Note,
                body: "Are you there?",
                reply_to: None,
            },
            8,
        )
        .unwrap();
    ledger.turn_began(chief.id, 7).unwrap();
    ledger.turn_read(chief.id, msg.id).unwrap();
    let notice = lifecycle::recover_cut_turn(&rt.board, chief.id, None).unwrap();
    match notice {
        Some(lifecycle::CutTurnRecovery::StandingNotice { message_id, notice }) => {
            assert_eq!(message_id, msg.id);
            assert!(notice.contains(&cf_proto::board::message_label(msg.id)), "{notice}");
            assert!(notice.contains("done"), "{notice}");
        }
        other => panic!("expected StandingNotice, got {other:?}"),
    }
    assert!(ledger.message(msg.id).unwrap().unwrap().read_at_ms.is_some());
    assert!(ledger.turn_under_way(chief.id).unwrap().is_none());
    ledger.mark_read(&[newer.id], 9).unwrap();

    // A coordinator Result whose task is already Checked is not re-queued.
    ledger.mark_read(&[msg.id], 10).unwrap();
    ledger.task_set_state(task.id, cf_proto::TaskState::Checked, 11).unwrap();
    ledger.turn_began(chief.id, 10).unwrap();
    ledger.turn_read(chief.id, msg.id).unwrap();
    assert_eq!(lifecycle::recover_cut_turn(&rt.board, chief.id, None).unwrap(), None);
    assert!(ledger.message(msg.id).unwrap().unwrap().read_at_ms.is_some());
    assert!(ledger.turn_under_way(chief.id).unwrap().is_none());

    // An already-answered coordinator Question is not re-queued.
    let q = ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: project.id,
                to: cf_ledger::Party::Member(chief.id),
                from: cf_ledger::Party::Member(worker.id),
                task_id: Some(task.id),
                kind: cf_proto::MessageKind::Question,
                body: "which port?",
                reply_to: None,
            },
            12,
        )
        .unwrap();
    ledger.mark_read(&[q.id], 13).unwrap();
    ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: project.id,
                to: cf_ledger::Party::Member(worker.id),
                from: cf_ledger::Party::Member(chief.id),
                task_id: Some(task.id),
                kind: cf_proto::MessageKind::Answer,
                body: "8080",
                reply_to: Some(q.id),
            },
            14,
        )
        .unwrap();
    ledger.turn_began(chief.id, 13).unwrap();
    ledger.turn_read(chief.id, q.id).unwrap();
    assert_eq!(lifecycle::recover_cut_turn(&rt.board, chief.id, None).unwrap(), None);
    assert!(ledger.message(q.id).unwrap().unwrap().read_at_ms.is_some());

    // Switch and Person cuts are consumed without double re-queuing.
    ledger.task_set_state(task.id, cf_proto::TaskState::Done, 15).unwrap();
    for code in [cf_engine::text::CutBy::Switch.code(), cf_engine::text::CutBy::Person.code()] {
        ledger.turn_cut(chief.id, 15, Some(msg.id), code).unwrap();
        assert_eq!(lifecycle::recover_cut_turn(&rt.board, chief.id, None).unwrap(), None);
        assert!(ledger.message(msg.id).unwrap().unwrap().read_at_ms.is_some());
        assert!(ledger.turn_under_way(chief.id).unwrap().is_none());
    }
}

#[tokio::test]
async fn recover_cut_turn_requeues_worker_message_only_when_task_matches_and_working() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(1)));
    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let ledger = rt.board.ledger();
    let project = ledger.project_add("demo", "Demo", &proj_dir.to_string_lossy(), 1).unwrap();
    let worker = ledger
        .member_add(
            &cf_ledger::NewMember {
                project_id: project.id,
                name: "w1",
                role: MemberRole::Worker,
                roles: &[MemberRole::Worker],
                tier: Some(Tier::Standard),
                harness: "mock",
                model: None,
                model_name: None,
                effort: None,
                args: &[],
                pass: "p-w1",
                backup_of: None,
                own_hands: false,
            },
            1,
        )
        .unwrap();
    let t1 = ledger.task_add(project.id, "Task 1", "Details 1", 2).unwrap();
    let t2 = ledger.task_add(project.id, "Task 2", "Details 2", 2).unwrap();
    ledger.task_set_state(t1.id, cf_proto::TaskState::Working, 4).unwrap();
    // `MessageKind::Task` (initial brief and sent-back rework notes) is already surfaced by
    // `Board::standing_task`, so it is not re-queued (which would suppress `You hold T-<n>`).
    let task_msg = ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: project.id,
                to: cf_ledger::Party::Member(worker.id),
                from: cf_ledger::Party::Person,
                task_id: Some(t1.id),
                kind: cf_proto::MessageKind::Task,
                body: "do t1",
                reply_to: None,
            },
            5,
        )
        .unwrap();
    ledger.mark_read(&[task_msg.id], 6).unwrap();
    ledger.turn_began(worker.id, 6).unwrap();
    ledger.turn_read(worker.id, task_msg.id).unwrap();
    assert_eq!(lifecycle::recover_cut_turn(&rt.board, worker.id, Some(t1.id)).unwrap(), None);
    assert!(ledger.message(task_msg.id).unwrap().unwrap().read_at_ms.is_some());
    assert!(ledger.turn_under_way(worker.id).unwrap().is_none());

    // A follow-up Answer/Note read mid-turn IS recovered when the task matches and is Working.
    let msg = ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: project.id,
                to: cf_ledger::Party::Member(worker.id),
                from: cf_ledger::Party::Person,
                task_id: Some(t1.id),
                kind: cf_proto::MessageKind::Answer,
                body: "use port 8080",
                reply_to: None,
            },
            7,
        )
        .unwrap();
    ledger.mark_read(&[msg.id], 8).unwrap();
    ledger.turn_began(worker.id, 8).unwrap();
    ledger.turn_read(worker.id, msg.id).unwrap();

    // Starting t2's pane does not steal or drop t1's cut marker.
    assert_eq!(lifecycle::recover_cut_turn(&rt.board, worker.id, Some(t2.id)).unwrap(), None);
    assert!(ledger.turn_under_way(worker.id).unwrap().is_some());

    // Starting t1's pane while Working with nothing unread re-queues msg and clears turns_under_way.
    assert_eq!(
        lifecycle::recover_cut_turn(&rt.board, worker.id, Some(t1.id)).unwrap(),
        Some(lifecycle::CutTurnRecovery::Requeued(msg.id))
    );
    assert!(ledger.message(msg.id).unwrap().unwrap().read_at_ms.is_none());
    assert!(ledger.turn_under_way(worker.id).unwrap().is_none());

    // When a `started_again` nudge is already unread on t1, return a StandingNotice instead of
    // duplicating unread wakes.
    ledger.mark_read(&[msg.id], 9).unwrap();
    let nudge = ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: project.id,
                to: cf_ledger::Party::Member(worker.id),
                from: cf_ledger::Party::Board,
                task_id: Some(t1.id),
                kind: cf_proto::MessageKind::Nudge,
                body: "Your terminal was started again.",
                reply_to: None,
            },
            9,
        )
        .unwrap();
    ledger.turn_began(worker.id, 9).unwrap();
    ledger.turn_read(worker.id, msg.id).unwrap();
    assert!(matches!(
        lifecycle::recover_cut_turn(&rt.board, worker.id, Some(t1.id)).unwrap(),
        Some(lifecycle::CutTurnRecovery::StandingNotice { message_id, .. }) if message_id == msg.id
    ));
    assert!(ledger.message(msg.id).unwrap().unwrap().read_at_ms.is_some());
    ledger.mark_read(&[nudge.id], 10).unwrap();

    // Once Done (or Waiting), cut marker is cleared without re-queuing.
    ledger.task_set_state(t1.id, cf_proto::TaskState::Done, 10).unwrap();
    ledger.turn_began(worker.id, 10).unwrap();
    ledger.turn_read(worker.id, msg.id).unwrap();
    assert_eq!(lifecycle::recover_cut_turn(&rt.board, worker.id, Some(t1.id)).unwrap(), None);
    assert!(ledger.message(msg.id).unwrap().unwrap().read_at_ms.is_some());
    assert!(ledger.turn_under_way(worker.id).unwrap().is_none());
}

/// `A11-08`: no terminal outlives the host that started it: a grant an earlier host issued is
/// revoked when the store is opened.
#[tokio::test]
async fn a11_08_a_host_opening_the_store_revokes_every_grant_an_earlier_host_issued() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    {
        let board = Board::new(Ledger::open(&path).unwrap(), Arc::new(ManualClock::at(1_000)));
        let project = board.project_add(&Caller::Person, "/work/old", None).unwrap();
        let chief =
            board.member_add(&Caller::Person, &project, "chief", MemberRole::Chief, "mock", None, &[], "p-c").unwrap();
        board.ledger().run_grant_issue("rg-earlier-host", chief.id, None, 1, 1_000).unwrap();
        assert!(matches!(board.caller(Some("rg-earlier-host")), Ok(Caller::Member(_))));
    }
    let cfg = BoardConfig {
        ledger_path: path.clone(),
        launches_root: tmp.path().join("launches"),
        cf4: PathBuf::from("/usr/bin/true"),
        env: Env::from_pairs([("HOME", tmp.path().as_os_str().to_os_string())]),
        harnesses: vec![Arc::new(MockHarness("mock"))],
        leftovers: Leftovers::End,
        #[cfg(feature = "fault-inject")]
        crash_at: None,
    };
    let rt = BoardRuntime::open_with(
        Ledger::open(&path).unwrap(),
        Arc::new(ManualClock::at(2_000)),
        cfg,
        &tmp.path().join("host.sock"),
        Arc::new(PaneRegistry::new()),
        tokio::runtime::Handle::current(),
    )
    .unwrap();
    assert_eq!(rt.board.ledger().run_grant_lookup("rg-earlier-host").unwrap().unwrap().revoked_at_ms, Some(2_000));
    assert!(matches!(
        rt.handle(Some("rg-earlier-host"), Some("old"), None, None, BoardCall::Show),
        Err(BoardError::NotAllowed(_))
    ));
}

/// A terminal in its harness's error, its spent quota's recovery set for `until`.
fn errored_pane(pane_id: &str, until: Option<u64>) -> LivePane {
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
    telling.status(0, Some(ProgramState::Error));
    let mut live = dummy_live_pane(pane_id, "rg-q", telling);
    live.quota_error_until_ms = until.map(EpochMs::from_raw);
    live
}

/// A note from the person that waits in `key`'s terminal.
fn unread_in(rt: &BoardRuntime, p: &cf_ledger::Project, key: PaneKey) {
    let note = cf_ledger::NewMessage {
        project_id: p.id,
        to: cf_ledger::Party::Member(key.member),
        from: cf_ledger::Party::Person,
        task_id: key.task,
        kind: cf_proto::MessageKind::Note,
        body: "go on",
        reply_to: None,
    };
    rt.board.ledger().message_add(&note, 4).unwrap();
    assert!(rt.next_unread(key).is_some());
}

fn armed(rt: &BoardRuntime, key: PaneKey) -> Option<u64> {
    rt.slots()
        .get(&key)
        .and_then(|slot| slot.live.as_ref())
        .and_then(|live| live.quota_error_until_ms)
        .map(EpochMs::as_u64)
}

fn latched(rt: &BoardRuntime, key: PaneKey) -> bool {
    rt.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| live.quota_recover_on_unread)
}

#[test]
fn only_a_spent_quota_sets_a_recovery_for_a_terminal_whose_error_stood() {
    use cf_harness::record::Refused as R;
    let cooldown = Cooldown { until_ms: NOW_EPOCH.saturating_add_ms(5), reason: "spent", scope: QuotaScope::Bucket };
    // At the reset its record said, whatever the member's rest is.
    let reset = Some(NOW_EPOCH.saturating_add_ms(3_600_000));
    assert_eq!(quota_recovery_at(Some(&refusal(R::Quota)), Some(cooldown), NOW_EPOCH), reset);
    for refused in [R::Credits, R::ModelUnavailable] {
        assert_eq!(quota_recovery_at(Some(&refusal(refused)), Some(cooldown), NOW_EPOCH), None, "{refused:?}");
    }
    // An error that is no provider's refusal.
    assert_eq!(quota_recovery_at(None, None, NOW_EPOCH), None);
    let quota = refusal(R::Quota);
    let refused = Refused::of(&quota, NOW_EPOCH, QuotaScope::Bucket);
    let rest = refused.cooldown();
    assert_eq!(quota_recovery_at(Some(&quota), Some(rest), NOW_EPOCH), reset);
}

#[tokio::test]
async fn a_terminal_left_in_a_quota_error_wakes_the_delivery_loop_with_nothing_in_line() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = bucket_runtime(tmp.path());
    let base = Instant::now();
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(1_000), base), None);
    // No task waits in line, and no rest holds any back.
    assert_eq!(rt.board.next_cooldown_expiry().unwrap(), None);
    rt.slots().insert(
        PaneKey::own(1),
        TerminalSlot { live: Some(errored_pane("p1", Some(NOW + 5_000))), ..Default::default() },
    );
    let deadline = rt.next_delivery_deadline(UptimeMs::from_raw(1_000), base).unwrap();
    let wait = deadline.saturating_duration_since(Instant::now());
    assert!(wait > Duration::from_millis(4_000) && wait <= Duration::from_millis(5_000), "{wait:?}");
    // A terminal in an error that set none does not wake it.
    rt.slots().get_mut(&PaneKey::own(1)).unwrap().live.as_mut().unwrap().quota_error_until_ms = None;
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(1_000), base), None);
}

#[tokio::test]
async fn a_quota_error_whose_rest_ended_is_recovered_once_and_only_where_work_waits() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = make_runtime_with(tmp.path(), Arc::clone(&clock), vec![Arc::new(BucketHarness("shared", None))]);
    let p = project_of(&rt, tmp.path(), "p");
    let paused = project_of(&rt, tmp.path(), "q");
    let worker = |project: &cf_ledger::Project, name: &str| {
        let member = member_on(&rt, project, name, MemberRole::Worker, "shared", None, None);
        routed_task_on(&rt, project, &member)
    };
    let due = worker(&p, "w1");
    let unset = worker(&p, "w2");
    let not_in_error = worker(&p, "w3");
    let stopped = worker(&p, "w4");
    // Its task waits on an answer: nothing to read, and no task under way to be reminded of.
    let nothing_waits = worker(&p, "w5");
    rt.board.ledger().task_set_state(nothing_waits.task.unwrap(), cf_proto::TaskState::Waiting, 3).unwrap();
    let resting = worker(&p, "w6");
    let later = worker(&p, "w7");
    let in_paused = worker(&paused, "w8");
    for key in [due, unset, not_in_error, stopped, resting, later, in_paused] {
        unread_in(&rt, if key == in_paused { &paused } else { &p }, key);
    }
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "shared", None, None);
    let lead_key = PaneKey::own(lead.id);
    unread_in(&rt, &p, lead_key);
    rt.board.ledger().member_set_stopped(stopped.member, true).unwrap();
    rt.board.record_cooldown(resting.member, NOW + 60_000, "spent").unwrap();
    rt.set_paused(paused.id, true);
    let at = |key: PaneKey, until: Option<u64>| {
        let mut live = errored_pane(&format!("p{}", key.member), until);
        if key == not_in_error {
            live.telling.status(1, Some(ProgramState::Idle));
        }
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
    };
    for key in [due, not_in_error, stopped, nothing_waits, resting, in_paused, lead_key] {
        at(key, Some(NOW - 1));
    }
    at(unset, None);
    at(later, Some(NOW + 1_000));

    // A worker's task terminal and a lead's own, each tried once for its refusal.
    let mut found = rt.quota_recoveries_due();
    found.sort_by_key(|(key, _)| key.member);
    let lead_pane = format!("p{}", lead.id);
    let due_pane = format!("p{}", due.member);
    assert_eq!(found, [(due, due_pane.clone()), (lead_key, lead_pane.clone())]);
    // Taken, each that was due, whatever came of it; one still resting is looked at again when
    // its rest ends; one not due yet is left as it is; one with nothing to read waits for what
    // comes.
    for key in [due, unset, not_in_error, stopped, nothing_waits, in_paused, lead_key] {
        assert_eq!(armed(&rt, key), None, "{key:?}");
    }
    for key in [due, unset, not_in_error, stopped, in_paused, lead_key, resting, later] {
        assert!(!latched(&rt, key), "{key:?}");
    }
    assert!(latched(&rt, nothing_waits));
    assert_eq!(armed(&rt, resting), Some(NOW + 60_000));
    assert_eq!(armed(&rt, later), Some(NOW + 1_000));
    assert_eq!(rt.quota_recoveries_due(), []);
    assert!(latched(&rt, nothing_waits));

    // Its terminal is ended, only while it is still that pane, for the next pass to start it
    // again on its conversation.
    assert!(rt.recover_after_quota_rest(due, &due_pane));
    assert!(rt.slots().get(&due).unwrap().live.is_none());
    assert!(!rt.recover_after_quota_rest(due, &due_pane));
    rt.slots().get_mut(&lead_key).unwrap().live = Some(errored_pane("p-started-by-the-person", None));
    assert!(!rt.recover_after_quota_rest(lead_key, &lead_pane));
    assert_eq!(rt.slots().get(&lead_key).unwrap().live.as_ref().unwrap().pane_id, "p-started-by-the-person");

    // Its rest over, the one still resting falls due then, as does the one set for later.
    clock.advance(60_000);
    let mut found = rt.quota_recoveries_due();
    found.sort_by_key(|(key, _)| key.member);
    assert_eq!(found, [(resting, format!("p{}", resting.member)), (later, format!("p{}", later.member))]);
    assert_eq!(rt.quota_recoveries_due(), []);
}

#[tokio::test]
async fn a_report_other_than_an_error_forgets_a_quota_recovery_and_try_again_now_makes_it_due() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = bucket_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "shared", None, None);
    let w3 = member_on(&rt, &p, "w3", MemberRole::Worker, "other", None, None);
    let w3_pane = format!("p{}", w3.id);
    let keys = [w1, w2, w3].map(|member| {
        let key = routed_task_on(&rt, &p, &member);
        unread_in(&rt, &p, key);
        rt.board.record_cooldown(member.id, NOW + 3_600_000, "spent").unwrap();
        let live = errored_pane(&format!("p{}", member.id), Some(NOW + 3_600_000));
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        key
    });

    // Still an error: kept. Anything else: forgotten.
    rt.reported(keys[2], &w3_pane, Some((ProgramState::Error, None)));
    assert_eq!(armed(&rt, keys[2]), Some(NOW + 3_600_000));
    rt.reported(keys[2], &w3_pane, Some((ProgramState::Idle, None)));
    assert_eq!(armed(&rt, keys[2]), None);

    // "Try again now" on w1: its rest and w2's (same harness and bucket) end, and both
    // terminals are recovered by the next pass, not at the old reset.
    assert_eq!(rt.quota_recoveries_due(), []);
    rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "w1".to_owned() }).unwrap();
    let mut found: Vec<PaneKey> = rt.quota_recoveries_due().into_iter().map(|(key, _)| key).collect();
    found.sort_by_key(|key| key.member);
    assert_eq!(found, [keys[0], keys[1]]);
}

#[tokio::test]
async fn try_again_now_starts_again_a_terminal_left_in_a_credit_refusal_and_no_terminal_that_is_well() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = bucket_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "shared", None, None);
    let spent = routed_task_on(&rt, &p, &w1);
    rt.slots().insert(spent, TerminalSlot { live: Some(errored_pane("p1", None)), ..Default::default() });
    let well = [ProgramState::Idle, ProgramState::Working].map(|state| {
        let key = routed_task_on(&rt, &p, &w2);
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
        telling.status(0, Some(state));
        let live = dummy_live_pane(&format!("p2-{state:?}"), "rg-w", telling);
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        key
    });

    // Credit spent, with no backup: w1 and w2 (same bucket) rest, and w1's terminal stays in
    // its error, never started again by itself.
    let credits = refusal(cf_harness::record::Refused::Credits);
    rt.error_stood(spent, "p1", 0, None, (Some(credits.clone()), None));
    assert!(rt.board.active_cooldown(w2.id).unwrap().is_some());
    assert_eq!(armed(&rt, spent), None);
    assert_eq!(
        quota_recovery_at(
            Some(&credits),
            Some(Refused::of(&credits, NOW_EPOCH, QuotaScope::Bucket).cooldown()),
            NOW_EPOCH
        ),
        None
    );

    // The person tops up and asks w1 to try again: its terminal is due now; w2's are left be.
    rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "w1".to_owned() }).unwrap();
    assert_eq!(armed(&rt, spent), Some(0));
    for key in well {
        assert_eq!(armed(&rt, key), None);
    }
    assert_eq!(rt.quota_recoveries_due().into_iter().map(|(key, _)| key).collect::<Vec<_>>(), [spent]);
}

#[tokio::test]
async fn a_terminal_ended_after_its_quota_rest_is_started_again_on_its_own_conversation() {
    struct Recording {
        seen: Arc<Mutex<Vec<String>>>,
    }
    impl Harness for Recording {
        fn id(&self) -> &'static str {
            "rec"
        }
        fn flags(&self) -> &'static [Flag] {
            &[]
        }
        fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
            let tag = match member.conversation {
                Some(cf_harness::Conversation::TakeUp { name }) => format!("takeup:{name}"),
                Some(cf_harness::Conversation::New { name }) => format!("new:{name}"),
                None => "none".to_owned(),
            };
            self.seen.lock().unwrap().push(tag);
            LaunchSpec { conversation: Named::AsAsked, ..MockHarness("rec").launch(member) }
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let harness = Arc::new(Recording { seen: Arc::clone(&seen) });
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![harness]);
    let p = project_of(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "rec", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    rt.board.ledger().conversation_set(w1.id, key.task, "rec", "sess-w1", 10).unwrap();
    unread_in(&rt, &p, key);
    rt.slots().insert(key, TerminalSlot { live: Some(errored_pane("p-q", Some(NOW - 1))), ..Default::default() });

    assert_eq!(rt.quota_recoveries_due(), [(key, "p-q".to_owned())]);
    assert!(rt.recover_after_quota_rest(key, "p-q"));
    // The next pass starts it again, on the conversation it was in, for what waits there.
    rt.deliver();
    assert_eq!(seen.lock().unwrap().as_slice(), ["takeup:sess-w1"]);
    assert!(rt.slots().get(&key).unwrap().live.as_ref().is_some_and(|live| live.pane_id != "p-q"));
}

/// A message from `from`, about `about`, that waits in `key`'s terminal.
fn message_in(
    rt: &BoardRuntime,
    p: &cf_ledger::Project,
    key: PaneKey,
    from: cf_ledger::Party,
    about: Option<i64>,
    kind: cf_proto::MessageKind,
) {
    let message = cf_ledger::NewMessage {
        project_id: p.id,
        to: cf_ledger::Party::Member(key.member),
        from,
        task_id: about,
        kind,
        body: "news",
        reply_to: None,
    };
    rt.board.ledger().message_add(&message, 5).unwrap();
    assert!(rt.next_unread(key).is_some());
}

#[tokio::test]
async fn a_coordinator_whose_quota_rest_ended_with_nothing_to_read_is_recovered_by_the_first_message_that_comes() {
    let tmp = tempfile::tempdir().unwrap();
    let rt =
        make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(BucketHarness("shared", None))]);
    let p = project_of(&rt, tmp.path(), "p");
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "shared", None, None);
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "shared", None, None);
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let (lead_key, chief_key) = (PaneKey::own(lead.id), PaneKey::own(chief.id));
    let pane = |key: PaneKey| format!("p{}", key.member);
    for key in [lead_key, chief_key] {
        rt.slots()
            .insert(key, TerminalSlot { live: Some(errored_pane(&pane(key), Some(NOW - 1))), ..Default::default() });
    }

    // Its rest over with nothing to read: it waits for what comes, and sets no deadline (the
    // pass would find nothing each time it woke).
    assert_eq!(rt.quota_recoveries_due(), []);
    for key in [lead_key, chief_key] {
        assert_eq!((armed(&rt, key), latched(&rt, key)), (None, true), "{key:?}");
    }
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(1_000), Instant::now()), None);
    // Still nothing: it waits on.
    assert_eq!(rt.quota_recoveries_due(), []);
    assert!(latched(&rt, lead_key) && latched(&rt, chief_key));
    // A report other than an error forgets it.
    rt.reported(chief_key, &pane(chief_key), Some((ProgramState::Idle, None)));
    assert!(!latched(&rt, chief_key));
    let mut again = errored_pane("p-chief-again", None);
    again.quota_recover_on_unread = true;
    rt.slots().get_mut(&chief_key).unwrap().live = Some(again);

    // A worker's question to the lead about the task it holds, the board's note to the Chief:
    // neither leads it, and each recovers its terminal, once.
    let holds = routed_task_on(&rt, &p, &worker).task;
    message_in(&rt, &p, lead_key, cf_ledger::Party::Member(worker.id), holds, cf_proto::MessageKind::Question);
    message_in(&rt, &p, chief_key, cf_ledger::Party::Board, None, cf_proto::MessageKind::Note);
    let mut found = rt.quota_recoveries_due();
    found.sort_by_key(|(key, _)| key.member);
    assert_eq!(found, [(lead_key, pane(lead_key)), (chief_key, "p-chief-again".to_owned())]);
    assert!(!latched(&rt, lead_key) && !latched(&rt, chief_key));
    assert_eq!(rt.quota_recoveries_due(), []);
    assert!(rt.recover_after_quota_rest(lead_key, &pane(lead_key)));
    assert!(rt.slots().get(&lead_key).unwrap().live.is_none());
}

#[tokio::test]
async fn a_worker_cut_off_in_its_task_is_recovered_with_one_line_to_read_once_its_terminal_is_ended() {
    let tmp = tempfile::tempdir().unwrap();
    let rt =
        make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(BucketHarness("shared", None))]);
    let p = project_of(&rt, tmp.path(), "p");
    let worker = |name: &str| {
        let member = member_on(&rt, &p, name, MemberRole::Worker, "shared", None, None);
        routed_task_on(&rt, &p, &member)
    };
    let (mid, replaced, waited, started, rests_again) =
        (worker("w1"), worker("w2"), worker("w3"), worker("w4"), worker("w5"));
    unread_in(&rt, &p, waited);
    rt.board.record_cooldown(started.member, NOW + 3_600_000, "spent").unwrap();
    let pane = |key: PaneKey| format!("p{}", key.member);
    for (key, until) in
        [(mid, NOW - 1), (replaced, NOW - 1), (waited, NOW - 1), (started, NOW + 3_600_000), (rests_again, NOW - 1)]
    {
        rt.slots()
            .insert(key, TerminalSlot { live: Some(errored_pane(&pane(key), Some(until))), ..Default::default() });
    }
    let waiting = |key: PaneKey| rt.board.waiting_for(key.member, key.task).unwrap();

    // Its task under way and nothing to read: due all the same.
    let mut found = rt.quota_recoveries_due();
    found.sort_by_key(|(key, _)| key.member);
    let keys: Vec<PaneKey> = found.iter().map(|(key, _)| *key).collect();
    assert_eq!(keys, [mid, replaced, waited, rests_again]);

    // Ended, then written one line about its task, for the next pass to start it again.
    assert_eq!(waiting(mid), 0);
    assert!(rt.recover_after_quota_rest(mid, &pane(mid)));
    assert!(rt.slots().get(&mid).unwrap().live.is_none());
    assert_eq!(waiting(mid), 1);
    assert!(!rt.recover_after_quota_rest(mid, &pane(mid)));
    assert_eq!(waiting(mid), 1);
    // A terminal the person started again meanwhile: not ended, nor written to.
    rt.slots().get_mut(&replaced).unwrap().live = Some(errored_pane("p-started-by-the-person", None));
    assert!(!rt.recover_after_quota_rest(replaced, &pane(replaced)));
    assert_eq!(waiting(replaced), 0);
    // Something waited already: ended, with no line on top of it.
    assert!(rt.recover_after_quota_rest(waited, &pane(waited)));
    assert_eq!(waiting(waited), 1);
    // Rested again before it was ended: left as it is, and looked at again when that rest ends.
    rt.board.record_cooldown(rests_again.member, NOW + 60_000, "spent again").unwrap();
    assert!(!rt.recover_after_quota_rest(rests_again, &pane(rests_again)));
    assert_eq!(armed(&rt, rests_again), Some(NOW + 60_000));
    assert!(rt.slots().get(&rests_again).unwrap().live.is_some());
    assert_eq!(waiting(rests_again), 0);

    // "Try again now": due at once, and recovered the same way.
    assert_eq!(rt.quota_recoveries_due(), []);
    rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "w4".to_owned() }).unwrap();
    assert_eq!(rt.quota_recoveries_due(), [(started, pane(started))]);
    assert!(rt.recover_after_quota_rest(started, &pane(started)));
    assert_eq!(waiting(started), 1);
}

/// `T-378`: after a host restart, a question the Chief read in the turn cut is brought again, or
/// told of, only while it waits for an answer. Once its task is cancelled, or cancelled and
/// deleted, it waits for none: the cut turn is consumed with no notice, and the question stays
/// read, whether or not something else waits for the Chief. One about a task under way is
/// brought again, as before.
#[tokio::test]
async fn recover_cut_turn_leaves_a_question_whose_task_is_over_or_deleted() {
    for end in ["cancelled", "deleted", "under way"] {
        for other_unread in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(1)));
            let proj_dir = tmp.path().join("proj");
            std::fs::create_dir_all(&proj_dir).unwrap();
            let ledger = rt.board.ledger();
            let project = ledger.project_add("demo", "Demo", &proj_dir.to_string_lossy(), 1).unwrap();
            let add = |name: &str, role: MemberRole, tier: Option<Tier>| {
                let pass = format!("p-{name}");
                let new = cf_ledger::NewMember {
                    project_id: project.id,
                    name,
                    role,
                    roles: &[],
                    tier,
                    harness: "mock",
                    model: None,
                    model_name: None,
                    effort: None,
                    args: &[],
                    pass: &pass,
                    backup_of: None,
                    own_hands: false,
                };
                ledger.member_add(&new, 1).unwrap()
            };
            let chief = add("chief", MemberRole::Chief, None);
            let worker = add("w1", MemberRole::Worker, Some(Tier::Standard));
            let task = ledger.task_add(project.id, "Build thing", "Details", 2).unwrap();
            ledger.task_set_assignee(task.id, Some(worker.id), 3).unwrap();
            ledger.task_set_state(task.id, cf_proto::TaskState::Waiting, 3).unwrap();
            let question = ledger
                .message_add(
                    &cf_ledger::NewMessage {
                        project_id: project.id,
                        to: cf_ledger::Party::Member(chief.id),
                        from: cf_ledger::Party::Member(worker.id),
                        task_id: Some(task.id),
                        kind: cf_proto::MessageKind::Question,
                        body: "which port?",
                        reply_to: None,
                    },
                    4,
                )
                .unwrap();
            ledger.mark_read(&[question.id], 5).unwrap();
            ledger.turn_began(chief.id, 5).unwrap();
            ledger.turn_read(chief.id, question.id).unwrap();
            if end != "under way" {
                ledger.task_set_state(task.id, cf_proto::TaskState::Cancelled, 6).unwrap();
            }
            if end == "deleted" {
                ledger.task_delete(task.id, 6).unwrap();
            }
            if other_unread {
                ledger
                    .message_add(
                        &cf_ledger::NewMessage {
                            project_id: project.id,
                            to: cf_ledger::Party::Member(chief.id),
                            from: cf_ledger::Party::Person,
                            task_id: None,
                            kind: cf_proto::MessageKind::Note,
                            body: "Are you there?",
                            reply_to: None,
                        },
                        7,
                    )
                    .unwrap();
            }

            let recovered = lifecycle::recover_cut_turn(&rt.board, chief.id, None).unwrap();
            let read = ledger.message(question.id).unwrap().unwrap().read_at_ms;
            let case = format!("{end}, other unread: {other_unread}");
            assert!(ledger.turn_under_way(chief.id).unwrap().is_none(), "{case}");
            match (end, other_unread) {
                ("under way", false) => {
                    assert_eq!(recovered, Some(lifecycle::CutTurnRecovery::Requeued(question.id)), "{case}");
                    assert_eq!(read, None, "{case}");
                }
                ("under way", true) => {
                    let Some(lifecycle::CutTurnRecovery::StandingNotice { message_id, .. }) = recovered else {
                        panic!("{case}: {recovered:?}");
                    };
                    assert_eq!((message_id, read), (question.id, Some(5)), "{case}");
                }
                _ => assert_eq!((recovered, read), (None, Some(5)), "{case}"),
            }
        }
    }
}

/// `T-378`: a store written before questions were read as their task ended: a worker's question to
/// the Chief was left unread when the task was accepted. It waits for no answer, so it is not
/// counted among what waits for the Chief in the board's view, and it does not stand in the way
/// of a host-cut message brought again: that is brought, not told of in a notice.
#[tokio::test]
async fn a_question_left_unread_on_an_accepted_task_is_not_counted_nor_holds_back_a_cut_message() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(1)));
    let project = project_of(&rt, tmp.path(), "demo");
    let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "mock", None, None);
    let worker = member_on(&rt, &project, "w1", MemberRole::Worker, "mock", None, None);
    let ledger = rt.board.ledger();
    let task = ledger.task_add(project.id, "Build thing", "Details", 2).unwrap();
    ledger.task_set_assignee(task.id, Some(worker.id), 2).unwrap();
    ledger.task_set_state(task.id, cf_proto::TaskState::Finished, 3).unwrap();
    let to_chief = |from: cf_ledger::Party, task_id: Option<i64>, kind: cf_proto::MessageKind, body: &str| {
        let new = cf_ledger::NewMessage {
            project_id: project.id,
            to: cf_ledger::Party::Member(chief.id),
            from,
            task_id,
            kind,
            body,
            reply_to: None,
        };
        ledger.message_add(&new, 4).unwrap()
    };
    let stale =
        to_chief(cf_ledger::Party::Member(worker.id), Some(task.id), cf_proto::MessageKind::Question, "Which port?");
    let note = to_chief(cf_ledger::Party::Person, None, cf_proto::MessageKind::Note, "Hello.");
    let unread = |rt: &BoardRuntime| rt.member_view(&chief, crate::board::views::Viewer::Person).unwrap().unread;
    assert_eq!(ledger.unread_for_member(chief.id).unwrap().len(), 2);
    assert_eq!(unread(&rt), 1);

    // The note is read in a turn the host cut: it is brought again, with nothing ahead of it.
    ledger.mark_read(&[note.id], 5).unwrap();
    assert_eq!(unread(&rt), 0);
    ledger.turn_began(chief.id, 5).unwrap();
    ledger.turn_read(chief.id, note.id).unwrap();
    assert_eq!(
        lifecycle::recover_cut_turn(&rt.board, chief.id, None).unwrap(),
        Some(lifecycle::CutTurnRecovery::Requeued(note.id))
    );
    assert!(ledger.message(stale.id).unwrap().unwrap().read_at_ms.is_none());
}

/// `T-415`: a coordinator brought a worker's notes about one task with that task's result in
/// one read is given all of them again if it reads again in the same turn; the ledger keeps the
/// result as what the turn read, so that a turn cut short by the host brings the result again.
#[tokio::test]
async fn notes_and_a_result_read_together_are_given_again_together_and_a_cut_turn_keeps_the_result() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let ledger = rt.board.ledger();
    ledger.run_grant_issue("rg-chief", chief.id, None, 1, 10_000).unwrap();
    let task = ledger.task_add(p.id, "Say hi", "Write hi.", 2).unwrap();
    ledger.task_set_state(task.id, cf_proto::TaskState::Done, 3).unwrap();
    let from_w1 = |kind, body| {
        ledger
            .message_add(
                &cf_ledger::NewMessage {
                    project_id: p.id,
                    to: cf_ledger::Party::Member(chief.id),
                    from: cf_ledger::Party::Member(w1.id),
                    task_id: Some(task.id),
                    kind,
                    body,
                    reply_to: None,
                },
                4,
            )
            .unwrap()
    };
    let notes = [from_w1(cf_proto::MessageKind::Note, "Halfway."), from_w1(cf_proto::MessageKind::Note, "Tests.")];
    let result = from_w1(cf_proto::MessageKind::Result, "Wrote hi.");
    let all: Vec<String> =
        [notes[0].id, notes[1].id, result.id].into_iter().map(cf_proto::board::message_label).collect();

    // In a turn of its own.
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
    telling.status(0, Some(ProgramState::Idle));
    telling.status(0, Some(ProgramState::Working));
    let mut live = dummy_live_pane("chief-pane", "rg-chief", telling);
    live.has_read = true;
    live.briefed = true;
    live.turn_began_ms = Some(EpochMs::from_raw(5));
    rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });
    ledger.turn_began(chief.id, 5).unwrap();
    let read = || match rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Inbox).unwrap() {
        BoardReply::Inbox { messages, again, more, .. } => {
            (messages.into_iter().map(|m| m.id).collect::<Vec<_>>(), again, more)
        }
        other => panic!("expected Inbox, got {other:?}"),
    };

    // One read brings all three, and reads them all.
    assert_eq!(read(), (all.clone(), false, 0));
    for id in [notes[0].id, notes[1].id, result.id] {
        assert!(ledger.message(id).unwrap().unwrap().read_at_ms.is_some());
    }
    // Asked again in the same turn: all three again, nothing new.
    assert_eq!(read(), (all, true, 0));
    // What the turn read is the result, in the pane and in the ledger.
    let kept = rt
        .slots()
        .get(&PaneKey::own(chief.id))
        .and_then(|slot| slot.live.as_ref())
        .and_then(|live| live.read_this_turn.as_ref())
        .and_then(Brought::kept);
    assert_eq!(kept, Some(result.id));
    assert_eq!(ledger.turn_under_way(chief.id).unwrap().map(|(_, read, _)| read), Some(Some(result.id)));

    // The host ends in the middle of the turn: its next start brings the result again; the
    // notes, read with it, stay read.
    assert_eq!(
        lifecycle::recover_cut_turn(&rt.board, chief.id, None).unwrap(),
        Some(lifecycle::CutTurnRecovery::Requeued(result.id))
    );
    assert!(ledger.message(result.id).unwrap().unwrap().read_at_ms.is_none());
    for note in &notes {
        assert!(ledger.message(note.id).unwrap().unwrap().read_at_ms.is_some());
    }
}

#[tokio::test]
async fn a_handover_read_before_working_survives_a_host_cut_once() {
    use lifecycle::CutTurnRecovery;

    for order in ["working first", "working late", "cut before working"] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
        let key = PaneKey::own(chief.id);
        let ledger = rt.board.ledger();
        ledger.run_grant_issue("rg-chief", chief.id, None, 1, 10_000).unwrap();
        message_in(&rt, &p, key, cf_ledger::Party::Board, None, cf_proto::MessageKind::Handover);
        let id = rt.next_unread(key).unwrap();
        let label = cf_proto::board::message_label(id);
        let telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        let live = dummy_live_pane("chief-pane", "rg-chief", telling);
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        let report = |state| rt.reported(key, "chief-pane", Some((state, None)));
        report(ProgramState::Idle);
        if order == "working first" {
            report(ProgramState::Working);
        }
        let reply = rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Inbox).unwrap();
        let BoardReply::Inbox { messages, again: false, more: 0, .. } = reply else {
            panic!("{order}: {reply:?}");
        };
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].id, label);
        assert!(ledger.message(id).unwrap().unwrap().read_at_ms.is_some());
        if order == "working late" {
            report(ProgramState::Working);
        }

        // Lose the pane without an end-of-turn report. Only durable state survives the cut.
        rt.slots().remove(&key);
        let turn = ledger.turn_under_way(chief.id).unwrap();
        let first = lifecycle::recover_cut_turn(&rt.board, chief.id, None).unwrap();
        let second = lifecycle::recover_cut_turn(&rt.board, chief.id, None).unwrap();
        let unread = rt.next_unread(key);
        assert_eq!(turn, Some((10_000, Some(id), text::CutBy::Host.code())), "{order}");
        assert_eq!(second, None, "{order}");
        assert_eq!(first, Some(CutTurnRecovery::Requeued(id)), "{order}");
        assert_eq!(unread, Some(id), "{order}");
        // With nothing else waiting, a notice on its own would never wake
        // an idle pane. The usual delivery pass must actually send a line.
        let path = tmp.path().join("door");
        let mut live = dummy_live_pane("next", "rg-next", Telling::new(Way::File, 0, 0));
        live.door = DeliveryDoor::File { path: path.clone() };
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        rt.reported(key, "next", Some((ProgramState::Idle, None)));
        rt.deliver();
        assert_eq!(std::fs::read_to_string(path).unwrap(), text::pointer(false));
    }
}

#[tokio::test]
async fn early_read_survives_delivery_and_late_working_until_this_turn_ends() {
    for end in ["done", "done without working", "idle", "withdrawn"] {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(10_000));
        let rt = make_runtime(tmp.path(), clock.clone());
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
        let key = PaneKey::own(chief.id);
        let ledger = rt.board.ledger();
        ledger.run_grant_issue("rg-chief", chief.id, None, 1, 10_000).unwrap();
        let path = tmp.path().join("door");
        let mut live = dummy_live_pane("pane", "rg-chief", Telling::new(Way::File, 0, 0));
        live.door = DeliveryDoor::File { path: path.clone() };
        live.cut_turn_at_start = Some("previous interruption".to_owned());
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        let report = |state| rt.reported(key, "pane", Some((state, None)));
        let read = |op| rt.handle(Some("rg-chief"), Some("p"), None, Some(op), BoardCall::Inbox).unwrap();
        report(ProgramState::Idle);
        // An empty first read carries a brief, but cannot create or block a turn.
        assert!(matches!(read("empty"), BoardReply::Inbox { messages, .. } if messages.is_empty()));
        assert_eq!(ledger.turn_under_way(chief.id).unwrap(), None);
        unread_in(&rt, &p, key);
        let a = rt.next_unread(key).unwrap();
        // Exercise both a second message already waiting and one arriving after A.
        let already_waiting = matches!(end, "done" | "idle");
        if already_waiting {
            unread_in(&rt, &p, key);
        }
        let first = read("first");
        assert_eq!(read("first"), first);
        assert!(matches!(first, BoardReply::Inbox { again: false, more, .. } if more == u32::from(already_waiting)));
        if !already_waiting {
            unread_in(&rt, &p, key);
        }
        let b = rt.next_unread(key).unwrap();
        assert_ne!(a, b);
        clock.advance(10_000);
        rt.step(key);
        assert!(!path.exists(), "{end}: B cannot displace A before Working");
        if end != "done without working" {
            report(ProgramState::Working);
            report(ProgramState::Blocked);
            report(ProgramState::Working);
        }
        let BoardReply::Inbox { messages, again: true, more: 1, brief, standing } = read("repeat") else {
            panic!("{end}: lost the first read");
        };
        assert_eq!(messages[0].id, cf_proto::board::message_label(a));
        assert_eq!(standing.as_deref(), Some("previous interruption"));
        assert!(brief.is_some());
        assert_eq!(rt.next_unread(key), Some(b));
        assert_eq!(ledger.turn_under_way(chief.id).unwrap(), Some((10_000, Some(a), 0)));
        match end {
            "idle" => report(ProgramState::Idle),
            "withdrawn" => rt.reported(key, "pane", None),
            _ => report(ProgramState::Done),
        }
        assert_eq!(ledger.turn_under_way(chief.id).unwrap(), None, "{end}");
        if end == "withdrawn" {
            report(ProgramState::Idle);
        }
        rt.step(key);
        assert_eq!(std::fs::read_to_string(path).unwrap(), text::pointer(false));
        report(ProgramState::Working);
        assert_eq!(ledger.turn_under_way(chief.id).unwrap(), Some((20_000, None, 0)));
        let BoardReply::Inbox { messages, again: false, more: 0, brief: None, standing: None } = read("next") else {
            panic!("{end}: stale read on a new turn");
        };
        assert_eq!(messages[0].id, cf_proto::board::message_label(b));
        assert_eq!(ledger.turn_under_way(chief.id).unwrap(), Some((20_000, Some(b), 0)));
        report(ProgramState::Done);
        assert_eq!(lifecycle::recover_cut_turn(&rt.board, chief.id, None).unwrap(), None);
    }
}

#[tokio::test]
async fn early_worker_read_is_scoped_and_survives_late_reports_on_shutdown() {
    use lifecycle::CutTurnRecovery;
    for (working, more) in [(false, false), (false, true), (true, false), (true, true)] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        let p = project_of(&rt, tmp.path(), "p");
        let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
        let ledger = rt.board.ledger();
        let key = routed_task_on(&rt, &p, &worker);
        let sibling = routed_task_on(&rt, &p, &worker);
        for (k, grant) in [(key, "rg-1"), (sibling, "rg-2")] {
            ledger.run_grant_issue(grant, worker.id, k.task, 1, 10_000).unwrap();
            let live = dummy_live_pane(grant, grant, Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
            rt.slots().insert(k, TerminalSlot { live: Some(live), ..Default::default() });
            rt.reported(k, grant, Some((ProgramState::Idle, None)));
            message_in(&rt, &p, k, Party::Person, k.task, cf_proto::MessageKind::Answer);
        }
        let id = rt.next_unread(key).unwrap();
        let other = rt.next_unread(sibling).unwrap();
        let BoardReply::Inbox { messages, again: false, .. } =
            rt.handle(Some("rg-1"), Some("p"), None, None, BoardCall::Inbox).unwrap()
        else {
            panic!("expected the worker's first Answer");
        };
        assert_eq!(messages[0].id, cf_proto::board::message_label(id));
        // One legacy member may have two open tasks but only one durable marker.
        rt.reported(sibling, "rg-2", Some((ProgramState::Working, None)));
        assert!(rt.handle(Some("rg-2"), Some("p"), None, None, BoardCall::Inbox).is_err());
        rt.reported(sibling, "rg-2", Some((ProgramState::Idle, None)));
        assert_eq!(rt.next_unread(sibling), Some(other));
        if working {
            rt.reported(key, "rg-1", Some((ProgramState::Working, None)));
        }
        let queued = more.then(|| {
            unread_in(&rt, &p, key);
            rt.next_unread(key).unwrap()
        });
        rt.closing();
        rt.reported(key, "rg-1", Some((ProgramState::Done, None)));
        rt.reported(key, "rg-1", Some((ProgramState::Working, None)));
        rt.pane_ended(key, "rg-1");
        assert_eq!(lifecycle::recover_cut_turn(&rt.board, worker.id, sibling.task).unwrap(), None);
        let recovered = lifecycle::recover_cut_turn(&rt.board, worker.id, key.task).unwrap();
        if more {
            assert!(matches!(recovered, Some(CutTurnRecovery::StandingNotice { message_id, notice })
                if message_id == id && notice.contains(&cf_proto::board::message_label(id))));
            assert_eq!(rt.next_unread(key), queued);
        } else {
            assert_eq!(recovered, Some(CutTurnRecovery::Requeued(id)));
            assert_eq!(rt.next_unread(key), Some(id));
        }
        assert_eq!(lifecycle::recover_cut_turn(&rt.board, worker.id, key.task).unwrap(), None);
    }
}

fn disk_runtime(dir: &Path) -> Arc<BoardRuntime> {
    let path = dir.join("board.sqlite3");
    let cfg = BoardConfig {
        ledger_path: path.clone(),
        launches_root: dir.join("launches"),
        cf4: PathBuf::from("/usr/bin/true"),
        env: Env::from_pairs([("HOME", dir.as_os_str().to_os_string())]),
        harnesses: vec![Arc::new(MockHarness("mock"))],
        leftovers: Leftovers::End,
        #[cfg(feature = "fault-inject")]
        crash_at: None,
    };
    BoardRuntime::open_with(
        Ledger::open(&path).unwrap(),
        Arc::new(ManualClock::at(10_000)),
        cfg,
        &dir.join("host.sock"),
        Arc::new(PaneRegistry::new()),
        tokio::runtime::Handle::current(),
    )
    .unwrap()
}

#[tokio::test]
async fn a_stale_inbox_run_rolls_back_the_message_task_and_receipt() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let rt = disk_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let w = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let key = routed_task_on(&rt, &p, &w);
    let task = key.task.unwrap();
    let ledger = rt.board.ledger();
    ledger.task_set_state(task, cf_proto::TaskState::Waiting, 3).unwrap();
    message_in(&rt, &p, key, Party::Person, key.task, cf_proto::MessageKind::Answer);
    let id = rt.next_unread(key).unwrap();
    for token in ["rg-old", "rg-new"] {
        ledger.run_grant_issue(token, w.id, key.task, 1, 10_000).unwrap();
    }
    let mut live = dummy_live_pane("next", "rg-new", Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
    live.briefed = false;
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
    let read = |pass| rt.handle(Some(pass), Some("p"), None, Some("read"), BoardCall::Inbox);
    assert!(matches!(read("rg-old"), Err(BoardError::Refused(_))));
    // Invalidate the run at the last possible write of the outer transaction.
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER lose_grant AFTER INSERT ON operation_receipts BEGIN
        UPDATE run_grants SET revoked_at_ms = 10001 WHERE token = 'rg-new';
        END;",
    )
    .unwrap();
    assert!(matches!(read("rg-new"), Err(BoardError::Refused(_))));
    assert_eq!(rt.next_unread(key), Some(id));
    assert_eq!(ledger.task(task).unwrap().unwrap().state, cf_proto::TaskState::Waiting);
    assert_eq!(ledger.turn_under_way(w.id).unwrap(), None);
    assert_eq!(ledger.operation_receipt_get(&format!("m:{}:t:{task}", w.id), "read").unwrap(), None);
    {
        let slots = rt.slots();
        let live = slots[&key].live.as_ref().unwrap();
        assert!(!live.has_read && !live.briefed && !live.session_used);
        assert!(live.read_this_turn.is_none() && live.early_read.is_none());
    }
    conn.execute_batch("DROP TRIGGER lose_grant").unwrap();
    assert!(matches!(read("rg-new"), Ok(BoardReply::Inbox { again: false, brief: Some(_), .. })));
    assert_eq!(ledger.task(task).unwrap().unwrap().state, cf_proto::TaskState::Working);
    assert_eq!(ledger.turn_under_way(w.id).unwrap(), Some((10_000, Some(id), 0)));
}

/// A lost Working and a delayed one look alike until another report arrives.
/// Drive the same monotonic time through the scheduler and the write decision.
#[tokio::test]
async fn an_early_read_releases_delivery_once_after_silence_but_survives_expiry() {
    use cf_engine::telling::DOOR_GRACE_MS;
    for case in ["silent", "working", "write failed", "cut"] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
        let key = PaneKey::own(chief.id);
        let ledger = rt.board.ledger();
        ledger.run_grant_issue("rg-chief", chief.id, None, 1, 10_000).unwrap();
        let dir = tmp.path().join("delivery");
        if case != "write failed" {
            std::fs::create_dir(&dir).unwrap();
        }
        let path = dir.join("line");
        let mut live = dummy_live_pane("pane", "rg-chief", Telling::new(Way::File, 0, 0));
        live.door = DeliveryDoor::File { path: path.clone() };
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        let report = |state| rt.reported(key, "pane", Some((state, None)));
        let read = || rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Inbox).unwrap();
        report(ProgramState::Idle);
        unread_in(&rt, &p, key);
        let a = rt.next_unread(key).unwrap();
        assert!(matches!(read(), BoardReply::Inbox { again: false, .. }));
        let pending = || rt.slots()[&key].live.as_ref().unwrap().early_read;
        let at = pending().unwrap().deliver_at;
        let start = at.saturating_sub_ms(DOOR_GRACE_MS);
        let base = Instant::now();
        assert_eq!(rt.next_delivery_deadline(start, base), Some(base + Duration::from_millis(DOOR_GRACE_MS)));
        if case != "cut" {
            unread_in(&rt, &p, key);
        }
        assert!(matches!(read(), BoardReply::Inbox { again: true, .. }));
        rt.step_at(key, || at.saturating_sub_ms(1));
        assert!(!path.exists());
        assert_eq!(rt.next_delivery_deadline(at.saturating_sub_ms(1), base), Some(base + Duration::from_millis(1)));
        assert_eq!(rt.next_delivery_deadline(at, base), None, "no recurring wake");
        if case == "working" {
            report(ProgramState::Working);
        }
        rt.step_at(key, || at);
        match case {
            "cut" => {
                assert_eq!(pending().unwrap().deliver_at, at);
                rt.slots().remove(&key);
                assert_eq!(
                    lifecycle::recover_cut_turn(&rt.board, chief.id, None).unwrap(),
                    Some(lifecycle::CutTurnRecovery::Requeued(a))
                );
                assert_eq!(lifecycle::recover_cut_turn(&rt.board, chief.id, None).unwrap(), None);
                continue;
            }
            "working" => {
                assert!(!path.exists());
                assert_eq!(ledger.turn_under_way(chief.id).unwrap(), Some((10_000, Some(a), 0)));
                report(ProgramState::Done);
                rt.step_at(key, || at);
            }
            "write failed" => {
                assert_eq!(pending().unwrap().deliver_at, at);
                assert!(matches!(read(), BoardReply::Inbox { again: true, messages, .. }
                    if messages[0].id == cf_proto::board::message_label(a)));
                assert_eq!(ledger.turn_under_way(chief.id).unwrap(), Some((10_000, Some(a), 0)));
                std::fs::create_dir(&dir).unwrap();
                rt.step_at(key, || at);
            }
            _ => {}
        }
        assert_eq!(std::fs::read_to_string(path).unwrap(), text::pointer(false), "{case}");
        assert_eq!(pending(), None);
        let b = rt.next_unread(key).unwrap();
        assert_ne!(a, b);
        assert!(matches!(read(), BoardReply::Inbox { again: false, messages, .. }
            if messages[0].id == cf_proto::board::message_label(b)));
        assert_eq!(ledger.turn_under_way(chief.id).unwrap(), Some((10_000, Some(b), 0)));
    }
}

/// A was read before Working. B waits on the same terminal when its grace expires.
fn early_with_next(rt: &Arc<BoardRuntime>, pane: &str, door: DeliveryDoor) -> (PaneKey, i64, i64, UptimeMs) {
    let p = project_of(rt, rt.cfg.launches_root.parent().unwrap(), "p");
    let chief = member_on(rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let key = PaneKey::own(chief.id);
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, 10_000).unwrap();
    let mut live = dummy_live_pane(pane, "rg-chief", Telling::new(way_of(&door), 0, 0));
    live.door = door;
    live.telling.session("ready");
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
    rt.reported(key, pane, Some((ProgramState::Idle, None)));
    unread_in(rt, &p, key);
    let a = rt.next_unread(key).unwrap();
    rt.handle(Some("rg-chief"), Some("p"), None, Some("A"), BoardCall::Inbox).unwrap();
    unread_in(rt, &p, key);
    let b = rt.next_unread(key).unwrap();
    let at = rt.slots()[&key].live.as_ref().unwrap().early_read.unwrap().deliver_at;
    (key, a, b, at)
}

fn reopen_after_cut(rt: Arc<BoardRuntime>) -> Arc<BoardRuntime> {
    let dir = rt.cfg.ledger_path.parent().unwrap().to_owned();
    drop(rt);
    disk_runtime(&dir)
}

#[cfg(unix)]
fn check_early_owner(rt: Arc<BoardRuntime>, key: PaneKey, a: i64, b: i64) {
    let turn = rt.board.ledger().turn_under_way(key.member).unwrap();
    let reply = rt.handle(Some("rg-chief"), Some("p"), None, Some("repeat"), BoardCall::Inbox).unwrap();
    let unread = rt.next_unread(key);
    let pane = rt.slots()[&key].live.as_ref().unwrap().pane_id.clone();
    rt.panes.kill(&pane);
    let rt = reopen_after_cut(rt);
    let recovered = lifecycle::recover_cut_turn(&rt.board, key.member, None).unwrap();
    let BoardReply::Inbox { messages, again, more, .. } = reply else { panic!("no inbox") };
    assert_eq!(
        (turn, messages[0].id.clone(), again, more, unread),
        (Some((10_000, Some(a), 0)), cf_proto::board::message_label(a), true, 1, Some(b)),
        "recovery {recovered:?}"
    );
    assert!(
        matches!(recovered, Some(lifecycle::CutTurnRecovery::StandingNotice { message_id, .. }) if message_id == a)
    );
    assert_eq!(lifecycle::recover_cut_turn(&rt.board, key.member, None).unwrap(), None);
    assert_eq!(rt.next_unread(key), Some(b));
}

#[cfg(unix)]
fn typed_next(rt: &Arc<BoardRuntime>, dir: &Path) -> (String, PaneKey, i64, i64, UptimeMs) {
    let mut cfg = PaneConfig::new("/bin/cat", dir.to_string_lossy().into_owned());
    cfg.inherit = Some(Vec::new());
    let pane = rt.panes.spawn(cfg).unwrap();
    let (key, a, b, at) = early_with_next(rt, &pane, DeliveryDoor::TypedLine { enter_after_ms: 300 });
    rt.step_at(key, || at);
    let mut telling = rt.slots()[&key].live.as_ref().unwrap().telling.clone();
    assert_eq!(telling.next(at.as_u64() + 299, Some(b), false), Step::Nothing);
    assert_eq!(telling.next(at.as_u64() + 300, Some(b), false), Step::PressEnter);
    (pane, key, a, b, at)
}

#[cfg(unix)]
#[tokio::test]
async fn early_owner_survives_a_new_line_before_enter() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = disk_runtime(tmp.path());
    let (pane, key, a, b, _) = typed_next(&rt, tmp.path());
    rt.reported(key, &pane, Some((ProgramState::Working, None)));
    check_early_owner(rt, key, a, b);
}

#[cfg(unix)]
#[tokio::test]
async fn early_owner_retires_on_done_before_enter() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = disk_runtime(tmp.path());
    let (pane, key, _, b, _) = typed_next(&rt, tmp.path());
    rt.reported(key, &pane, Some((ProgramState::Done, None)));
    rt.panes.kill(&pane);
    let rt = reopen_after_cut(rt);
    assert_eq!(lifecycle::recover_cut_turn(&rt.board, key.member, None).unwrap(), None);
    assert_eq!(rt.next_unread(key), Some(b));
}

#[tokio::test]
async fn early_owner_retires_on_done_before_file_pickup() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = disk_runtime(tmp.path());
    let path = tmp.path().join("line");
    let (key, _, b, at) = early_with_next(&rt, "pane", DeliveryDoor::File { path: path.clone() });
    rt.step_at(key, || at);
    assert!(path.exists());
    rt.reported(key, "pane", Some((ProgramState::Done, None)));
    let rt = reopen_after_cut(rt);
    assert_eq!(lifecycle::recover_cut_turn(&rt.board, key.member, None).unwrap(), None);
    assert_eq!(rt.next_unread(key), Some(b));
}

#[cfg(unix)]
#[tokio::test]
async fn early_owner_survives_working_during_a_failed_file_write() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = disk_runtime(tmp.path());
    let path = tmp.path().join("line");
    let partial = tmp.path().join("line.partial");
    assert!(cf_process::Program::new("mkfifo").arg(&partial).output().unwrap().success());
    let (key, a, b, at) = early_with_next(&rt, "pane", DeliveryDoor::File { path: path.clone() });
    // The writer holds the board turn at selection. Its write cannot finish
    // until the pipe is read. Make the subsequent rename fail.
    let (tx, rx) = std::sync::mpsc::channel();
    let writer = rt.clone();
    let write = std::thread::spawn(move || {
        writer.step_at(key, || {
            tx.send(()).unwrap();
            at
        })
    });
    rx.recv().unwrap();
    rt.reported(key, "pane", Some((ProgramState::Working, None)));
    std::fs::create_dir(path).unwrap();
    assert_eq!(std::fs::read_to_string(partial).unwrap(), text::pointer(false));
    write.join().unwrap();
    check_early_owner(rt, key, a, b);
}

#[cfg(unix)]
#[tokio::test]
async fn early_owner_survives_working_during_a_failed_command() {
    failed_command(false).await;
    failed_command(true).await;
}

#[cfg(unix)]
async fn failed_command(newer: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let rt = disk_runtime(tmp.path());
    let pipe = tmp.path().join("release");
    assert!(cf_process::Program::new("mkfifo").arg(&pipe).output().unwrap().success());
    let door = DeliveryDoor::Command {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            "echo failed > \"$1\"; exit 1".into(),
            "test".into(),
            pipe.to_string_lossy().into_owned(),
        ],
        enter_after_ms: 300,
        taken_within_ms: 500,
    };
    let (key, a, b, at) = early_with_next(&rt, "pane", door);
    rt.step_at(key, || at);
    assert!(rt.slots()[&key].live.as_ref().unwrap().command_running);
    rt.reported(key, "pane", Some((ProgramState::Working, None)));
    if newer {
        rt.reported(key, "pane", Some((ProgramState::Idle, None)));
        rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Inbox).unwrap();
    }
    rt.wake.notified().await;
    assert_eq!(std::fs::read_to_string(pipe).unwrap(), "failed\n");
    rt.wake.notified().await;
    assert!(!rt.slots()[&key].live.as_ref().unwrap().command_running);
    if newer {
        assert_eq!(rt.slots()[&key].live.as_ref().unwrap().early_read.unwrap().message_id, b);
        assert_eq!(rt.board.ledger().turn_under_way(key.member).unwrap(), Some((10_000, Some(b), 0)));
    } else {
        check_early_owner(rt, key, a, b);
    }
}

#[tokio::test]
async fn sibling_conflict_does_not_spend_the_other_tasks_delivery_attempts() {
    sibling_delivery(false).await;
}

#[tokio::test]
async fn sibling_conflict_rearms_an_attempt_already_in_flight() {
    sibling_delivery(true).await;
}

async fn sibling_delivery(in_flight: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let rt = disk_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let w = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let (a, b) = (routed_task_on(&rt, &p, &w), routed_task_on(&rt, &p, &w));
    for (key, grant) in [(a, "rg-a"), (b, "rg-b")] {
        rt.board.ledger().run_grant_issue(grant, w.id, key.task, 1, 10_000).unwrap();
        let mut live = dummy_live_pane(grant, grant, Telling::new(Way::File, 0, 0));
        live.door = DeliveryDoor::File { path: tmp.path().join(grant) };
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        rt.reported(key, grant, Some((ProgramState::Idle, None)));
        message_in(&rt, &p, key, Party::Person, key.task, cf_proto::MessageKind::Answer);
    }
    let id = rt.next_unread(b).unwrap();
    let path = tmp.path().join("rg-b");
    let take = || {
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text::pointer(false));
        std::fs::remove_file(&path).unwrap();
        rt.reported(b, "rg-b", Some((ProgramState::Working, None)));
    };
    let read = |pass| rt.handle(Some(pass), Some("p"), None, None, BoardCall::Inbox);
    if in_flight {
        // The first attempt went unread. The second is already in flight
        // when A gets the only marker and B calls Inbox.
        rt.more_may_have_arrived(b);
        rt.step(b);
        take();
        rt.reported(b, "rg-b", Some((ProgramState::Idle, None)));
        rt.step(b);
        take();
    }
    rt.reported(a, "rg-a", Some((ProgramState::Working, None)));
    read("rg-a").unwrap();
    let mut sent = 0;
    for _ in 0..2 {
        rt.deliver();
        if path.exists() {
            sent += 1;
            take();
        } else if !rt.slots()[&b].live.as_ref().unwrap().telling.in_turn() {
            continue;
        }
        assert!(read("rg-b").is_err());
        rt.reported(b, "rg-b", Some((ProgramState::Idle, None)));
    }
    rt.tell_of_what_did_not_arrive(b);
    let told = rt.slots()[&b].told_unread;
    assert_eq!(rt.next_unread(b), Some(id));
    rt.wake.notified().await; // drain the old notification before A releases the marker
    rt.deliver();
    tokio::select! {
        biased;
        _ = rt.wake.notified() => panic!("a blocked pass woke itself again"),
        _ = std::future::ready(()) => {}
    }
    rt.reported(a, "rg-a", Some((ProgramState::Idle, None)));
    rt.wake.notified().await;
    rt.deliver();
    assert_eq!((sent, told, path.exists()), (0, false, true), "in flight: {in_flight}");
    take();
    assert!(matches!(read("rg-b"), Ok(BoardReply::Inbox { again: false, messages, .. })
            if messages[0].id == cf_proto::board::message_label(id)));
    assert_eq!(rt.next_unread(b), None);
    let rt = reopen_after_cut(rt);
    assert_eq!(
        lifecycle::recover_cut_turn(&rt.board, w.id, b.task).unwrap(),
        Some(lifecycle::CutTurnRecovery::Requeued(id))
    );
    assert_eq!(lifecycle::recover_cut_turn(&rt.board, w.id, b.task).unwrap(), None);
}

#[cfg(unix)]
#[tokio::test]
async fn early_owner_yields_to_a_new_line_only_after_enter() {
    for person in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        let (pane, key, _, b, at) = typed_next(&rt, tmp.path());
        let read = || rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Inbox).unwrap();
        assert!(matches!(read(), BoardReply::Inbox { again: true, more: 1, .. }));
        if person {
            rt.write_person_input(&pane, b"\r").unwrap();
        } else {
            rt.step_at(key, || at.saturating_add_ms(300));
        }
        rt.reported(key, &pane, Some((ProgramState::Working, None)));
        assert!(matches!(read(), BoardReply::Inbox { again: false, messages, .. }
            if messages[0].id == cf_proto::board::message_label(b)));
        rt.panes.kill(&pane);
    }
}

#[tokio::test]
async fn early_owner_cleanup_leaves_a_replaced_marker_intact() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let (key, _, b, at) = early_with_next(&rt, "pane", DeliveryDoor::File { path: tmp.path().join("line") });
    rt.step_at(key, || at);
    let ledger = rt.board.ledger();
    ledger.mark_read(&[b], 20_000).unwrap();
    ledger.turn_cut(key.member, 20_000, Some(b), text::CutBy::Host.code()).unwrap();
    rt.reported(key, "pane", Some((ProgramState::Done, None)));
    assert_eq!(ledger.turn_under_way(key.member).unwrap(), Some((20_000, Some(b), 0)));
}

#[cfg(unix)]
#[tokio::test]
async fn delivery_overlap_person_enter_after_worker_read() {
    worker_read_before_enter(true);
}

#[cfg(unix)]
#[tokio::test]
async fn delivery_overlap_board_enter_after_worker_read() {
    worker_read_before_enter(false);
}

#[cfg(unix)]
fn worker_read_before_enter(person: bool) {
    use cf_proto::board::message_label;
    let tmp = tempfile::tempdir().unwrap();
    let rt = disk_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let key = routed_task_on(&rt, &p, &worker);
    rt.board.ledger().run_grant_issue("rg-w", worker.id, key.task, 1, 10_000).unwrap();
    let mut cfg = PaneConfig::new("/bin/cat", tmp.path().to_string_lossy().into_owned());
    cfg.inherit = Some(Vec::new());
    let pane = rt.panes.spawn(cfg).unwrap();
    let live = dummy_live_pane(&pane, "rg-w", Telling::new(Way::Typed { enter_after_ms: 300 }, 0, 0));
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
    rt.reported(key, &pane, Some((ProgramState::Idle, None)));
    let send = || {
        unread_in(&rt, &p, key);
        rt.next_unread(key).unwrap()
    };
    let call = |op, call| rt.handle(Some("rg-w"), Some("p"), None, Some(op), call);
    let early = || rt.slots()[&key].live.as_ref().unwrap().early_read.unwrap();
    let owed = || rt.slots()[&key].live.as_ref().unwrap().telling.line_waits_for_enter();
    let a = send();
    assert!(matches!(call("A", BoardCall::Inbox).unwrap(), BoardReply::Inbox { again: false, messages, .. }
        if messages[0].id == message_label(a)));
    let at = early().deliver_at;
    let b = send();
    rt.step_at(key, || at);
    assert!(owed());
    let finish = BoardCall::TaskFinish { task_id: None, result: "done".into() };
    assert!(matches!(call("finish", finish), Err(BoardError::UnreadBeforeFinish(reason))
        if reason.contains(&message_label(b))));
    assert!(matches!(call("B", BoardCall::Inbox).unwrap(), BoardReply::Inbox { again: false, messages, .. }
        if messages[0].id == message_label(b)));
    assert_eq!((early().message_id, early().deliver_at), (b, at));
    assert!(owed());
    let c = send();
    if person {
        rt.write_person_input(&pane, b"\r").unwrap();
    } else {
        rt.step_at(key, || at.saturating_add_ms(300));
    }
    assert!(!owed());
    rt.reported(key, &pane, Some((ProgramState::Working, None)));
    let turn = rt.board.ledger().turn_under_way(worker.id).unwrap();
    let BoardReply::Inbox { messages, again, more, .. } = call("repeat", BoardCall::Inbox).unwrap() else {
        panic!("no inbox");
    };
    let unread = rt.next_unread(key);
    rt.panes.kill(&pane);
    let rt = reopen_after_cut(rt);
    let recovered = lifecycle::recover_cut_turn(&rt.board, worker.id, key.task).unwrap();
    assert_eq!(
        (turn, messages[0].id.clone(), again, more, unread),
        (Some((10_000, Some(b), 0)), message_label(b), true, 1, Some(c)),
        "recovery {recovered:?}"
    );
    assert!(
        matches!(recovered, Some(lifecycle::CutTurnRecovery::StandingNotice { message_id, .. }) if message_id == b)
    );
    assert_eq!(rt.next_unread(key), Some(c));
    assert_eq!(lifecycle::recover_cut_turn(&rt.board, worker.id, key.task).unwrap(), None);
}

#[cfg(unix)]
fn drain_fifo(path: PathBuf) -> String {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(std::fs::read_to_string(path));
    });
    rx.recv_timeout(Duration::from_secs(5)).expect("FIFO writer did not finish").unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn delivery_overlap_done_before_successful_command() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = disk_runtime(tmp.path());
    let pipe = tmp.path().join("release");
    let queued = tmp.path().join("queued");
    assert!(cf_process::Program::new("mkfifo").arg(&pipe).output().unwrap().success());
    // Gate only the first invocation so an unexpected retry can finish too.
    let door = DeliveryDoor::Command {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            r#"if [ ! -f "$2" ]; then echo ready > "$1"; fi; echo "$3" >> "$2""#.into(),
            "test".into(),
            pipe.to_string_lossy().into_owned(),
            queued.to_string_lossy().into_owned(),
            "{line}".into(),
        ],
        enter_after_ms: 300,
        taken_within_ms: 30_000,
    };
    let (key, _, b, at) = early_with_next(&rt, "pane", door);
    rt.step_at(key, || at);
    assert!(rt.slots()[&key].live.as_ref().unwrap().command_running);
    rt.reported(key, "pane", Some((ProgramState::Done, None)));
    assert_eq!(rt.board.ledger().turn_under_way(key.member).unwrap(), None);
    assert!(!queued.exists());
    assert_eq!(drain_fifo(pipe), "ready\n");
    let finished = || async {
        tokio::time::timeout(Duration::from_secs(6), async {
            while rt.slots()[&key].live.as_ref().unwrap().command_running {
                rt.wake.notified().await;
            }
        })
        .await
        .expect("command callback");
    };
    finished().await;
    let once = format!("{}\n", text::pointer(false));
    assert_eq!(std::fs::read_to_string(&queued).unwrap(), once);
    let settled = rt.uptime_ms().saturating_add_ms(1_501);
    rt.step_at(key, || settled);
    finished().await;
    assert_eq!(rt.next_unread(key), Some(b));
    assert_eq!(std::fs::read_to_string(queued).unwrap(), once);
}

#[cfg(unix)]
#[tokio::test]
async fn delivery_overlap_replay_during_successful_file_write() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = disk_runtime(tmp.path());
    let path = tmp.path().join("line");
    let partial = tmp.path().join("line.partial");
    assert!(cf_process::Program::new("mkfifo").arg(&partial).output().unwrap().success());
    let (key, a, b, at) = early_with_next(&rt, "pane", DeliveryDoor::File { path: path.clone() });
    let (tx, rx) = std::sync::mpsc::channel();
    let writer = rt.clone();
    let write = std::thread::spawn(move || {
        writer.step_at(key, || {
            tx.send(()).unwrap();
            at
        });
        tx.send(()).unwrap();
    });
    // Selection holds the board turn. Replay can only run after reservation.
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let replay = rt.handle(Some("rg-chief"), Some("p"), None, Some("repeat"), BoardCall::Inbox).unwrap();
    assert!(matches!(replay, BoardReply::Inbox { again: true, messages, more: 1, .. }
        if messages[0].id == cf_proto::board::message_label(a)));
    assert_eq!(drain_fifo(partial), text::pointer(false));
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    write.join().unwrap();
    std::fs::remove_file(&path).unwrap();
    rt.step_at(key, || at.saturating_add_ms(1));
    assert_eq!(rt.next_unread(key), Some(b));
    assert!(!path.exists(), "B was delivered twice within pickup grace");
}

#[cfg(unix)]
fn file_due_now(rt: &Arc<BoardRuntime>, path: &Path) -> (PaneKey, i64, i64, UptimeMs) {
    let (key, a, b, due) = early_with_next(rt, "pane", DeliveryDoor::File { path: path.to_owned() });
    // Idle may have shared the runtime with the process recorder. Expire only
    // A's grace so B's reservation and the following reports use host uptime.
    let mut slots = rt.slots();
    let live = slots.get_mut(&key).unwrap().live.as_mut().unwrap();
    let early = live.early_read.as_mut().unwrap();
    early.deliver_at = due.saturating_sub_ms(cf_engine::telling::DOOR_GRACE_MS);
    let at = rt.uptime_ms();
    assert!(at >= early.deliver_at);
    (key, a, b, at)
}

#[cfg(unix)]
#[tokio::test]
async fn delivery_overlap_working_then_done_during_successful_file_write() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = disk_runtime(tmp.path());
    let path = tmp.path().join("line");
    let partial = tmp.path().join("line.partial");
    assert!(cf_process::Program::new("mkfifo").arg(&partial).output().unwrap().success());
    let (key, a, b, at) = file_due_now(&rt, &path);
    let (tx, rx) = std::sync::mpsc::channel();
    let writer = rt.clone();
    let write = std::thread::spawn(move || {
        writer.step_at(key, || {
            tx.send(()).unwrap();
            at
        });
        tx.send(()).unwrap();
    });
    // Working takes the board turn after reservation. The FIFO still prevents rename.
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    rt.reported(key, "pane", Some((ProgramState::Working, None)));
    assert_eq!(rt.board.ledger().turn_under_way(key.member).unwrap(), Some((10_000, Some(a), 0)));
    rt.reported(key, "pane", Some((ProgramState::Done, None)));
    assert_eq!(rt.board.ledger().turn_under_way(key.member).unwrap(), None);
    assert_eq!(rt.next_unread(key), Some(b));
    assert!(!path.exists());
    assert_eq!(drain_fifo(partial), text::pointer(false));
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    write.join().unwrap();
    std::fs::remove_file(&path).unwrap();

    // Pi settles after 500 ms. No status or read for B follows pickup.
    let settled = rt.uptime_ms().saturating_add_ms(501);
    assert!(settled < at.saturating_add_ms(9_999));
    let pickup = |now| {
        rt.step_at(key, || now);
        assert_eq!(rt.next_unread(key), Some(b));
        if !path.exists() {
            return false;
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text::pointer(false));
        std::fs::remove_file(&path).unwrap();
        true
    };
    let deliveries = [settled, at.saturating_add_ms(9_999), at.saturating_add_ms(10_000), at.saturating_add_ms(20_000)];
    assert_eq!(deliveries.map(pickup), [false, false, true, false], "B reserved at {at:?}, checked at {deliveries:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn delivery_overlap_failed_rename_or_new_receipt_during_file_write() {
    for read in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = disk_runtime(tmp.path());
        let path = tmp.path().join("line");
        let partial = tmp.path().join("line.partial");
        assert!(cf_process::Program::new("mkfifo").arg(&partial).output().unwrap().success());
        let (key, _, b, at) = file_due_now(&rt, &path);
        let (tx, rx) = std::sync::mpsc::channel();
        let writer = rt.clone();
        let write = std::thread::spawn(move || {
            writer.step_at(key, || {
                tx.send(()).unwrap();
                at
            });
        });
        rx.recv().unwrap();
        rt.reported(key, "pane", Some((ProgramState::Working, None)));
        rt.reported(key, "pane", Some((ProgramState::Done, None)));
        if read {
            let reply = rt.handle(Some("rg-chief"), Some("p"), None, Some("B"), BoardCall::Inbox).unwrap();
            assert!(matches!(reply, BoardReply::Inbox { again: false, messages, .. }
                if messages[0].id == cf_proto::board::message_label(b)));
        } else {
            std::fs::create_dir(&path).unwrap(); // force the rename to fail
        }
        assert_eq!(drain_fifo(partial.clone()), text::pointer(false));
        write.join().unwrap();
        let settled = rt.uptime_ms().saturating_add_ms(501);
        if read {
            std::fs::remove_file(&path).unwrap();
            let slots = rt.slots();
            let live = slots[&key].live.as_ref().unwrap();
            assert_eq!(live.early_read.unwrap().message_id, b);
            assert!(live.telling.at_rest(settled.as_u64()), "a late completion restored pickup grace");
        } else {
            std::fs::remove_dir(&path).unwrap();
            std::fs::remove_file(partial).unwrap();
            assert_eq!(rt.next_unread(key), Some(b));
            // Both the initial attempt and its retry are still available.
            for delay in [0, 10_000] {
                rt.step_at(key, || settled.saturating_add_ms(delay));
                assert_eq!(std::fs::read_to_string(&path).unwrap(), text::pointer(false));
                std::fs::remove_file(&path).unwrap();
            }
            rt.step_at(key, || settled.saturating_add_ms(20_000));
            assert!(!path.exists());
        }
    }
}

#[tokio::test]
async fn delivery_overlap_replay_preserves_file_retry_and_notice() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let path = tmp.path().join("line");
    let (key, _, b, at) = early_with_next(&rt, "pane", DeliveryDoor::File { path: path.clone() });
    // The file is reserved under the board turn before the write begins.
    {
        let mut slots = rt.slots();
        let slot = slots.get_mut(&key).unwrap();
        slot.live.as_mut().unwrap().telling.handed_in(at.as_u64(), b);
        slot.told_unread = true;
    }
    let read = |op| rt.handle(Some("rg-chief"), Some("p"), None, Some(op), BoardCall::Inbox).unwrap();
    assert!(matches!(read("A"), BoardReply::Inbox { again: false, more: 0, .. }));
    assert!(matches!(read("repeat"), BoardReply::Inbox { again: true, more: 1, .. }));
    assert!(rt.slots()[&key].told_unread);
    rt.step_at(key, || at.saturating_add_ms(9_999));
    assert!(!path.exists());
    rt.step_at(key, || at.saturating_add_ms(10_000));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text::pointer(false));
    std::fs::remove_file(&path).unwrap();
    rt.step_at(key, || at.saturating_add_ms(20_000));
    assert!(!path.exists());
}

#[tokio::test]
async fn delivery_overlap_sibling_refusal_invalidates_a_pending_command() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let w = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let (a, b) = (routed_task_on(&rt, &p, &w), routed_task_on(&rt, &p, &w));
    unread_in(&rt, &p, a);
    unread_in(&rt, &p, b);
    let id = rt.next_unread(b).unwrap();
    let ledger = rt.board.ledger();
    ledger.run_grant_issue("rg-b", w.id, b.task, 1, 10_000).unwrap();
    let mut telling = Telling::new(Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 }, 0, 0);
    telling.session("one");
    telling.status(0, Some(ProgramState::Idle));
    telling.command_started(id);
    let mut live = dummy_live_pane("pane", "rg-b", telling);
    live.command_running = true;
    rt.slots().insert(b, TerminalSlot { live: Some(live), ..Default::default() });
    ledger.turn_cut(w.id, 10_000, rt.next_unread(a), text::CutBy::Host.code()).unwrap();
    assert!(matches!(rt.handle(Some("rg-b"), Some("p"), None, None, BoardCall::Inbox),
        Err(BoardError::Refused(reason)) if reason.contains("another task")));
    ledger.turn_ended(w.id).unwrap();
    assert_eq!(rt.next_unread(b), Some(id));
    let mut telling = rt.slots()[&b].live.as_ref().unwrap().telling.clone();
    assert!(!telling.command_ended(1_000, Some(true)));
    assert_eq!(telling.next(1_001, Some(id), false), Step::Run { session: "one".into(), upto: id });
}
