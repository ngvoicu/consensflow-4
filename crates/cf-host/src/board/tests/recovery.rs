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

/// BC-11 (`.specs/board-connection`): a terminal whose board link is lost is ended and started
/// again once, on the same task and conversation, and only where that crosses nothing. Every
/// terminal here is a child of the test's own, ended for real ([`teardown`]).
#[cfg(unix)]
mod lost_link {
    use super::super::teardown::{assert_kept, inject_unconfirmed, ControlledPane, Ends, Launched, Snapshot, PATIENCE};
    use super::*;
    use crate::board::member_link::LinkState;
    use cf_proto::{BoardLinkAction as Action, BoardLinkState as Shown};
    use std::sync::atomic::Ordering::SeqCst;

    const WHEN_SAFE: Option<(Shown, Action)> = Some((Shown::Lost, Action::BoardRestartsWhenSafe));
    const INSPECT: Option<(Shown, Action)> = Some((Shown::Lost, Action::PersonInspect));
    const FAILED: Option<(Shown, Action)> = Some((Shown::RestartFailed, Action::PersonInspect));
    const UNCONFIRMED: Option<(Shown, Action)> = Some((Shown::EndUnconfirmed, Action::PersonStopThenStart));

    fn incident(e: &Ends) -> Option<LinkIncident> {
        e.slot(e.key, |slot| slot.link_incident)
    }

    /// The notices of a lost link its owner was sent.
    fn notices(e: &Ends) -> usize {
        e.rt.board.ledger().unread_for_member(e.owner).unwrap().len()
    }

    /// The launch of `key`'s that takes its conversation up.
    fn same_again(e: &Ends, key: PaneKey) -> Launched {
        Launched { task: key.task.map(|task| task.to_string()), takes_up: Some(e.conversation(key)) }
    }

    /// Nothing it says of a terminal whose one start is spent has the board start it, or has a
    /// message do so.
    fn promises_no_start(e: &Ends) {
        for viewer in [Viewer::Person, Viewer::Member] {
            let held = e.rt.member_view(&e.member(), viewer).unwrap().held.unwrap();
            for promise in ["restarts it", "not started yet", "starts its terminal"] {
                assert!(!held.contains(promise), "{viewer:?}: {held}");
            }
        }
    }

    /// With one to read, and its loss having stood its time.
    fn due(role: MemberRole) -> (Ends, ControlledPane, UptimeMs) {
        let e = Ends::new(role);
        e.queue(e.key, "Read me.");
        let (pane, at) = e.lost(e.key);
        assert_eq!(e.shown(e.key), WHEN_SAFE);
        (e, pane, at)
    }

    /// The whole way round by the delivery passes themselves: ended off the pass, started by a
    /// later one, once. What its member is to read stays as it was and in its order, the same
    /// task is its own, a sibling's turn is left alone, and nothing is counted or moved.
    #[tokio::test]
    async fn relaunch_once_same_task_order_kept() {
        let e = Ends::new(MemberRole::Worker);
        let (rt, key, sibling) = (&e.rt, e.key, e.task());
        let ledger = rt.board.ledger();
        let spare = member_on(rt, &e.project, "spare", MemberRole::Worker, "stand", None, Some(e.seat));
        let other = e.pane(sibling);
        e.connect(&other);
        e.live(sibling, |live| {
            live.telling.status(0, Some(ProgramState::Working));
        });
        let read = e.queue(sibling, "The sibling's.");
        ledger.turn_began(e.seat, NOW).unwrap();
        ledger.turn_read(e.seat, read).unwrap();
        e.queue(key, "First.");
        e.queue(key, "Second.");
        let ahead = rt.board.say_about(&Caller::Person, &e.project, "seat", "Ahead.", key.task).unwrap().id;
        let (pane, _) = e.lost(key);
        e.live(key, |live| live.link.as_mut().unwrap().lost_at = Some(UptimeMs::from_raw(1)));
        assert_eq!((e.shown(key), rt.next_unread(key)), (WHEN_SAFE, Some(ahead)));
        let before = Snapshot::of(rt, key);
        assert_eq!(before.unread.len(), 4);

        rt.deliver();
        assert!(e.slot(key, |slot| slot.live.is_none()), "taken by the pass itself");
        assert!(ledger.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_some());
        e.until(|e| e.slot(key, |slot| slot.link_start_owed)).await;
        pane.assert_ended();
        assert_eq!(e.shown(key), INSPECT, "nothing is promised between the two");
        assert_kept(&before, &Snapshot::of(rt, key));
        assert!(e.launches().is_empty());

        e.passes();
        let again = e.started(key);
        again.assert_runs();
        e.passes();
        let after = Snapshot::of(rt, key);
        assert_kept(&before, &after);
        assert_eq!(e.launches(), [same_again(&e, key)]);
        assert_eq!((after.starts, after.live.len()), (before.starts + 1, before.live.len()));
        assert_eq!((after.pane(key), after.pane(sibling)), (Some(again.id.as_str()), Some(other.id.as_str())));
        assert_eq!((after.stop_guard, notices(&e), rt.next_unread(key)), (None, 1, Some(ahead)));
        assert!(incident(&e).is_some_and(|now| now.noticed && now.relaunched && now.restart_failed.is_none()));
        let fresh = e.live(key, |live| (live.link.as_ref().unwrap().state, live.first));
        assert!(matches!(fresh, (LinkState::Pending, FirstAttempt::Unused)), "{fresh:?}");
        assert!(ledger.open_tasks_of(spare.id).unwrap().is_empty());
        other.assert_runs();

        // Lost again before anything was read: the same incident, whose one start is spent.
        e.live(key, |live| {
            live.telling.status(0, Some(ProgramState::Idle));
        });
        let at = e.lose(&again);
        assert!(rt.lost_links_due(at).is_empty() && !e.recover(&again, at));
        assert_eq!((e.shown(key), notices(&e)), (INSPECT, 1));
        again.assert_runs();
        // A later incident has its own.
        e.slot(key, |slot| slot.link_incident = None);
        let at = e.lose(&again);
        assert!(e.recover(&again, at));
        again.assert_ended();
        e.passes();
        assert_eq!(e.launches(), [same_again(&e, key), same_again(&e, key)]);
        e.started(key).assert_runs();
    }

    /// One case for each guard: with that alone in the way nothing is ended and no restart is
    /// promised; out of the way, it is eligible again, and at the end it is ended and started.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn each_guard_blocks_relaunch() {
        let e = Ends::new(MemberRole::Worker);
        let (rt, key, sibling) = (&e.rt, e.key, e.task());
        let ledger = rt.board.ledger();
        let task = key.task.unwrap();
        let queued = e.queue(key, "Read me.");
        let (pane, at) = e.lost(key);
        let check = |name: &str| {
            let before = (Snapshot::of(rt, key), incident(&e), notices(&e));
            assert!(rt.take_lost_link(key, &pane.id, pane.run_gen, at).is_none(), "{name}");
            assert_ne!(e.shown(key).map(|(_, action)| action), Some(Action::BoardRestartsWhenSafe), "{name}");
            assert_eq!((Snapshot::of(rt, key), incident(&e), notices(&e)), before, "{name}");
            pane.assert_runs();
        };
        let eligible = |name: &str| assert_eq!(e.shown(key), WHEN_SAFE, "{name}");
        eligible("as it is");

        // Evidence: its own run, lost, and for as long as a loss must stand.
        let before = at.as_u64() - 1;
        assert!(rt.lost_links_due(UptimeMs::from_raw(before)).is_empty());
        assert_eq!(rt.lost_links_due(at), [(key, pane.id.clone(), pane.run_gen)]);
        for (of, id, run_gen, at) in [
            (key, pane.id.as_str(), pane.run_gen, before),
            (key, "another", pane.run_gen, at.as_u64()),
            (key, pane.id.as_str(), pane.run_gen + 1, at.as_u64()),
            (sibling, pane.id.as_str(), pane.run_gen, at.as_u64()),
        ] {
            assert!(rt.take_lost_link(of, id, run_gen, UptimeMs::from_raw(at)).is_none(), "{id} {run_gen} {at}");
        }
        let lost = e.live(key, |live| live.link.as_ref().unwrap().state);
        for state in [LinkState::Pending, LinkState::Unverified, LinkState::Ready] {
            e.live(key, |live| live.link.as_mut().unwrap().state = state);
            check(&format!("{state:?}"));
            e.live(key, |live| live.link.as_mut().unwrap().state = lost);
        }
        eligible("lost");

        // In flight, or the person's: by what is known of its telling.
        type Change = fn(&mut Telling);
        let tellings: [(&str, Change); 14] = [
            ("in a turn", |t| _ = t.status(1, Some(ProgramState::Working))),
            ("a question of its harness's", |t| _ = t.status(1, Some(ProgramState::Blocked))),
            ("an error", |t| _ = t.status(1, Some(ProgramState::Error))),
            ("an error that stood", |t| {
                t.status(1, Some(ProgramState::Error));
                t.error_stood(true);
            }),
            ("no status", |t| *t = Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0)),
            ("Entered", |t| {
                t.line_typed(1, 1);
                t.enter_pressed(2);
            }),
            ("HandedIn", |t| t.handed_in(1, 1)),
            ("a file being written", |t| t.file_write_started(1, 1)),
            ("the person's Enter on the board's line", |t| {
                t.line_typed(1, 1);
                t.keys(2, b"\r");
            }),
            ("a draft of the person's", |t| t.keys(1, b"half a")),
            ("a draft beside the board's line", |t| {
                t.line_typed(1, 1);
                t.keys(2, b"half a");
            }),
            ("a screen the person opened", |t| t.keys(1, b"/status\r")),
            ("a prompt held", |t| t.hold_prompt()),
            ("the person at it", |t| {
                t.keys(u64::MAX, b"a");
                t.keys(u64::MAX, b"\x7f");
            }),
        ];
        for (name, change) in tellings {
            let kept = e.live(key, |live| live.telling.clone());
            e.live(key, |live| change(&mut live.telling));
            check(name);
            e.live(key, |live| live.telling = kept);
            eligible(name);
        }
        // The board's own line that nobody entered is nobody's.
        let kept = e.live(key, |live| live.telling.clone());
        e.live(key, |live| live.telling.line_typed(1, queued));
        eligible("the board's own line");
        e.live(key, |live| live.telling = kept);

        // The rest of what is known of the run, and of its slot.
        type On = fn(&mut LivePane);
        let runs: [(&str, On, On); 11] = [
            ("a command running", |l| l.command_running = true, |l| l.command_running = false),
            ("a refusal looked for", |l| l.refusal_check = true, |l| l.refusal_check = false),
            ("an error looked at", |l| l.error_check = true, |l| l.error_check = false),
            ("a quota rest", |l| l.quota_error_until_ms = Some(NOW_EPOCH), |l| l.quota_error_until_ms = None),
            ("quota, once unread", |l| l.quota_recover_on_unread = true, |l| l.quota_recover_on_unread = false),
            ("an unread submission", |l| l.submitted_after = Some(1), |l| l.submitted_after = None),
            (
                "an early read",
                |l| {
                    let (began, deliver_at) = (NOW_EPOCH, UptimeMs::from_raw(1));
                    l.early_read = Some(EarlyRead { message_id: 1, began, deliver_at, next_line: false });
                },
                |l| l.early_read = None,
            ),
            (
                "a read in this turn",
                |l| l.read_this_turn = Some(Brought { messages: vec![1], brief: None, standing: None }),
                |l| l.read_this_turn = None,
            ),
            (
                "a first line that waits",
                |l| l.first = FirstAttempt::LineAwaitingEnter { line: 1 },
                |l| l.first = FirstAttempt::NotNeeded,
            ),
            ("a first line cancelled", |l| l.first = FirstAttempt::Cancelled, |l| l.first = FirstAttempt::Done),
            (
                "a first line submitted",
                |l| l.first = FirstAttempt::Submitted { at: UptimeMs::from_raw(1) },
                |l| l.first = FirstAttempt::Unused,
            ),
        ];
        for (name, block, lift) in runs {
            e.live(key, block);
            check(name);
            e.live(key, lift);
            eligible(name);
        }
        type Of = fn(&mut TerminalSlot);
        let slots: [(&str, Of, Of); 9] = [
            ("being moved", |s| s.moving = true, |s| s.moving = false),
            (
                "to its backup at rest",
                |s| s.move_to_backup_at_rest = Some("why".to_owned()),
                |s| s.move_to_backup_at_rest = None,
            ),
            ("to be started as new", |s| s.start_as_new = true, |s| s.start_as_new = false),
            ("to be changed at rest", |s| s.change_at_rest = true, |s| s.change_at_rest = false),
            ("given up on", |s| s.failed_starts = START_TRIES, |s| s.failed_starts = 0),
            ("another end awaited", |s| BoardRuntime::stop_guard_begin(s, "another", 1), |s| s.stop_guard = None),
            (
                "started again before",
                |s| s.link_incident.as_mut().unwrap().relaunched = true,
                |s| s.link_incident.as_mut().unwrap().relaunched = false,
            ),
            (
                "a start that failed",
                |s| s.link_incident.as_mut().unwrap().restart_failed = Some("why"),
                |s| s.link_incident.as_mut().unwrap().restart_failed = None,
            ),
            ("the host closing", |_| (), |_| ()),
        ];
        for (name, block, lift) in slots {
            e.slot(key, block);
            rt.closing.store(name == "the host closing", SeqCst);
            check(name);
            rt.closing.store(false, SeqCst);
            e.slot(key, lift);
            eligible(name);
        }

        // The board's own record.
        type Do<'a> = Box<dyn Fn() + 'a>;
        let record: [(&str, Do<'_>, Do<'_>); 8] = [
            ("paused", Box::new(|| rt.set_paused(e.project.id, true)), Box::new(|| rt.set_paused(e.project.id, false))),
            (
                "stopped",
                Box::new(|| ledger.member_set_stopped(e.seat, true).unwrap()),
                Box::new(|| ledger.member_set_stopped(e.seat, false).unwrap()),
            ),
            (
                "a handoff staged",
                Box::new(|| ledger.pending_handoff_set(task, e.seat, e.owner, "quota", NOW).unwrap()),
                Box::new(|| ledger.pending_handoff_clear(task).unwrap()),
            ),
            (
                "a Switch asked for",
                Box::new(|| {
                    let to = cf_ledger::Switch {
                        harness: "stand".to_owned(),
                        model: None,
                        effort: None,
                        model_name: None,
                        asked_at_ms: NOW,
                        swap: false,
                        why: None,
                        skip_history: false,
                    };
                    ledger.switch_set(e.seat, &to).unwrap();
                }),
                Box::new(|| ledger.switch_clear(e.seat).unwrap()),
            ),
            (
                "resting",
                Box::new(|| ledger.member_cooldown_set(e.seat, NOW + 60_000, "quota").unwrap()),
                Box::new(|| ledger.member_cooldown_clear(e.seat).unwrap()),
            ),
            (
                "a turn of its own noted",
                Box::new(|| {
                    ledger.turn_began(e.seat, NOW).unwrap();
                    ledger.turn_read(e.seat, queued).unwrap();
                }),
                Box::new(|| ledger.turn_ended(e.seat).unwrap()),
            ),
            (
                "its task given to another",
                Box::new(|| ledger.task_set_assignee(task, Some(e.owner), 4).unwrap()),
                Box::new(|| ledger.task_set_assignee(task, Some(e.seat), 4).unwrap()),
            ),
            (
                "its task over",
                Box::new(|| ledger.task_set_state(task, cf_proto::TaskState::Finished, 4).unwrap()),
                Box::new(|| ledger.task_set_state(task, cf_proto::TaskState::Working, 4).unwrap()),
            ),
        ];
        for (name, block, lift) in &record {
            block();
            check(name);
            lift();
            eligible(name);
        }
        assert!(rt.may_recover(&e.member(), key));
        assert!(!rt.may_recover(&cf_ledger::Member { left: true, ..e.member() }, key), "off the team");

        // Somebody else at the board, or typing there, this moment: tried again, and not waited for.
        {
            let _turn = rt.turn.lock().unwrap();
            check_taken_not(&e, &pane, at);
        }
        assert!(rt.turn_contended.swap(false, SeqCst), "looked at again in a moment");
        let gate = rt.input_owner.gate(&pane.id);
        {
            let _held = gate.lock().unwrap();
            check_taken_not(&e, &pane, at);
        }
        assert!(rt.turn_contended.swap(false, SeqCst));

        // A turn noted of a sibling terminal's is no reason, and is left as it is.
        let other = e.pane(sibling);
        e.live(sibling, |live| {
            live.telling.status(0, Some(ProgramState::Working));
        });
        let read = e.queue(sibling, "The sibling's.");
        ledger.turn_began(e.seat, NOW).unwrap();
        ledger.turn_read(e.seat, read).unwrap();
        eligible("a sibling's turn");
        let before = Snapshot::of(rt, key);
        assert!(e.recover(&pane, at));
        pane.assert_ended();
        e.passes();
        assert_eq!(e.launches(), [same_again(&e, key)]);
        e.started(key).assert_runs();
        other.assert_runs();
        assert_kept(&before, &Snapshot::of(rt, key));
    }

    /// [`take_lost_link`](BoardRuntime::take_lost_link) alone: what is shown does not say who is
    /// at the terminal this moment.
    fn check_taken_not(e: &Ends, pane: &ControlledPane, at: UptimeMs) {
        assert!(e.rt.take_lost_link(pane.key, &pane.id, pane.run_gen, at).is_none());
        pane.assert_runs();
    }

    /// A first line that was submitted, by the board or by the person, has an outcome nobody
    /// knows until it is read: its terminal is never ended for a lost link, whatever else.
    #[tokio::test]
    async fn a_submitted_first_line_blocks_relaunch() {
        for by_the_person in [false, true] {
            let e = Ends::new(MemberRole::Worker);
            let (rt, key) = (&e.rt, e.key);
            e.queue(key, "Read me.");
            let pane = e.pane(key);
            rt.step_at(key, || UptimeMs::from_raw(1_000));
            assert!(matches!(e.live(key, |live| live.first), FirstAttempt::LineAwaitingEnter { .. }));
            if by_the_person {
                rt.write_person_input_at(&pane.id, b"\r", || UptimeMs::from_raw(1_300)).unwrap();
            } else {
                rt.step_at(key, || UptimeMs::from_raw(1_300));
            }
            let submitted = e.live(key, |live| live.first);
            assert!(matches!(submitted, FirstAttempt::Submitted { .. }), "{by_the_person}: {submitted:?}");
            let at = e.lose(&pane);
            // As if it had long been at rest since.
            e.live(key, |live| {
                live.telling = Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0);
                live.telling.status(0, Some(ProgramState::Idle));
            });
            assert!(rt.lost_links_due(at).is_empty() && !e.recover(&pane, at));
            assert_eq!(e.shown(key).map(|(_, action)| action), Some(Action::PersonInspect));
            pane.assert_runs();
            assert!(e.launches().is_empty());
            // That alone was in its way.
            e.live(key, |live| live.first = FirstAttempt::Done);
            assert_eq!((e.shown(key), rt.lost_links_due(at).len()), (WHEN_SAFE, 1));
        }
    }

    /// With nothing to read it is left running, for as long as that is so; nor is one ended that
    /// was never proven, or is only silent.
    #[tokio::test]
    async fn no_unread_no_relaunch() {
        for role in [MemberRole::Worker, MemberRole::Lead] {
            let e = Ends::new(role);
            let (pane, at) = e.lost(e.key);
            let before = Snapshot::of(&e.rt, e.key);
            assert!(before.unread.is_empty());
            for later in [0, 2_000, 200_000, 2_000_000] {
                assert!(!e.recover(&pane, at.saturating_add_ms(later)));
            }
            assert_eq!((e.shown(e.key), Snapshot::of(&e.rt, e.key)), (INSPECT, before));
            assert!(incident(&e).is_some_and(|now| !now.relaunched));
            pane.assert_runs();
            // The first that comes makes it due.
            e.queue(e.key, "Read me.");
            assert_eq!(e.shown(e.key), WHEN_SAFE);
            assert!(e.recover(&pane, at));
            pane.assert_ended();

            let silent = Ends::new(role);
            silent.queue(silent.key, "Read me.");
            let pane = silent.pane(silent.key);
            for later in [0, 2_000, 200_000, 2_000_000] {
                assert!(!silent.recover(&pane, at.saturating_add_ms(later)));
            }
            assert_eq!(silent.rt.lost_links_due(at), []);
            pane.assert_runs();
        }
    }

    /// Step by step, of a task's terminal and of a standing seat's: while its end is awaited
    /// nothing starts; its own end seen, all is looked at again, and one start follows.
    #[tokio::test]
    async fn relaunch_end_observed() {
        for role in [MemberRole::Worker, MemberRole::Lead] {
            let (e, pane, at) = due(role);
            let (rt, key) = (&e.rt, e.key);
            let before = Snapshot::of(rt, key);
            let taken = rt.take_lost_link(key, &pane.id, pane.run_gen, at).unwrap();
            assert_eq!(Snapshot::of(rt, key).stop_guard, Some((pane.id.clone(), pane.run_gen, false)));
            assert_eq!(e.shown(key), Some((Shown::Restarting, Action::None)));
            assert!(rt.take_lost_link(key, &pane.id, pane.run_gen, at).is_none(), "taken once");
            e.passes();
            assert!(matches!(e.start(), Err(BoardError::Refused(_))));
            pane.assert_runs();
            assert!(e.launches().is_empty());

            rt.end_lost_link(&taken);
            pane.assert_ended();
            assert_eq!((Snapshot::of(rt, key).stop_guard, e.shown(key)), (None, INSPECT));
            assert!(e.launches().is_empty(), "looked at again first");
            rt.start_for(key);
            rt.start_for(key);
            e.passes();
            // Said once more, late: it starts nothing.
            rt.stop_guard_end(key, &pane.id, pane.run_gen, true);
            rt.seen_ended(&pane.id);
            e.passes();
            assert_eq!(e.launches(), [same_again(&e, key)], "{role:?}");
            e.started(key).assert_runs();
            let after = Snapshot::of(rt, key);
            assert_kept(&before, &after);
            assert_eq!((after.starts, after.live.len()), (before.starts + 1, before.live.len()));
        }
    }

    /// Its child ended for real, and that one result alone reported as not confirmed: nothing
    /// starts, on later passes too, and all is kept, until its own end is confirmed. After that
    /// one start follows at most, and only if all still holds; after the person's Stop, none does
    /// until their Start.
    #[tokio::test]
    async fn relaunch_end_injected() {
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Then {
            Confirmed,
            ConfirmedWhilePaused,
            Stopped,
        }
        for then in [Then::Confirmed, Then::ConfirmedWhilePaused, Then::Stopped] {
            let (e, pane, at) = due(MemberRole::Worker);
            let (rt, key, sibling) = (&e.rt, e.key, PaneKey::own(e.seat));
            e.slot(sibling, |slot| assert!(slot.live.is_none()));
            e.queue(key, "And me.");
            let before = Snapshot::of(rt, key);
            let gate = rt.input_owner.gate(&pane.id);
            // What is kept for a terminal until its end is confirmed: the record of its program,
            // which is how a later stop can see that end, and its input's gate.
            let kept = || (rt.pane_program(&pane.id).is_some(), Arc::strong_count(&gate) > 1);
            inject_unconfirmed(rt, &pane.id, pane.run_gen);
            assert!(e.recover(&pane, at));
            pane.assert_ended();
            assert_eq!(kept(), (true, true));
            let held = Some((pane.id.clone(), pane.run_gen, true));
            let still_held = || {
                e.passes();
                let after = Snapshot::of(rt, key);
                assert_kept(&before, &after);
                assert_eq!((&after.stop_guard, after.starts, e.shown(key)), (&held, before.starts, UNCONFIRMED));
                assert!(e.launches().is_empty(), "{then:?}");
            };
            still_held();
            rt.stop_guard_end(key, &pane.id, pane.run_gen - 1, true);
            rt.stop_guard_end(key, "another", pane.run_gen, true);
            rt.stop_guard_end(sibling, &pane.id, pane.run_gen, true);
            assert!(matches!(e.start(), Err(BoardError::Refused(_))));
            assert!(e.call(BoardCall::ProjectResume).is_ok());
            still_held();
            assert_eq!(kept(), (true, true), "another's end is not its own");

            match then {
                Then::Confirmed => {
                    rt.stop_guard_end(key, &pane.id, pane.run_gen, true);
                    e.passes();
                    assert_eq!(e.launches(), [same_again(&e, key)]);
                    assert_kept(&before, &Snapshot::of(rt, key));
                }
                Then::ConfirmedWhilePaused => {
                    rt.set_paused(e.project.id, true);
                    rt.stop_guard_end(key, &pane.id, pane.run_gen, true);
                    e.passes();
                    rt.set_paused(e.project.id, false);
                    e.passes();
                    assert_eq!((e.launches(), e.shown(key)), (vec![], INSPECT));
                }
                Then::Stopped => {
                    assert!(e.stop(), "the record of it that was kept is its evidence");
                    assert_eq!((Snapshot::of(rt, key).stop_guard, incident(&e), e.shown(key)), (None, None, None));
                    assert!(e.member().stopped);
                    e.queue(key, "Later.");
                    e.passes();
                    rt.start_for(key);
                    assert!(e.call(BoardCall::ProjectResume).is_ok());
                    e.passes();
                    assert!(e.launches().is_empty());
                    // The person's own.
                    assert_eq!(e.start().unwrap(), None);
                    e.passes();
                    assert_eq!(e.launches(), [same_again(&e, key)]);
                }
            }
            assert_eq!(kept(), (false, false), "{then:?}: nothing is kept for one seen to be gone");
        }
    }

    /// Whatever comes between the confirmed end and the start, at either of the two looks before
    /// it, and nothing starts: nor once it is over. It is the person's from then.
    #[tokio::test]
    async fn restart_rechecks_eligibility_observed() {
        type Now = fn(&BoardRuntime, PaneKey, i64);
        let cases: [(&str, Now, Now); 6] = [
            ("paused", |rt, _, project| rt.set_paused(project, true), |rt, _, project| rt.set_paused(project, false)),
            (
                "stopped",
                |rt, key, _| rt.board.ledger().member_set_stopped(key.member, true).unwrap(),
                |rt, key, _| rt.board.ledger().member_set_stopped(key.member, false).unwrap(),
            ),
            (
                "a handoff staged",
                |rt, key, _| {
                    let to = rt.board.ledger().member_by_name(1, "owner").unwrap().unwrap().id;
                    rt.board.ledger().pending_handoff_set(key.task.unwrap(), key.member, to, "quota", NOW).unwrap();
                },
                |rt, key, _| rt.board.ledger().pending_handoff_clear(key.task.unwrap()).unwrap(),
            ),
            (
                "resting",
                |rt, key, _| rt.board.ledger().member_cooldown_set(key.member, NOW + 60_000, "quota").unwrap(),
                |rt, key, _| rt.board.ledger().member_cooldown_clear(key.member).unwrap(),
            ),
            (
                "a turn noted",
                |rt, key, _| rt.board.ledger().turn_began(key.member, NOW).unwrap(),
                |rt, key, _| rt.board.ledger().turn_ended(key.member).unwrap(),
            ),
            (
                "to be moved",
                |rt, key, _| rt.slots().get_mut(&key).unwrap().moving = true,
                |rt, key, _| rt.slots().get_mut(&key).unwrap().moving = false,
            ),
        ];
        for (name, block, lift) in cases {
            for between_looks in [false, true] {
                let (e, pane, at) = due(MemberRole::Worker);
                let (rt, key, project) = (&e.rt, e.key, e.project.id);
                assert!(e.recover(&pane, at));
                pane.assert_ended();
                assert_eq!(Snapshot::of(rt, key).stop_guard, None);
                if between_looks {
                    let of = Arc::clone(rt);
                    e.between_looks(move || block(&of, key, project));
                } else {
                    block(rt, key, project);
                }
                rt.start_for(key);
                assert!(!between_looks || e.looked_between(), "{name}");
                assert!(e.launches().is_empty(), "{name} {between_looks}");
                lift(rt, key, project);
                e.passes();
                assert!(e.launches().is_empty(), "{name} {between_looks}: never made late");
                assert_eq!((e.shown(key), Snapshot::of(rt, key).failed_starts), (INSPECT, 0), "{name}");
                promises_no_start(&e);
                assert!(e.call(BoardCall::ProjectResume).is_ok());
                e.passes();
                assert!(e.launches().is_empty(), "{name}: a resume is no Start of it");
                assert_eq!(e.start().unwrap(), None, "{name}");
                assert_eq!(e.launches(), [same_again(&e, key)], "{name}");
            }
        }
        // Read meanwhile, by whoever: there is nothing to start it for.
        let (e, pane, at) = due(MemberRole::Worker);
        assert!(e.recover(&pane, at));
        let queued = e.rt.next_unread(e.key).unwrap();
        e.rt.board.ledger().mark_read(&[queued], NOW).unwrap();
        e.passes();
        promises_no_start(&e);
        e.queue(e.key, "Later.");
        e.passes();
        assert_eq!((e.launches(), e.shown(e.key)), (vec![], INSPECT));
    }

    fn close_project(e: &Ends) -> bool {
        let BoardReply::ProjectClosed { all_ended, .. } = e.call(BoardCall::ProjectClose).unwrap() else {
            panic!("expected Close");
        };
        assert!(e.rt.is_paused(e.project.id));
        all_ended
    }

    fn resume_held(e: &Ends, expected: LinkIncident) {
        let before = Snapshot::of(&e.rt, e.key);
        let launches = || e.launches().into_iter().filter(|launch| launch.task.is_some()).count();
        let counts = (notices(e), launches());
        for _ in 0..2 {
            let BoardReply::ProjectResumed { started, not_started, .. } = e.call(BoardCall::ProjectResume).unwrap()
            else {
                panic!("expected Resume");
            };
            assert!(started.iter().any(|name| name == "chief"), "{started:?}");
            assert!(!started.iter().any(|name| name == "seat"), "{started:?}");
            assert!(not_started.iter().any(|held| held.member == "seat" && !held.why.is_empty()));
            let resumed = e.launches().len();
            e.passes();
            if e.key.task.is_none() {
                // With a Lead the Chief has the notice and already started on
                // Resume. A worker's owner can start here to read its notice.
                assert_eq!(e.launches().len(), resumed);
            }
            let after = Snapshot::of(&e.rt, e.key);
            assert_kept(&before, &after);
            assert_eq!(after.pane(e.key), None);
            assert_eq!(incident(e), Some(expected));
            assert_eq!((notices(e), launches()), counts);
        }
    }

    fn seat_switch(harness: &str, now: bool, skip_history: bool) -> BoardCall {
        BoardCall::MemberSwitch {
            name: "seat".into(),
            harness: harness.into(),
            model: None,
            effort: None,
            read: None,
            now,
            skip_history,
        }
    }

    fn plain_resume(e: &Ends) {
        assert_eq!(e.shown(e.key), None, "no link on a paused plain seat");
        let BoardReply::ProjectResumed { started, not_started, .. } = e.call(BoardCall::ProjectResume).unwrap() else {
            panic!("expected Resume");
        };
        assert!(not_started.is_empty(), "{not_started:?}");
        assert!(started.iter().any(|name| name == "seat"));
        e.passes();
        assert_eq!(e.shown(e.key), None);
        e.live(e.key, |live| assert!(live.link.is_none()));
    }

    fn plain_switch(close_first: bool, fresh: bool) {
        let mut e = Ends::new(MemberRole::Lead);
        let plain = e.add_plain();
        let (rt, key) = (&e.rt, e.key);
        let ledger = rt.board.ledger();
        let chief = ledger.chief(e.project.id).unwrap().unwrap().id;
        let reports = || {
            ledger
                .unread_for_member(chief)
                .unwrap()
                .into_iter()
                .filter(|m| m.body.contains("lost its board connection"))
                .count()
        };
        let task = ledger.task_add(e.project.id, "Review", "Check", NOW).unwrap().id;
        ledger.task_set_given_by(task, Some(e.seat)).unwrap();
        ledger.task_set_result(task, "Awaiting decision", NOW).unwrap();
        ledger.task_set_state(task, cf_proto::TaskState::Done, NOW).unwrap();
        let decision = ledger.task(task).unwrap().unwrap();
        let pending = [e.queue(key, "First."), e.queue(key, "Second.")];
        let (pane, at) = e.lost(key);
        let taken = rt.take_lost_link(key, &pane.id, pane.run_gen, at).unwrap();
        let spent = incident(&e).unwrap();
        assert!(spent.noticed && spent.relaunched);
        assert!(matches!(e.call(seat_switch("plain", false, fresh)), Ok(BoardReply::MemberSwitched { member })
            if member.switching_to.is_some()));
        if close_first {
            // The real stop succeeds. Report its result and the Close sweep as unconfirmed.
            inject_unconfirmed(rt, &pane.id, pane.run_gen);
            rt.end_lost_link(&taken);
            pane.assert_ended();
            assert_eq!(e.shown(key), UNCONFIRMED);
            inject_unconfirmed(rt, &pane.id, pane.run_gen);
            assert!(!close_project(&e));
            assert!(rt.start_blocked(key).is_some());
        }
        assert!(matches!(e.call(seat_switch("plain", true, !fresh)), Err(BoardError::Refused(_))));
        e.passes();
        assert_eq!(e.member().harness, "stand");
        assert_eq!(incident(&e), Some(spent));
        assert_eq!(plain.launch_count(), 0);
        rt.end_lost_link(&taken);
        pane.assert_ended();
        e.passes();
        assert_eq!(e.member().harness, "plain");
        assert_eq!(plain.launch_count(), usize::from(!close_first));
        let history = ledger.earlier_conversations(e.seat).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].name, Some(e.conversation(key)));
        let unread = ledger.unread_for_member(e.seat).unwrap();
        assert_eq!(unread.iter().filter(|m| m.kind == cf_proto::MessageKind::Handover).count(), usize::from(!fresh));
        assert_eq!(unread.iter().filter_map(|m| pending.contains(&m.id).then_some(m.id)).collect::<Vec<_>>(), pending);
        if close_first {
            plain_resume(&e);
        }
        assert_eq!(plain.launch_count(), 1);
        let pass = e.live(key, |live| {
            assert!(live.link.is_none());
            live.grant.clone()
        });
        let read = rt.handle(Some(&pass), Some("p"), None, Some("plain"), BoardCall::Inbox).unwrap();
        assert!(matches!(read, BoardReply::Inbox { again: false, .. }));
        let remaining = Snapshot::of(rt, key).unread;
        assert!(close_project(&e));
        plain_resume(&e);
        let resumed = Snapshot::of(rt, key).unread;
        assert!(resumed.ends_with(&remaining), "pending order {remaining:?} after Resume {resumed:?}");
        assert_eq!(plain.launch_count(), 2);
        assert_eq!(reports(), 1);
        assert_eq!(Snapshot::of(rt, key).failed_starts, 0);
        e.queue(key, "After Resume.");
        let linked_starts = e.launches().len();
        e.call(seat_switch("stand", true, true)).unwrap();
        e.passes();
        assert_eq!(e.launches().len(), linked_starts + 1);
        let again = e.started(key);
        e.live(key, |live| live.telling.status(0, Some(ProgramState::Idle)));
        let at = e.lose(&again);
        rt.links_due(at);
        assert_eq!(incident(&e), Some(spent));
        assert_eq!(e.shown(key), INSPECT);
        assert!(!e.recover(&again, at));
        assert_eq!(reports(), 1);
        let (scope, conn) = e.connect(&again);
        let read = rt.handle_member(&scope, Some(&again.pass), None, None, Some("verified"), BoardCall::Inbox).unwrap();
        assert!(matches!(read, BoardReply::Inbox { again: false, .. }));
        assert_eq!(incident(&e), None);
        conn.close();
        rt.member_closed(&scope);
        rt.links_due(e.live(key, |live| live.link_deadline().unwrap()));
        assert!(!incident(&e).unwrap().relaunched);
        assert_eq!(reports(), 2);
        assert_eq!(e.launches().len(), linked_starts + 1);
        assert_eq!(ledger.task(task).unwrap().unwrap(), decision);
        assert_eq!(plain.launch_count(), 2);
        assert_eq!(Snapshot::of(rt, key).failed_starts, 0);
    }

    #[tokio::test]
    async fn switch_plain_then_close_observed() {
        for fresh in [true, false] {
            plain_switch(false, fresh);
        }
    }

    #[tokio::test]
    async fn switch_plain_while_closed_injected() {
        for fresh in [true, false] {
            plain_switch(true, fresh);
        }
    }

    #[tokio::test]
    async fn switch_plain_exit_and_person_controls_observed() {
        for stop in [true, false] {
            let mut e = Ends::new(MemberRole::Lead);
            let plain = e.add_plain();
            let (rt, key) = (&e.rt, e.key);
            let pending = e.queue(key, "Pending.");
            let (pane, at) = e.lost(key);
            let taken = rt.take_lost_link(key, &pane.id, pane.run_gen, at).unwrap();
            e.call(seat_switch("plain", false, true)).unwrap();
            rt.end_lost_link(&taken);
            pane.assert_ended();
            e.passes();
            let id = e.live(key, |live| live.pane_id.clone());
            assert_eq!(rt.panes.kill_and_wait(&id), Some(true));
            rt.pane_ended(key, &id);
            assert_eq!(Snapshot::of(rt, key).failed_starts, 1, "ordinary unread exit");
            assert_eq!(e.shown(key), None);
            e.passes();
            assert_eq!(plain.launch_count(), 2);
            assert_eq!(rt.next_unread(key), Some(pending));
            assert!(e.slot(key, |s| s.parked_incident.unwrap().relaunched));
            if stop {
                assert!(e.stop());
            } else {
                assert_eq!(e.start().unwrap(), None);
            }
            e.call(seat_switch("stand", true, true)).unwrap();
            e.passes();
            assert_eq!(e.member().stopped, stop);
            assert_eq!(e.launches().len(), usize::from(!stop));
            assert_eq!(incident(&e), None);
            if stop {
                assert_eq!(e.start().unwrap(), None);
            }
            let again = e.started(key);
            e.live(key, |live| live.telling.status(0, Some(ProgramState::Idle)));
            let due = e.lose(&again);
            assert!(e.recover(&again, due));
            again.assert_ended();
        }
    }

    #[tokio::test]
    async fn switch_plain_stop_before_confirmation_injected() {
        let mut e = Ends::new(MemberRole::Lead);
        let plain = e.add_plain();
        let (rt, key) = (&e.rt, e.key);
        e.queue(key, "Pending.");
        let (pane, at) = e.lost(key);
        let taken = rt.take_lost_link(key, &pane.id, pane.run_gen, at).unwrap();
        e.call(seat_switch("plain", false, true)).unwrap();
        inject_unconfirmed(rt, &pane.id, pane.run_gen);
        assert!(!e.stop());
        pane.assert_ended();
        assert!(matches!(e.start(), Err(BoardError::Refused(_))));
        e.passes();
        assert_eq!(e.member().harness, "stand");
        rt.end_lost_link(&taken);
        e.passes();
        assert_eq!(e.member().harness, "plain");
        assert!(e.member().stopped);
        assert_eq!(plain.launch_count(), 0);
        assert_eq!(e.shown(key), None);
        assert_eq!(e.slot(key, |s| (s.link_incident, s.parked_incident)), (None, None));
    }

    #[derive(PartialEq)]
    enum ClosedLink {
        Lost,
        Unverified,
        Spent,
        ViaPlain,
    }

    #[tokio::test]
    async fn project_close_linked_switch_observed() {
        for fresh in [true, false] {
            for state in [ClosedLink::Lost, ClosedLink::Unverified, ClosedLink::Spent, ClosedLink::ViaPlain] {
                closed_linked_switch(fresh, state);
            }
        }
    }

    fn closed_linked_switch(fresh: bool, state: ClosedLink) {
        let via_plain = state == ClosedLink::ViaPlain;
        let clock = Arc::new(ManualClock::at(NOW));
        let mut e = Ends::by_clock(MemberRole::Lead, clock.clone());
        let plain = e.add_plain();
        let (rt, key) = (&e.rt, e.key);
        let ledger = rt.board.ledger();
        let chief = ledger.chief(e.project.id).unwrap().unwrap().id;
        let reports = || ledger.unread_for_member(chief).unwrap().len();
        let task = ledger.task_add(e.project.id, "Review", "Check", NOW).unwrap().id;
        ledger.task_set_given_by(task, Some(e.seat)).unwrap();
        ledger.task_set_result(task, "Awaiting decision", NOW).unwrap();
        ledger.task_set_state(task, cf_proto::TaskState::Done, NOW).unwrap();
        let decision = ledger.task(task).unwrap().unwrap();
        let pending = [e.queue(key, "First."), e.queue(key, "Second.")];
        let pane = e.pane(key);
        if state == ClosedLink::Unverified {
            let at = e.live(key, |live| {
                assert!(live.first_event(member_link::FirstEvent::ReserveRun { at: rt.uptime_ms() }));
                live.link_deadline().unwrap()
            });
            rt.links_due(at);
        } else {
            let at = e.lose(&pane);
            rt.links_due(at);
            if state == ClosedLink::Spent {
                assert!(e.recover(&pane, at));
                assert!(e.slot(key, |s| s.link_start_owed));
            }
        }
        let open = incident(&e).unwrap();
        assert!(open.noticed);
        assert_eq!(open.relaunched, state == ClosedLink::Spent);
        clock.advance(250);
        assert!(close_project(&e));
        pane.assert_ended();
        let before = rt.member_view(&e.member(), Viewer::Person).unwrap().board_links.unwrap();
        let shown = if state == ClosedLink::Unverified { Shown::Unverified } else { Shown::Lost };
        assert_eq!(e.shown(key), Some((shown, Action::PersonInspect)));
        assert_eq!(before[0].since_ms, NOW);
        if via_plain {
            e.call(seat_switch("plain", true, true)).unwrap();
            assert_eq!(e.shown(key), None);
            assert_eq!(e.slot(key, |s| s.parked_incident), Some(open));
        }
        e.call(super::super::terminals::switch_seat(true, fresh)).unwrap();
        assert_eq!(e.member().model.as_deref(), Some("new-model"));
        assert!(ledger.switch_of(e.seat).unwrap().is_none());
        let earlier = ledger.earlier_conversations(e.seat).unwrap();
        assert_eq!(earlier.len(), 1 + usize::from(via_plain));
        assert_eq!(earlier[usize::from(via_plain)].name, Some(e.conversation(key)));
        if via_plain {
            assert_eq!(earlier[0].harness, "plain");
            assert_eq!(earlier[0].name, None);
        }
        let unread = ledger.unread_for_member(e.seat).unwrap();
        assert_eq!(unread.iter().filter(|m| m.kind == cf_proto::MessageKind::Handover).count(), usize::from(!fresh));
        assert_eq!(unread.iter().filter_map(|m| pending.contains(&m.id).then_some(m.id)).collect::<Vec<_>>(), pending);
        let ordered = Snapshot::of(rt, key).unread;
        assert!(e.launches().is_empty());
        assert_eq!(plain.launch_count(), 0);
        assert!(!e.slot(key, |s| s.link_start_owed));
        for viewer in [Viewer::Person, Viewer::Member] {
            let view = rt.member_view(&e.member(), viewer).unwrap();
            assert_eq!(view.board_links.unwrap(), before);
            let held = view.held.unwrap();
            assert!(held.contains("no screen is available"), "{held}");
            assert!(!held.contains("cf4 screen") && !held.contains("resume with"), "{held}");
        }
        resume_held(&e, open);
        let third = e.queue(key, "Third.");
        resume_held(&e, open);
        let after = Snapshot::of(rt, key);
        assert_eq!(after.unread, [ordered, vec![third]].concat());
        assert_eq!(after.failed_starts, 0);
        assert_eq!(ledger.task(task).unwrap().unwrap(), decision);
        assert_eq!(ledger.earlier_conversations(e.seat).unwrap(), earlier);
        assert_eq!(reports(), 1);
        assert_eq!(rt.member_view(&e.member(), Viewer::Person).unwrap().board_links.unwrap(), before);
        promises_no_start(&e);
        let starts = e.launches().len();
        assert_eq!(e.start().unwrap(), None);
        e.started(key).assert_runs();
        assert_eq!(e.launches().len(), starts + 1);
        assert_eq!(e.launches().last().unwrap().takes_up, None);
        assert_eq!(incident(&e), None);
        assert_eq!(Snapshot::of(rt, key).unread, after.unread);
    }

    #[tokio::test]
    async fn linked_switch_after_resume_starts_its_own_conversation() {
        for fresh in [true, false] {
            let (e, pane, at) = due(MemberRole::Lead);
            e.rt.links_due(at);
            let open = incident(&e).unwrap();
            assert!(close_project(&e));
            pane.assert_ended();
            resume_held(&e, open);
            let starts = e.launches().len();
            e.call(super::super::terminals::switch_seat(true, fresh)).unwrap();
            e.passes();
            assert_eq!(e.launches()[starts..], [Launched { task: None, takes_up: None }]);
            e.started(e.key).assert_runs();
            assert_eq!(incident(&e), Some(open));
        }
    }

    #[tokio::test]
    async fn project_close_keeps_each_unspent_link_observed() {
        close_each_unspent_link(false);
    }

    #[tokio::test]
    async fn project_close_after_ready_before_receipt_observed() {
        close_each_unspent_link(true);
    }

    fn close_each_unspent_link(reconnect: bool) {
        for role in [MemberRole::Worker, MemberRole::Lead] {
            for first_lost in [false, true] {
                let clock = Arc::new(ManualClock::at(NOW));
                let e = Ends::by_clock(role, clock.clone());
                let (rt, key) = (&e.rt, e.key);
                let mut keys = vec![key];
                if role == MemberRole::Worker {
                    keys.push(e.task());
                }
                let mut panes = vec![];
                for &of in &keys {
                    e.queue(of, "Pending.");
                    let pane = e.pane(of);
                    let deadline = e.live(of, |live| {
                        assert!(live.first_event(member_link::FirstEvent::ReserveRun { at: rt.uptime_ms() }));
                        live.link_deadline().unwrap()
                    });
                    rt.links_due(deadline);
                    assert_eq!(e.shown(of), Some((Shown::Unverified, Action::PersonInspect)));
                    if first_lost == (of == key) {
                        clock.advance(250);
                        let at = e.lose(&pane);
                        rt.links_due(at);
                    }
                    panes.push(pane);
                }
                let before = rt.member_view(&e.member(), Viewer::Person).unwrap().board_links.unwrap();
                let open: Vec<_> = keys.iter().map(|&of| e.slot(of, |s| s.link_incident.unwrap())).collect();
                assert!(open.iter().all(|i| i.noticed && !i.relaunched));
                if reconnect {
                    for pane in &panes {
                        clock.advance(250);
                        let _ready = e.connect(pane);
                        assert_eq!(e.shown(pane.key), Some((Shown::AwaitingReceipt, Action::None)));
                    }
                }
                assert!(close_project(&e));
                for pane in panes {
                    pane.assert_ended();
                }
                let owner = if role == MemberRole::Lead {
                    rt.board.ledger().chief(e.project.id).unwrap().unwrap().id
                } else {
                    e.owner
                };
                let reports = || rt.board.ledger().unread_for_member(owner).unwrap().len();
                assert_eq!(reports(), keys.len());
                for pass in 0..3 {
                    if pass == 2 {
                        assert!(close_project(&e));
                        e.queue(*keys.last().unwrap(), "Later.");
                    }
                    if pass > 0 {
                        resume_held(&e, open[0]);
                    }
                    assert_eq!(reports(), keys.len());
                    for viewer in [Viewer::Person, Viewer::Member] {
                        let view = rt.member_view(&e.member(), viewer).unwrap();
                        let links = view.board_links.unwrap_or_default();
                        assert_eq!(links.len(), keys.len());
                        for (i, link) in links.iter().enumerate() {
                            assert_eq!(
                                (&link.task, link.state, link.since_ms),
                                (&before[i].task, before[i].state, before[i].since_ms)
                            );
                            assert_eq!(link.action, Action::PersonInspect);
                            assert_eq!(e.slot(keys[i], |s| s.link_incident), Some(open[i]));
                        }
                        assert!(view.terminals.is_empty());
                        let held = view.held.unwrap();
                        assert!(held.contains("no screen is available"), "{held}");
                        assert!(!held.contains("cf4 screen") && !held.contains("resume with"), "{held}");
                    }
                }
                if first_lost {
                    assert!(e.stop());
                } else {
                    assert_eq!(e.start().unwrap(), None);
                }
                for of in keys {
                    assert_eq!(e.shown(of), None);
                    assert_eq!(e.slot(of, |s| s.link_incident), None);
                }
            }
        }
    }

    #[tokio::test]
    async fn project_close_after_ready_only_fresh_receipt_clears_loss() {
        let clock = Arc::new(ManualClock::at(NOW));
        let e = Ends::by_clock(MemberRole::Worker, clock.clone());
        let (rt, first, later) = (&e.rt, e.key, e.task());
        let head = e.queue(first, "First.");
        e.queue(later, "Later.");
        let (read, at) = e.lost(first);
        rt.links_due(at);
        let (unread, at) = e.lost(later);
        rt.links_due(at);
        clock.advance(250);
        let (scope, _conn) = e.connect(&read);
        let reply = rt.handle_member(&scope, Some(&read.pass), None, None, Some("fresh"), BoardCall::Inbox).unwrap();
        assert!(matches!(reply, BoardReply::Inbox { again: false, messages, .. }
            if messages.len() == 1 && messages[0].id == cf_proto::board::message_label(head)));
        assert_eq!(incident(&e), None);
        let at = e.lose(&unread);
        rt.links_due(at);
        let since = rt.wall_now().as_u64();
        clock.advance(250);
        let _ready = e.connect(&unread);
        assert_eq!(e.shown(later), None);
        let mut before = Snapshot::of(rt, later);
        // Close ends the first terminal's turn.
        assert_eq!(before.marker.take().unwrap().1, first.task);
        assert!(close_project(&e));
        read.assert_ended();
        unread.assert_ended();
        for resumed in [false, true] {
            if resumed {
                for _ in 0..2 {
                    e.call(BoardCall::ProjectResume).unwrap();
                    e.passes();
                    e.started(first).assert_runs();
                }
                // Only the healthy task receives the ordinary Resume nudge.
                before.unread.push(rt.next_unread(first).unwrap());
            }
            assert_eq!(e.shown(first), None);
            assert_eq!(e.shown(later), INSPECT);
            let view = rt.member_view(&e.member(), Viewer::Person).unwrap();
            let links = view.board_links.unwrap();
            assert_eq!(links.len(), 1);
            assert_eq!(links[0].since_ms, since);
            assert_eq!(view.terminals.len(), usize::from(resumed));
            assert_kept(&before, &Snapshot::of(rt, later));
            assert_eq!(notices(&e), 2);
        }
    }

    #[tokio::test]
    async fn project_close_keeps_only_the_later_unspent_link_observed() {
        let e = Ends::new(MemberRole::Worker);
        let first = e.pane(e.key);
        e.queue(e.key, "First task only.");
        let later = e.task();
        let (lost, _) = e.lost(later);
        let before = Snapshot::of(&e.rt, later);
        assert!(close_project(&e));
        first.assert_ended();
        lost.assert_ended();
        for paused in [true, false] {
            if !paused {
                e.call(BoardCall::ProjectResume).unwrap();
                e.passes();
                e.started(e.key).assert_runs();
            }
            assert_eq!(e.shown(e.key), None);
            assert_eq!(e.shown(later), INSPECT);
            let view = e.rt.member_view(&e.member(), Viewer::Person).unwrap();
            assert!(!view.held.unwrap_or_default().contains("board connection"));
            assert_eq!(view.terminals.len(), usize::from(!paused));
            assert_kept(&before, &Snapshot::of(&e.rt, later));
        }
        let tasks: Vec<_> = e.launches().into_iter().filter(|launch| launch.task.is_some()).collect();
        assert_eq!(tasks, [same_again(&e, e.key)]);
    }

    #[tokio::test]
    async fn project_close_keeps_spent_restart_observed() {
        let (e, pane, at) = due(MemberRole::Worker);
        e.not_installed(true);
        assert!(e.recover(&pane, at));
        pane.assert_ended();
        e.passes();
        let failed = incident(&e).unwrap();
        assert!(failed.restart_failed.is_some() && failed.noticed && failed.relaunched);
        assert_eq!((e.launches(), notices(&e)), (vec![same_again(&e, e.key)], 1));
        e.not_installed(false);
        e.slot(e.key, |slot| slot.failed_starts = 1);
        assert!(close_project(&e));
        resume_held(&e, failed);
        // As with Resume alone, ordinary start failures are reset independently.
        assert_eq!(e.slot(e.key, |slot| slot.failed_starts), 0);
        assert_eq!(e.shown(e.key), FAILED);
        assert_eq!(e.start().unwrap(), None);
        assert_eq!(incident(&e), None);
        e.started(e.key).assert_runs();
    }

    #[tokio::test]
    async fn project_close_keeps_live_incident_observed() {
        for queued in [true, false] {
            let (e, pane, at) = due(MemberRole::Worker);
            if queued {
                e.rt.links_due(at);
            } else {
                let id = e.rt.next_unread(e.key).unwrap();
                e.rt.board.ledger().mark_read(&[id], NOW).unwrap();
                e.rt.board.ledger().task_set_state(e.key.task.unwrap(), cf_proto::TaskState::Working, NOW).unwrap();
            }
            let open = incident(&e).unwrap();
            assert_eq!((open.noticed, open.relaunched), (queued, false));
            let before = Snapshot::of(&e.rt, e.key);
            assert!(close_project(&e));
            pane.assert_ended();
            assert_kept(&before, &Snapshot::of(&e.rt, e.key));
            resume_held(&e, open);
            e.queue(e.key, "Later.");
            resume_held(&e, open);
            promises_no_start(&e);
            if queued {
                assert!(e.stop());
            } else {
                e.rt.forget_slot(e.key);
            }
            assert_eq!(incident(&e), None);
        }
    }

    #[tokio::test]
    async fn project_close_before_confirmation_injected() {
        let (e, pane, at) = due(MemberRole::Worker);
        let taken = e.rt.take_lost_link(e.key, &pane.id, pane.run_gen, at).unwrap();
        let open = incident(&e).unwrap();
        // The Close itself can observe the real end. Report each sweep as unconfirmed.
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        assert!(!close_project(&e));
        pane.assert_ended();
        assert!(e.rt.start_blocked(e.key).is_some());
        resume_held(&e, open);
        e.rt.end_lost_link(&taken);
        assert!(e.rt.start_blocked(e.key).is_none());
        assert!(!e.slot(e.key, |slot| slot.link_start_owed));
        resume_held(&e, open);
        assert_eq!(e.start().unwrap(), None);
        e.started(e.key).assert_runs();
    }

    #[tokio::test]
    async fn project_close_cancels_pending_restart_observed() {
        let (e, pane, at) = due(MemberRole::Worker);
        assert!(e.recover(&pane, at));
        pane.assert_ended();
        let open = incident(&e).unwrap();
        assert!(e.slot(e.key, |slot| slot.link_start_owed));
        assert!(close_project(&e));
        assert!(!e.slot(e.key, |slot| slot.link_start_owed));
        resume_held(&e, open);
        assert!(e.stop());
        assert_eq!(incident(&e), None);
    }

    #[tokio::test]
    async fn project_close_confirms_unconfirmed_stop_injected() {
        let (e, pane, at) = due(MemberRole::Worker);
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        assert!(e.recover(&pane, at));
        pane.assert_ended();
        let open = incident(&e).unwrap();
        assert_eq!(e.shown(e.key), UNCONFIRMED);
        assert!(close_project(&e));
        assert!(e.rt.start_blocked(e.key).is_none());
        resume_held(&e, open);
    }

    #[tokio::test]
    async fn project_close_reports_an_unnamed_lead_with_an_incident() {
        let (e, pane, _) = due(MemberRole::Lead);
        change_conversation(&e.rt, e.key, None);
        let open = incident(&e).unwrap();
        assert!(close_project(&e));
        pane.assert_ended();
        resume_held(&e, open);
    }

    #[tokio::test]
    async fn project_close_unaffected_task_resumes_observed() {
        let e = Ends::new(MemberRole::Worker);
        let pane = e.pane(e.key);
        assert!(close_project(&e));
        pane.assert_ended();
        let BoardReply::ProjectResumed { started, not_started, .. } = e.call(BoardCall::ProjectResume).unwrap() else {
            panic!("expected Resume");
        };
        assert!(started.iter().any(|m| m == "seat") && not_started.is_empty());
        assert!(e.launches().contains(&same_again(&e, e.key)));
        e.started(e.key).assert_runs();
    }

    fn held_conversation(e: &Ends, before: &Snapshot) {
        let (rt, key) = (&e.rt, e.key);
        e.passes();
        // Even a stale fallback request cannot turn an unsafe resume into New.
        assert!(!e.slot(key, |slot| std::mem::replace(&mut slot.start_as_new, true)));
        rt.start_as_new(key);
        e.slot(key, |slot| slot.start_as_new = false);
        rt.start_pane(&e.member(), key);
        assert!(e.launches().is_empty(), "{:?}", e.launches());
        assert_eq!(Snapshot::of(rt, key), *before);
        assert_eq!(e.shown(key), FAILED);
        let why = rt.member_view(&e.member(), Viewer::Person).unwrap().held.unwrap();
        assert!(why.contains("conversation"), "{why}");
        assert!(!e.slot(key, |slot| slot.start_as_new || slot.link_start_owed));
        assert!(rt.board.ledger().earlier_conversations(e.seat).unwrap().is_empty());
        let ledger = rt.board.ledger();
        let owner = if key.task.is_some() { e.owner } else { ledger.chief(e.project.id).unwrap().unwrap().id };
        assert_eq!(ledger.unread_for_member(owner).unwrap().len(), 1);
        promises_no_start(e);
    }

    #[tokio::test]
    async fn pinned_record_missing_observed() {
        for role in [MemberRole::Worker, MemberRole::Lead] {
            let (e, pane, at) = due(role);
            let (rt, key) = (&e.rt, e.key);
            let spare = member_on(rt, &e.project, "spare", role, "stand", None, Some(e.seat));
            let record = e.record_path(key);
            if let Some(task) = key.task {
                rt.board.ledger().task_set_said(task, Some("original decision")).unwrap();
            }
            let original = key.task.map(|task| rt.board.ledger().task(task).unwrap().unwrap());
            assert_eq!(rt.check_conversation_off_turn(key), Some((e.conversation(key), false)));
            assert!(e.recover(&pane, at));
            pane.assert_ended();
            let before = Snapshot::of(rt, key);
            held_conversation(&e, &before);
            if let Some(task) = original {
                assert_eq!(rt.board.ledger().task(task.id).unwrap().unwrap(), task);
            }
            std::fs::write(&record, "original decision").unwrap();
            held_conversation(&e, &before);
            assert!(rt.board.ledger().open_tasks_of(spare.id).unwrap().is_empty());
            assert_eq!(e.start().unwrap(), None);
            assert_eq!(e.launches(), [same_again(&e, key)]);
            e.started(key).assert_runs();
        }
    }

    fn change_conversation(rt: &BoardRuntime, key: PaneKey, name: Option<&str>) {
        let ledger = rt.board.ledger();
        if let Some(name) = name {
            ledger.conversation_set(key.member, key.task, "stand", name, NOW).unwrap();
        } else {
            ledger.conversation_forget(key.member, key.task).unwrap();
        }
    }

    #[tokio::test]
    async fn pinned_record_changed_or_gone_observed() {
        for between in [false, true] {
            for name in [Some("other"), None] {
                let (e, pane, at) = due(MemberRole::Worker);
                let (rt, key) = (&e.rt, e.key);
                let taken = rt.take_lost_link(key, &pane.id, pane.run_gen, at).unwrap();
                if between {
                    let of = Arc::clone(rt);
                    e.between_looks(move || {
                        let _turn = of.turn.try_lock().expect("lookup outside the turn");
                        change_conversation(&of, key, name);
                    });
                } else {
                    change_conversation(rt, key, name);
                }
                rt.end_lost_link(&taken);
                pane.assert_ended();
                let mut before = Snapshot::of(rt, key);
                before.conversation = name.map(|n| ("stand".to_owned(), n.to_owned()));
                held_conversation(&e, &before);
                assert!(e.looked_between());
            }
        }
    }

    #[tokio::test]
    async fn pinned_record_cannot_be_replaced_under_the_same_name() {
        let (e, pane, at) = due(MemberRole::Worker);
        let (rt, key) = (&e.rt, e.key);
        assert!(e.recover(&pane, at));
        pane.assert_ended();
        let before = Snapshot::of(rt, key);
        let of = Arc::clone(rt);
        let same = e.conversation(key);
        e.between_looks(move || {
            change_conversation(&of, key, None);
            change_conversation(&of, key, Some(&same));
        });
        held_conversation(&e, &before);
        assert_eq!(rt.board.ledger().conversation_began(key.member, key.task).unwrap(), Some(NOW));
    }

    fn change_args(rt: &Arc<BoardRuntime>, key: PaneKey, command: &str) {
        drop(rt.turn.try_lock().expect("settings can change outside the turn"));
        let args = vec![command.to_owned(), "other".to_owned()];
        let change = BoardCall::MemberChange {
            name: "seat".into(),
            new_name: None,
            harness: "stand".into(),
            model: None,
            effort: None,
            read: None,
            args: args.clone(),
        };
        let reply = rt.handle(None, Some("p"), None, None, change).unwrap();
        assert!(matches!(reply, BoardReply::MemberChanged { .. }));
        let member = rt.board.ledger().member(key.member).unwrap().unwrap();
        assert_eq!(member.harness, "stand");
        assert_eq!(member.args, args);
        // Person calls rearm ordinary failed starts across the project.
        assert_eq!(rt.slots()[&key].failed_starts, 0);
    }

    fn override_held(role: MemberRole, command: &'static str, named: bool, during: bool) {
        let (e, pane, at) = due(role);
        let (rt, key) = (&e.rt, e.key);
        let ledger = rt.board.ledger();
        let spare = member_on(rt, &e.project, "spare", role, "stand", None, Some(e.seat));
        e.queue(key, "Second.");
        e.slot(key, |slot| slot.failed_starts = 1);
        let task = key.task.map(|id| {
            ledger.task_set_said(id, Some("original decision")).unwrap();
            ledger.task(id).unwrap().unwrap()
        });
        if !named {
            change_conversation(rt, key, None);
        }
        let record = named.then(|| e.single_record(key));
        let began = ledger.conversation_began(key.member, key.task).unwrap();
        let before = Snapshot::of(rt, key);
        assert_eq!(before.unread.len(), 2);
        assert!(e.recover(&pane, at));
        pane.assert_ended();
        let owner = if key.task.is_some() { e.owner } else { ledger.chief(e.project.id).unwrap().unwrap().id };
        let notice = ledger.unread_for_member(owner).unwrap()[0].id;
        let mut ended = Snapshot::of(rt, key);
        assert_kept(&before, &ended);
        assert_eq!(before.starts, ended.starts);
        ended.failed_starts = 0; // MemberChange rearms them. Recovery must not charge one.
        assert!(ledger.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_some());
        if during {
            let of = Arc::clone(rt);
            e.between_looks(move || change_args(&of, key, command));
        } else {
            change_args(rt, key, command);
        }
        rt.start_for(key);
        assert!(e.looked_between());
        assert_eq!(e.member().args[0], command);
        assert!(e.launches().is_empty(), "{role:?} {command} {:?}", e.launches());
        held_conversation(&e, &ended);
        let reason = "the member's arguments select a conversation";
        assert_eq!(incident(&e).unwrap().restart_failed, Some(reason));
        for viewer in [Viewer::Person, Viewer::Member] {
            let held = rt.member_view(&e.member(), viewer).unwrap().held.unwrap();
            assert!(held.contains(reason), "{held}");
        }
        assert_eq!(ledger.unread_for_member(owner).unwrap()[0].id, notice);
        assert_eq!(ledger.conversation_began(key.member, key.task).unwrap(), began);
        if let Some(record) = record {
            assert_eq!(std::fs::read_to_string(record).unwrap(), format!("{}\noriginal decision", e.conversation(key)));
        }
        if let Some(task) = task {
            assert_eq!(ledger.task(task.id).unwrap().unwrap(), task);
        }
        assert!(ledger.open_tasks_of(spare.id).unwrap().is_empty());

        // Lifting the guard cannot revive the spent automatic start. The
        // person may also choose to start explicitly with the override intact.
        if command == "pick-up" {
            change_args(rt, key, "ordinary");
            held_conversation(&e, &ended);
        }
        assert_eq!(e.start().unwrap(), None);
        let args = e.member().args;
        e.live(key, |live| assert_eq!(live.started_on.1.args, args));
        let takes_up = (named && command == "pick-up").then(|| e.conversation(key));
        assert_eq!(e.launches(), [Launched { task: key.task.map(|id| id.to_string()), takes_up }]);
        e.started(key).assert_runs();
    }

    #[tokio::test]
    async fn pinned_record_override_during_worker_lookup() {
        override_held(MemberRole::Worker, "pick-up", true, true);
    }

    #[tokio::test]
    async fn pinned_record_override_during_lead_lookup() {
        override_held(MemberRole::Lead, "branch-off", true, true);
    }

    #[tokio::test]
    async fn pinned_record_override_before_lookup() {
        override_held(MemberRole::Worker, "branch-off", true, false);
    }

    #[tokio::test]
    async fn pinned_record_override_without_a_prior_name() {
        override_held(MemberRole::Worker, "branch-off", false, false);
        override_held(MemberRole::Lead, "pick-up", false, false);
    }

    #[tokio::test]
    async fn pinned_record_ordinary_change_during_lookup_still_takes_up() {
        for role in [MemberRole::Worker, MemberRole::Lead] {
            let (e, pane, at) = due(role);
            let (rt, key) = (&e.rt, e.key);
            e.single_record(key);
            assert!(e.recover(&pane, at));
            pane.assert_ended();
            let of = Arc::clone(rt);
            e.between_looks(move || change_args(&of, key, "ordinary"));
            rt.start_for(key);
            assert!(e.looked_between());
            assert_eq!(e.member().args[0], "ordinary");
            assert_eq!(e.launches(), [same_again(&e, key)]);
            e.started(key).assert_runs();
        }
    }

    #[tokio::test]
    async fn pinned_record_still_required_if_the_live_resume_lost_its_pointer() {
        let e = Ends::new(MemberRole::Worker);
        let (pane, _) = after_one_failed_start(&e);
        let at = e.lose(&pane);
        let (rt, key) = (&e.rt, e.key);
        assert!(e.live(key, |live| live.took_up.is_some()));
        change_conversation(rt, key, None);
        assert!(e.recover(&pane, at));
        pane.assert_ended();
        let before = Snapshot::of(rt, key);
        e.passes();
        assert_eq!(Snapshot::of(rt, key), before);
        assert_eq!((e.launches().len(), e.shown(key)), (2, FAILED));
    }

    #[tokio::test]
    async fn pinned_record_cannot_fall_back_to_an_earlier_task() {
        let (e, pane, at) = due(MemberRole::Worker);
        let (rt, key) = (&e.rt, e.key);
        let ledger = rt.board.ledger();
        let earlier = ledger.task_add(e.project.id, "Earlier", "Decide.", 1).unwrap();
        ledger.task_set_continue_from(key.task.unwrap(), Some(earlier.id)).unwrap();
        ledger
            .earlier_conversation_add(
                e.seat,
                &cf_ledger::EarlierConversation {
                    harness: "stand".into(),
                    name: Some("earlier".to_owned()),
                    model: None,
                    effort: None,
                    began_at_ms: Some(1),
                    ended_at_ms: 2,
                    cut: false,
                    task_id: Some(earlier.id),
                },
            )
            .unwrap();
        assert!(e.recover(&pane, at));
        pane.assert_ended();
        change_conversation(rt, key, None);
        let before = Snapshot::of(rt, key);
        e.passes();
        assert_eq!(Snapshot::of(rt, key), before);
        assert_eq!((e.launches().len(), e.shown(key)), (0, FAILED));
        // The person's ordinary Start may still choose the --after record.
        assert_eq!(e.start().unwrap(), None);
        assert_eq!(e.launches()[0].takes_up.as_deref(), Some("earlier"));
        e.started(key).assert_runs();
    }

    #[tokio::test]
    async fn pinned_record_and_unnamed_recovery_observed() {
        for named in [true, false] {
            let (e, pane, at) = due(MemberRole::Worker);
            let (rt, key) = (&e.rt, e.key);
            if named {
                std::fs::write(e.record_path(key), "original decision").unwrap();
                assert_eq!(rt.check_conversation_off_turn(key), Some((e.conversation(key), true)));
            } else {
                change_conversation(rt, key, None);
            }
            assert!(e.recover(&pane, at));
            pane.assert_ended();
            e.passes();
            let expected =
                Launched { task: key.task.map(|id| id.to_string()), takes_up: named.then(|| e.conversation(key)) };
            assert_eq!(e.launches(), [expected]);
            let restarted = e.started(key);
            restarted.assert_runs();
            if named {
                // A failed resume before idle normally retires the name and retries as New.
                std::fs::remove_file(e.record_path(key)).unwrap();
                exits(&e, &restarted).await;
                e.passes();
                assert_eq!(e.shown(key), FAILED);
                assert_eq!(e.launches().len(), 1);
                assert_eq!(Snapshot::of(rt, key).conversation, Some(("stand".into(), e.conversation(key))));
                assert!(!e.slot(key, |slot| slot.start_as_new));
            }
        }
    }

    /// The one start does not come up, or is over before it reaches the board: the person's from
    /// then, with nothing tried again, counted or moved. Their Start clears it.
    #[tokio::test]
    async fn failed_relaunch_does_not_loop() {
        for (ended_early, idle) in [(false, false), (true, false), (true, true)] {
            let (e, pane, at) = due(MemberRole::Worker);
            let (rt, key) = (&e.rt, e.key);
            let spare = member_on(rt, &e.project, "spare", MemberRole::Worker, "stand", None, Some(e.seat));
            let before = Snapshot::of(rt, key);
            e.not_installed(!ended_early);
            assert!(e.recover(&pane, at));
            pane.assert_ended();
            e.passes();
            if ended_early {
                let again = e.started(key);
                if idle {
                    e.live(key, |live| {
                        live.telling.status(0, Some(ProgramState::Idle));
                    });
                }
                again.handle.kill();
                e.until(|e| incident(e).is_some_and(|now| now.restart_failed.is_some())).await;
                again.assert_ended();
            }
            let failed = incident(&e).and_then(|now| now.restart_failed).unwrap();
            assert_eq!(failed.contains("before it reached the board"), ended_early, "{failed}");
            if ended_early {
                assert_eq!(failed, "the restarted terminal ended before it reached the board");
                // Before the prompt the host keeps its more specific startup failure.
                let held = rt.member_view(&e.member(), Viewer::Person).unwrap().held.unwrap();
                assert!(held.contains(if idle { failed } else { ENDED_AS_IT_STARTED }), "{held}");
            }
            e.queue(key, "Later.");
            e.passes();
            rt.start_as_new(key);
            assert!(e.call(BoardCall::ProjectResume).is_ok());
            e.passes();
            assert_eq!((e.launches(), e.shown(key)), (vec![same_again(&e, key)], FAILED));
            promises_no_start(&e);
            let after = Snapshot::of(rt, key);
            assert_eq!(
                (after.failed_starts, after.pane(key), after.conversation.as_ref()),
                (0, None, before.conversation.as_ref())
            );
            assert_eq!(after.task, before.task);
            assert!(rt.board.ledger().open_tasks_of(spare.id).unwrap().is_empty());
            assert!(rt.board.ledger().pending_handoff_get(key.task.unwrap()).unwrap().is_none());

            e.not_installed(false);
            assert_eq!(e.start().unwrap(), None);
            assert_eq!((e.launches().len(), incident(&e)), (2, None));
            e.started(key).assert_runs();
        }
    }

    /// A terminal of `e`'s seat started by the board, its start before it having failed, and its
    /// backup.
    fn after_one_failed_start(e: &Ends) -> (ControlledPane, i64) {
        let (rt, key) = (&e.rt, e.key);
        let spare = member_on(rt, &e.project, "spare", MemberRole::Worker, "stand", None, Some(e.seat)).id;
        rt.board.ledger().conversation_set(e.seat, key.task, "stand", &e.conversation(key), 1).unwrap();
        e.queue(key, "First.");
        e.queue(key, "Second.");
        e.not_installed(true);
        rt.start_for(key);
        e.not_installed(false);
        rt.start_for(key);
        assert_eq!((e.launches().len(), e.slot(key, |slot| slot.failed_starts)), (2, 1));
        e.live(key, |live| {
            live.telling.status(0, Some(ProgramState::Idle));
        });
        (e.started(key), spare)
    }

    /// `pane`'s program ends by itself, at the end of its input.
    async fn exits(e: &Ends, pane: &ControlledPane) {
        pane.handle.write_input(b"\x04").unwrap();
        e.until(|e| e.slot(pane.key, |slot| slot.live.is_none())).await;
        pane.assert_ended();
    }

    /// The one started again reaches the board and is over before it read: that is no proof that
    /// its link works, so its incident is open still and its one start is spent. Its exit is
    /// counted for nothing, also where one start had failed before, and moves nothing: its task
    /// stays its own, with all it is to read. The person is told where to look, of that terminal
    /// alone, and their Start clears it.
    #[tokio::test]
    async fn a_restart_over_before_it_read_is_the_persons_observed() {
        for (lost_first, idle) in [(false, false), (false, true), (true, false), (true, true)] {
            let case = format!("its link lost first: {lost_first}, at its prompt: {idle}");
            let e = Ends::new(MemberRole::Worker);
            let (rt, key, sibling) = (&e.rt, e.key, e.task());
            let ledger = rt.board.ledger();
            let other = e.pane(sibling);
            e.connect(&other);
            let (pane, spare) = after_one_failed_start(&e);
            let at = e.lose(&pane);
            assert_eq!(e.shown(key), WHEN_SAFE);
            let before = Snapshot::of(rt, key);
            assert!(e.recover(&pane, at));
            pane.assert_ended();
            e.passes();
            let again = e.started(key);
            if idle {
                e.live(key, |live| {
                    live.telling.status(0, Some(ProgramState::Idle));
                });
            }
            let (scope, conn) = e.connect(&again);
            assert_eq!(e.live(key, |live| live.link.as_ref().unwrap().state), LinkState::Ready);
            if lost_first {
                conn.close();
                rt.member_closed(&scope);
            }
            exits(&e, &again).await;
            e.passes();
            let spares = ledger.open_tasks_of(spare).unwrap().len();
            let after = Snapshot::of(rt, key);
            assert_eq!(
                (after.failed_starts, after.task.as_ref(), spares, e.launches().len()),
                (1, before.task.as_ref(), 0, 3),
                "{case}"
            );
            assert_kept(&before, &after);

            // Nor does a Resume start it, though it forgets what was counted, as any call of the
            // person's does.
            for _ in 0..2 {
                assert!(e.call(BoardCall::ProjectResume).is_ok());
                e.passes();
            }
            let after = Snapshot::of(rt, key);
            assert_eq!(after.pane(key), None, "{case}");
            assert_kept(&Snapshot { failed_starts: 0, ..before }, &after);
            assert_eq!(e.launches().len(), 3, "{case}");
            assert_eq!(e.launches()[2], same_again(&e, key), "{case}");
            assert!(ledger.open_tasks_of(spare).unwrap().is_empty(), "{case}");
            assert!(ledger.pending_handoff_get(key.task.unwrap()).unwrap().is_none(), "{case}");
            let told = told(&e);
            assert!(told.len() == 1 && told[0].contains("lost its board connection"), "{case}: {told:?}");
            assert!(ledger.unread_for_person(e.project.id).unwrap().is_empty(), "{case}");

            assert_eq!((e.shown(key), e.shown(sibling)), (FAILED, None), "{case}");
            let why = incident(&e).and_then(|now| now.restart_failed).unwrap();
            assert!(why.contains("reached the board") && !why.contains("before it reached"), "{case}: {why}");
            assert_eq!(why, "the restarted terminal reached the board, then ended without reading its inbox");
            promises_no_start(&e);
            let terminals = rt.member_view(&e.member(), Viewer::Person).unwrap().terminals;
            let held = |of: PaneKey| {
                let task = of.task.map(cf_proto::board::task_label);
                terminals.iter().find(|shown| shown.task == task).unwrap().held.clone()
            };
            let look = format!("cf4 screen seat {}", cf_proto::board::task_label(key.task.unwrap()));
            let said = held(key).unwrap();
            assert!(said.contains(why) && said.contains(&look), "{case}: {said}");
            assert!(held(sibling).is_none_or(|said| !said.contains("restart")), "{case}");
            other.assert_runs();

            assert_eq!(e.start().unwrap(), None, "{case}");
            assert_eq!((incident(&e), e.slot(key, |slot| slot.failed_starts)), (None, 0), "{case}");
            assert_eq!(e.launches()[3..], [same_again(&e, key)], "{case}");
            e.started(key).assert_runs();
        }
    }

    /// What a spent start does not change: an exit after a fresh read closed its incident, one
    /// with no incident at all, and a provider's own refusal are each taken as ever.
    #[tokio::test]
    async fn only_a_spent_restart_is_not_counted_observed() {
        // Read afresh, over its proven link: the incident is over, and what was counted is too.
        let e = Ends::new(MemberRole::Worker);
        let (rt, key) = (&e.rt, e.key);
        let (pane, spare) = after_one_failed_start(&e);
        let at = e.lose(&pane);
        assert!(e.recover(&pane, at));
        pane.assert_ended();
        e.passes();
        let again = e.started(key);
        e.live(key, |live| {
            live.telling.status(0, Some(ProgramState::Idle));
        });
        let (scope, _conn) = e.connect(&again);
        let unread = Snapshot::of(rt, key).unread;
        let read = rt.handle_member(&scope, Some(&again.pass), None, None, Some("read"), BoardCall::Inbox).unwrap();
        assert!(matches!(read, BoardReply::Inbox { again: false, .. }), "{read:?}");
        assert_eq!((incident(&e), Snapshot::of(rt, key).unread), (None, unread[1..].to_vec()));
        exits(&e, &again).await;
        assert_eq!((incident(&e), e.slot(key, |slot| slot.failed_starts)), (None, 0));
        e.passes();
        assert_eq!(e.launches()[2..], [same_again(&e, key), same_again(&e, key)], "started for what is left to read");
        assert!(rt.board.ledger().open_tasks_of(spare).unwrap().is_empty());

        // With no board link, its read alone is what it has: one that read is over as any other.
        let e = Ends::new(MemberRole::Worker);
        let pane = e.pane(e.key);
        e.live(e.key, |live| (live.link, live.has_read) = (None, true));
        let spent = LinkIncident {
            noticed: true,
            relaunched: true,
            ..LinkIncident::new(text::BoardLinkNotice::Lost, NOW_EPOCH)
        };
        e.slot(e.key, |slot| (slot.link_incident, slot.failed_starts) = (Some(spent), 1));
        e.rt.panes.kill(&pane.id);
        pane.assert_ended();
        e.rt.pane_ended(e.key, &pane.id);
        assert_eq!((incident(&e), e.slot(e.key, |slot| slot.failed_starts)), (Some(spent), 0));

        // Never lost: its second start over with nothing read is the last one, and its task moves.
        let e = Ends::new(MemberRole::Worker);
        let (pane, spare) = after_one_failed_start(&e);
        e.connect(&pane);
        exits(&e, &pane).await;
        assert_eq!(e.slot(e.key, |slot| slot.link_incident), None);
        let moved = |e: &Ends, spare: i64| {
            let open = e.rt.board.ledger().open_tasks_of(spare).unwrap();
            open.iter().any(|task| Some(task.id) == e.key.task)
        };
        e.until(|e| moved(e, spare)).await;

        // Refused by its provider while it is the one started again.
        let e = Ends::new(MemberRole::Worker);
        let (pane, spare) = after_one_failed_start(&e);
        let at = e.lose(&pane);
        assert!(e.recover(&pane, at));
        e.passes();
        let again = e.started(e.key);
        e.connect(&again);
        let outcome = e.rt.moved_to_backup_for(e.key, "quota", Some(&again.id), None);
        assert!(matches!(outcome, FailoverOutcome::Moved), "{outcome:?}");
        again.assert_ended();
        assert!(moved(&e, spare));
    }

    /// When the board looks next, if it does with nothing else to wake it: how long from now.
    fn wakes_in(rt: &BoardRuntime) -> Option<Duration> {
        let base = Instant::now();
        rt.next_delivery_deadline(rt.uptime_ms(), base).map(|at| at.saturating_duration_since(base))
    }

    /// One to read, its loss having stood its time long ago, and its member resting until
    /// `until`: nothing waits in line, and no spent quota's error is waited for.
    fn rests(e: &Ends, until: u64) -> ControlledPane {
        let ledger = e.rt.board.ledger();
        e.queue(e.key, "First.");
        e.queue(e.key, "Second.");
        let (pane, _) = e.lost(e.key);
        e.live(e.key, |live| live.link.as_mut().unwrap().lost_at = Some(UptimeMs::from_raw(1)));
        assert_eq!((e.shown(e.key), wakes_in(&e.rt)), (WHEN_SAFE, None));
        ledger.member_cooldown_set(e.seat, until, "by hand").unwrap();
        assert!(ledger.tasks(e.project.id).unwrap().iter().all(|task| task.state != cf_proto::TaskState::Lined));
        assert_eq!(e.rt.board.next_cooldown_expiry().unwrap(), None);
        assert_eq!(e.live(e.key, |live| live.quota_error_until_ms), None);
        pane
    }

    /// Its member's rest alone is in the way: the board looks again as that rest ends, by itself,
    /// and no sooner, and then ends and starts it, once. Never for the rest of another member,
    /// nor once its one start is spent.
    #[tokio::test]
    async fn a_rest_that_ends_lets_its_restart_go() {
        const REST: u64 = 60_000;
        for (made_longer, again_after) in [(false, false), (true, false), (false, true)] {
            let case = format!("made longer: {made_longer}, resting again after it was ended: {again_after}");
            let clock = Arc::new(ManualClock::at(NOW));
            let e = Ends::by_clock(MemberRole::Worker, Arc::clone(&clock));
            let (rt, key) = (&e.rt, e.key);
            let ledger = rt.board.ledger();
            let spare = member_on(rt, &e.project, "spare", MemberRole::Worker, "stand", None, Some(e.seat)).id;
            let pane = rests(&e, NOW + REST);
            for other in [spare, e.owner] {
                ledger.member_cooldown_set(other, NOW + 1_000, "theirs").unwrap();
            }
            let before = Snapshot::of(rt, key);
            let in_about = |ms: u64, when: &str| {
                let wait = wakes_in(rt).unwrap_or_else(|| panic!("{case}: {when}: nothing wakes it"));
                let least = Duration::from_millis(ms);
                assert!(wait >= least && wait < least + Duration::from_secs(5), "{case}: {when}: {wait:?}");
            };
            let rests_still = |when: &str| {
                e.passes();
                assert_eq!((Snapshot::of(rt, key), e.shown(key)), (before.clone(), INSPECT), "{case}: {when}");
                pane.assert_runs();
                assert!(e.launches().is_empty(), "{case}: {when}");
            };
            rests_still("as it begins");
            in_about(REST, "as it begins");
            clock.advance(REST - 1);
            rests_still("just before its end");
            in_about(1, "just before its end");
            if made_longer {
                ledger.member_cooldown_set(e.seat, NOW + 2 * REST, "by hand").unwrap();
                clock.advance(1);
                rests_still("made longer");
                in_about(REST, "made longer");
                clock.advance(REST - 1);
                rests_still("just before its later end");
            }
            // Over between a pass that still found it and the look at when the next one is.
            clock.advance(1);
            in_about(0, "over");

            rt.deliver();
            assert!(e.slot(key, |slot| slot.live.is_none()), "{case}: taken by that pass");
            e.until(|e| e.slot(key, |slot| slot.link_start_owed)).await;
            pane.assert_ended();
            if again_after {
                ledger.member_cooldown_set(e.seat, NOW + 3 * REST, "by hand").unwrap();
                e.passes();
                assert_eq!(wakes_in(rt), None, "{case}");
                clock.advance(3 * REST);
                e.passes();
                assert_eq!((e.launches(), e.shown(key), wakes_in(rt)), (vec![], INSPECT, None), "{case}");
                continue;
            }
            e.passes();
            e.passes();
            assert_eq!(e.launches(), [same_again(&e, key)], "{case}");
            assert_kept(&before, &Snapshot::of(rt, key));
            assert!(ledger.open_tasks_of(spare).unwrap().is_empty(), "{case}");
            e.started(key).assert_runs();
        }
    }

    /// Keep the clock still through setup and until a pass actually records the rest.
    /// From then on real time elapses, with no external wake or input to the host loop.
    #[tokio::test]
    async fn the_loop_wakes_by_itself_as_a_rest_ends_observed() {
        use std::sync::{OnceLock, Weak};

        #[derive(Default, Debug)]
        struct RestClock {
            watch: OnceLock<(Weak<BoardRuntime>, PaneKey)>,
            began: OnceLock<Instant>,
        }
        impl cf_base::time::Clock for RestClock {
            fn now_ms(&self) -> u64 {
                if self.began.get().is_none() {
                    if let Some((rt, key)) = self.watch.get() {
                        // The clock may also be read under the slots lock. Never wait for it.
                        let rest = rt.upgrade().and_then(|rt| rt.terminals.try_lock().ok()?.get(key)?.link_rest_until);
                        if rest.is_some() {
                            self.began.get_or_init(Instant::now);
                        }
                    }
                }
                NOW + self.began.get().map_or(0, |at| u64::try_from(at.elapsed().as_millis()).unwrap())
            }
        }
        let clock = Arc::new(RestClock::default());
        let e = Ends::by_clock(MemberRole::Worker, Arc::clone(&clock));
        let (rt, key) = (&e.rt, e.key);
        let until = NOW + 1_500;
        let pane = rests(&e, until);
        let before = Snapshot::of(rt, key);
        assert_eq!(e.slot(key, |slot| slot.link_rest_until), None);
        clock.watch.set((Arc::downgrade(rt), key)).unwrap();
        // Consume any permit left over from setup before running the loop.
        rt.wake.notify_one();
        rt.wake.notified().await;
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let looping = tokio::spawn(Arc::clone(rt).run(stopped));
        tokio::time::timeout(PATIENCE, e.stand.launched.notified()).await.expect("nothing woke it");
        // Shutdown joins the pass that called launch, including installation under the turn.
        stop.send(true).unwrap();
        tokio::time::timeout(PATIENCE, looping).await.unwrap().unwrap();
        assert!(clock.began.get().is_some(), "no pass found the rest");
        let revoked = rt.board.ledger().run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms;
        assert!(revoked.is_some_and(|at| at >= until), "{revoked:?} {until}");
        pane.assert_ended();
        assert_eq!(e.launches(), [same_again(&e, key)]);
        assert_kept(&before, &Snapshot::of(rt, key));
        e.started(key).assert_runs();
    }

    /// Its link comes back before it is taken: it goes on as it is.
    #[tokio::test]
    async fn rebind_cancels_relaunch() {
        let (e, pane, at) = due(MemberRole::Worker);
        assert_eq!(e.rt.lost_links_due(at).len(), 1);
        e.connect(&pane);
        assert!(!e.recover(&pane, at), "found due before it came back");
        assert!(e.rt.lost_links_due(at).is_empty());
        pane.assert_runs();
        assert_eq!((e.shown(e.key), Snapshot::of(&e.rt, e.key).stop_guard), (None, None));
        assert!(incident(&e).is_none_or(|now| !now.relaunched));
        e.passes();
        assert!(e.launches().is_empty());
        pane.assert_runs();
    }

    /// The person away from it long enough is the last thing it waits for: the board looks again
    /// then, and not before, with no other event to wake it. Once its one start is spent, never.
    #[tokio::test]
    async fn a_lost_link_is_looked_at_again_once_the_person_left_it() {
        let (e, pane, at) = due(MemberRole::Worker);
        let wakes = |now: UptimeMs| {
            let base = Instant::now();
            let next = e.rt.next_delivery_deadline(now, base)?;
            Some(now.as_u64() + u64::try_from(next.duration_since(base).as_millis()).unwrap())
        };
        assert_eq!(wakes(at), None, "nothing is in its way");
        let typed = at.as_u64() - 1;
        e.live(e.key, |live| {
            live.telling.keys(typed, b"a");
            live.telling.keys(typed, b"\x7f");
        });
        let left = typed + cf_engine::telling::PERSON_QUIET_MS;
        assert!(!e.recover(&pane, at) && !e.recover(&pane, UptimeMs::from_raw(left - 1)));
        assert_eq!(wakes(at), Some(left));
        e.slot(e.key, |slot| slot.link_incident.as_mut().unwrap().relaunched = true);
        assert_eq!(wakes(at), None);
        e.slot(e.key, |slot| slot.link_incident.as_mut().unwrap().relaunched = false);
        assert!(e.recover(&pane, UptimeMs::from_raw(left)));
        pane.assert_ended();
    }

    /// The person closes its pane just as it is taken: nothing of it is left to end, and what
    /// was seen of its end is its evidence all the same, whichever of the two is first.
    #[tokio::test]
    async fn a_pane_closed_meanwhile_is_confirmed_observed() {
        for followed in [false, true] {
            let (e, pane, at) = due(MemberRole::Worker);
            let (rt, key) = (&e.rt, e.key);
            let taken = rt.take_lost_link(key, &pane.id, pane.run_gen, at).unwrap();
            rt.panes.kill(&pane.id);
            if followed {
                // As whoever follows a terminal does once it is gone.
                assert!(rt.end_leftovers(&pane.handle));
                assert_eq!(rt.start_blocked(key), None);
            }
            rt.end_lost_link(&taken);
            pane.assert_ended();
            assert_eq!(rt.start_blocked(key), None, "{followed}");
            e.passes();
            assert_eq!(e.launches(), [same_again(&e, key)]);
        }
    }

    /// A slot can still claim to be live after its program was ended behind its back.
    /// Check the child and its registration, then actually use the terminal and grant.
    fn survives(e: &Ends, pane: &ControlledPane, cleanup: impl FnOnce()) {
        let (rt, key) = (&e.rt, pane.key);
        let gate = rt.input_owner.gate(&pane.id);
        let check = || {
            assert!(pane.handle.snapshot().alive, "the running terminal was reaped");
            assert_eq!(rt.pane_program(&pane.id), pane.handle.program(), "program still registered");
            assert!(Arc::ptr_eq(&rt.panes.get(&pane.id).unwrap(), &pane.handle));
            assert!(Arc::ptr_eq(&rt.input_owner.gate(&pane.id), &gate));
            let grant = rt.board.ledger().run_grant_lookup(&pane.pass).unwrap().unwrap();
            assert_eq!(
                (grant.member_id, grant.task_id, grant.run_gen, grant.revoked_at_ms),
                (key.member, key.task, pane.run_gen, None)
            );
            let state = e.slot(key, |slot| {
                let live = slot.live.as_ref().unwrap();
                (
                    slot.link_incident,
                    slot.link_start_owed,
                    slot.told_kind,
                    slot.newest_seen,
                    live.first,
                    live.telling.clone(),
                )
            });
            (Snapshot::of(rt, key), state, e.launches(), notices(e))
        };
        let before = check();
        cleanup();
        assert_eq!(check(), before);
        e.connect(pane);
        rt.write_person_input(&pane.id, b"still running").unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn leftover_cleanup_keeps_a_program_registered_before_its_rows() {
        use crate::board::recovery::selection;
        use cf_ledger::{Closed, SeenProcess};
        use cf_process::identity;

        let e = Ends::new(MemberRole::Worker);
        let pane = e.pane(e.key);
        let rt = e.rt.clone();
        let member = e.seat;
        let leader = identity::of(pane.handle.program().unwrap().pid).unwrap();
        rt.programs().known.iter_mut().find(|p| p.pane_id == pane.id).unwrap().identity = Some(leader);
        let prior = identity::Identity { unique: u64::MAX, ..leader };
        let legacy = identity::Identity { unique: u64::MAX - 1, ..leader };
        let child = identity::Identity { unique: u64::MAX - 2, ..leader };
        let selected = selection::observe(
            move || {
                // The live leader was in the programs snapshot. Its ledger write
                // arrives later, along with a descendant and two older rows.
                for (its, terminal) in
                    [(leader, leader.unique), (child, leader.unique), (legacy, 0), (prior, prior.unique)]
                {
                    let row = SeenProcess {
                        boot: rt.identities.as_ref().unwrap().boot.clone(),
                        pid: its.pid,
                        unique: its.unique,
                        version: its.version,
                        closed: Closed::No,
                        terminal,
                    };
                    rt.board.ledger().member_process_seen(member, &row).unwrap();
                }
                vec![leader, child, legacy, prior]
            },
            || {
                assert!(e.rt.see_to_what_was_left(member).is_none());
            },
        );
        assert_eq!(selected, [prior]);
        pane.assert_runs();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    /// The detached tree is already confirmed. Pause the automatic start's separate
    /// leftover check after it lists programs, then let a real MemberStart publish.
    fn public_start_during_leftover_cleanup(with_sibling: bool) {
        use crate::board::recovery::selection;
        use std::sync::mpsc::channel;

        let (e, old, at) = due(MemberRole::Worker);
        let (rt, key) = (&e.rt, e.key);
        let ledger = rt.board.ledger();
        let target = if with_sibling {
            let sibling = e.task();
            ledger.conversation_set(e.seat, sibling.task, "stand", &e.conversation(sibling), 1).unwrap();
            e.queue(sibling, "Its own.");
            sibling
        } else {
            key
        };
        let before = Snapshot::of(rt, key);
        let taken = rt.take_lost_link(key, &old.id, old.run_gen, at).unwrap();
        rt.end_lost_link(&taken);
        old.assert_ended();
        assert!(rt.start_blocked(key).is_none());
        assert!(ledger.run_grant_lookup(&old.pass).unwrap().unwrap().revoked_at_ms.is_some());

        std::thread::scope(|scope| {
            let (paused, ready) = channel();
            let (resume, published) = channel();
            let automatic = scope.spawn(move || {
                selection::observe(
                    move || {
                        paused.send(()).unwrap();
                        published.recv_timeout(PATIENCE).unwrap()
                    },
                    || rt.start_for(key),
                )
            });
            ready.recv_timeout(PATIENCE).unwrap();
            assert!(rt.turn.try_lock().is_ok());
            assert_eq!(e.start().unwrap(), None);
            let fresh = e.started(target);
            let identity = rt.programs().known.iter().find(|p| p.pane_id == fresh.id).unwrap().identity.unwrap();
            assert!(ledger.member_processes(e.seat).unwrap().iter().any(|row| {
                row.terminal == identity.unique && row.unique == identity.unique && row.closed == cf_ledger::Closed::No
            }));
            survives(&e, &fresh, || {
                resume.send(vec![identity]).unwrap();
                assert!(automatic.join().unwrap().is_empty(), "fresh terminal selected for termination");
            });
            fresh.assert_runs();
        });
        let after = Snapshot::of(rt, key);
        assert_kept(&before, &after);
        assert_eq!(after.stop_guard, None);
        assert_eq!(e.launches().len(), if with_sibling { 2 } else { 1 });
        e.started(key).assert_runs();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn leftover_cleanup_spares_public_replacement() {
        public_start_during_leftover_cleanup(false);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn leftover_cleanup_spares_public_sibling() {
        public_start_during_leftover_cleanup(true);
    }

    fn replacement_before_cleanup(person: bool) {
        let (e, old, at) = due(MemberRole::Worker);
        let (rt, key) = (&e.rt, e.key);
        e.queue(key, "Second.");
        let before = Snapshot::of(rt, key);
        let taken = rt.take_lost_link(key, &old.id, old.run_gen, at).unwrap();
        if person {
            assert!(e.stop());
            assert!(e.member().stopped);
        } else {
            assert!(rt.panes.kill(&old.id));
            assert!(rt.end_leftovers(&old.handle));
        }
        old.assert_ended();
        assert!(rt.start_blocked(key).is_none());
        e.passes();
        if person {
            assert!(e.launches().is_empty());
            assert_eq!(e.start().unwrap(), None);
        }
        let new = e.started(key);
        assert_ne!(old.run_gen, new.run_gen);
        assert!(rt.board.ledger().run_grant_lookup(&old.pass).unwrap().unwrap().revoked_at_ms.is_some());
        assert_kept(&before, &Snapshot::of(rt, key));
        survives(&e, &new, || rt.end_lost_link(&taken));
        assert!(rt.panes.get(&old.id).is_none() && rt.pane_program(&old.id).is_none());
        e.passes();
        assert_eq!(e.launches(), [same_again(&e, key)]);
        new.assert_runs();
    }

    #[tokio::test]
    async fn delayed_cleanup_after_automatic_start_observed() {
        replacement_before_cleanup(false);
    }

    #[tokio::test]
    async fn delayed_cleanup_after_person_start_observed() {
        replacement_before_cleanup(true);
    }

    #[tokio::test]
    async fn delayed_cleanup_during_sibling_start_observed() {
        let (e, old, at) = due(MemberRole::Worker);
        let (rt, key, sibling) = (&e.rt, e.key, e.task());
        let ledger = rt.board.ledger();
        ledger.conversation_set(e.seat, sibling.task, "stand", &e.conversation(sibling), 1).unwrap();
        let read = e.queue(sibling, "Its own.");
        let taken = rt.take_lost_link(key, &old.id, old.run_gen, at).unwrap();
        std::thread::scope(|scope| {
            // Hold the existing test-only stop-result boundary. Only this cleanup asks
            // the old child to exit. Its exit puts us after any initial sibling snapshot,
            // and the result cannot be acted on until the new sibling is running.
            let pause = rt.unconfirmed_ends.lock().unwrap();
            let ending = scope.spawn(|| rt.end_lost_link(&taken));
            old.wait_reaped();
            rt.start_for(sibling);
            let new = e.started(sibling);
            ledger.turn_began(e.seat, NOW).unwrap();
            ledger.turn_read(e.seat, read).unwrap();
            assert_eq!(Snapshot::of(rt, sibling).marker, Some((NOW, Some(read), 0)));
            survives(&e, &new, || {
                drop(pause);
                ending.join().unwrap();
            });
        });
        old.assert_ended();
        assert!(rt.start_blocked(key).is_none() && rt.pane_program(&old.id).is_none());
        assert_eq!(e.launches(), [same_again(&e, sibling)]);
    }

    #[tokio::test]
    async fn delayed_cleanup_during_newer_guard_observed() {
        let (e, old, at) = due(MemberRole::Worker);
        let (rt, key) = (&e.rt, e.key);
        let earlier = rt.take_lost_link(key, &old.id, old.run_gen, at).unwrap();
        rt.end_lost_link(&earlier);
        old.assert_ended();
        e.passes();
        let new = e.started(key);
        e.slot(key, |slot| slot.link_incident = None);
        e.live(key, |live| {
            live.telling.status(0, Some(ProgramState::Idle));
        });
        let at = e.lose(&new);
        let taken = rt.take_lost_link(key, &new.id, new.run_gen, at).unwrap();
        let held = Snapshot::of(rt, key);
        assert_eq!(held.stop_guard, Some((new.id.clone(), new.run_gen, false)));
        rt.end_lost_link(&earlier);
        assert!(new.handle.snapshot().alive, "the newly guarded terminal was reaped");
        assert_eq!(Snapshot::of(rt, key), held);
        assert_eq!(rt.pane_program(&new.id), new.handle.program());
        rt.end_lost_link(&taken);
        new.assert_ended();
        assert!(rt.start_blocked(key).is_none());
    }

    #[tokio::test]
    async fn delayed_cleanup_leaves_sibling_guard_injected() {
        let e = Ends::new(MemberRole::Worker);
        let (rt, key, sibling) = (&e.rt, e.key, e.task());
        e.queue(sibling, "Its own.");
        let (other, at) = e.lost(sibling);
        let gate = rt.input_owner.gate(&other.id);
        inject_unconfirmed(rt, &other.id, other.run_gen);
        assert!(e.recover(&other, at));
        other.assert_ended();
        e.queue(key, "First.");
        let (old, at) = e.lost(key);
        let taken = rt.take_lost_link(key, &old.id, old.run_gen, at).unwrap();
        let held = Snapshot::of(rt, sibling);
        assert_eq!(held.stop_guard, Some((other.id.clone(), other.run_gen, true)));
        rt.end_lost_link(&taken);
        old.assert_ended();
        assert_eq!(Snapshot::of(rt, sibling), held);
        assert_eq!(rt.pane_program(&other.id), other.handle.program());
        assert!(Arc::ptr_eq(&rt.input_owner.gate(&other.id), &gate));
        assert!(rt.end_leftovers(&other.handle));
        assert!(rt.start_blocked(sibling).is_none());
    }

    /// The registry entry is gone. The retained pane must give a positive tree
    /// result before we can inject a failure, and it remains for the next attempt.
    #[tokio::test]
    async fn delayed_cleanup_without_handle_injected() {
        let (e, old, at) = due(MemberRole::Worker);
        let (rt, key) = (&e.rt, e.key);
        let gate = rt.input_owner.gate(&old.id);
        let taken = rt.take_lost_link(key, &old.id, old.run_gen, at).unwrap();
        assert_eq!(rt.panes.kill_and_wait(&old.id), Some(true));
        old.assert_ended();
        inject_unconfirmed(rt, &old.id, old.run_gen);
        rt.end_lost_link(&taken);
        rt.seen_ended(&old.id);
        e.passes();
        assert_eq!(e.shown(key), UNCONFIRMED);
        assert!(e.launches().is_empty());
        assert_eq!(rt.pane_program(&old.id), old.handle.program());
        assert!(Arc::ptr_eq(&rt.input_owner.gate(&old.id), &gate));
        rt.end_lost_link(&taken);
        assert!(rt.start_blocked(key).is_none() && rt.pane_program(&old.id).is_none());
        assert_eq!(Arc::strong_count(&gate), 1);
        e.passes();
        assert_eq!(e.launches(), [same_again(&e, key)]);
    }

    #[tokio::test]
    async fn delayed_cleanup_without_stop_evidence_observed() {
        let (e, old, at) = due(MemberRole::Worker);
        let (rt, key) = (&e.rt, e.key);
        let taken = rt.take_lost_link(key, &old.id, old.run_gen, at).unwrap();
        assert_eq!(rt.panes.kill_and_wait(&old.id), Some(true));
        old.assert_ended();
        // Simulate missing evidence, first with a known root, then without it.
        e.slot(key, |slot| slot.guarded_tree = None);
        rt.end_lost_link(&taken);
        rt.seen_ended(&old.id);
        assert_eq!(e.shown(key), UNCONFIRMED);
        assert!(rt.pane_program(&old.id).is_some());
        rt.forget_program(&old.id);
        rt.end_lost_link(&taken);
        e.passes();
        assert_eq!(e.shown(key), UNCONFIRMED);
        assert!(e.launches().is_empty());
        assert!(rt.end_leftovers(&old.handle));
        e.passes();
        assert_eq!(e.launches(), [same_again(&e, key)]);
    }

    /// Delay only publication of the real full-tree result, modelling the interval
    /// after the leader exits while a descendant's end is still being checked.
    /// Both processes have actually ended by the time the assertions run.
    async fn pending_tree_result(close_first: bool, person: bool) {
        let e = Ends::new(MemberRole::Worker);
        let (rt, key) = (&e.rt, e.key);
        e.queue(key, "First.");
        e.queue(key, "Second.");
        let (old, child) = e.tree(key).await;
        let at = e.lose(&old);
        let gate = rt.input_owner.gate(&old.id);
        let taken = rt.take_lost_link(key, &old.id, old.run_gen, at).unwrap();
        let watcher_first = close_first && person;
        if close_first {
            assert!(rt.panes.kill(&old.id));
            if watcher_first {
                // The registry has let go. Nobody has consumed the first wait yet.
                assert!(!e.stop());
                assert!(rt.start_blocked(key).is_some());
            }
        }
        std::thread::scope(|scope| {
            let (ready, pending) = std::sync::mpsc::channel();
            let (release, resume) = std::sync::mpsc::channel();
            let job = &taken;
            let handle = &old.handle;
            let ending = scope.spawn(move || {
                teardown::with_delayed_result(ready, resume, || {
                    if watcher_first {
                        assert!(rt.end_leftovers(handle));
                    } else {
                        rt.end_lost_link(job);
                    }
                });
            });
            pending.recv_timeout(PATIENCE).unwrap();
            assert!(rt.panes.get(&old.id).is_none());
            assert!(old.handle.wait_ended());
            old.assert_ended();
            assert_ne!(cf_process::tree::known(child.pid).as_ref(), Some(&child));
            let before = Snapshot::of(rt, key);
            assert!(before.stop_guard.is_some());
            if person {
                assert!(!e.stop(), "the full result is outstanding");
                assert!(e.member().stopped);
            } else {
                // A sweep on another terminal cannot confirm this one's tree.
                rt.end_pane(PaneKey::own(e.seat));
            }
            assert_eq!(Snapshot::of(rt, key).stop_guard, before.stop_guard);
            rt.seen_ended(&old.id);
            assert_eq!(Snapshot::of(rt, key).stop_guard, before.stop_guard);
            assert_eq!(rt.pane_program(&old.id), old.handle.program());
            assert!(Arc::ptr_eq(&rt.input_owner.gate(&old.id), &gate));
            assert!(matches!(e.start(), Err(BoardError::Refused(_))));
            e.passes();
            assert!(e.launches().is_empty());
            // The other off-turn caller can join the same result. Neither
            // waits for the board turn until the result is available.
            let other = scope.spawn(move || {
                if watcher_first {
                    rt.end_lost_link(job);
                } else {
                    assert!(rt.end_leftovers(handle));
                }
            });
            release.send(()).unwrap();
            ending.join().unwrap();
            other.join().unwrap();
        });
        assert!(rt.start_blocked(key).is_none() && rt.pane_program(&old.id).is_none());
        assert_eq!(Arc::strong_count(&gate), 1);
        e.passes();
        if person {
            assert!(e.member().stopped && e.launches().is_empty());
            assert_eq!(e.start().unwrap(), None);
        }
        e.passes();
        assert_eq!(e.launches(), [same_again(&e, key)]);
        e.started(key).assert_runs();
    }

    #[tokio::test]
    async fn pending_tree_after_registry_close_injected() {
        pending_tree_result(true, false).await;
    }

    #[tokio::test]
    async fn pending_tree_during_person_stop_injected() {
        pending_tree_result(false, true).await;
    }

    #[tokio::test]
    async fn pending_tree_watcher_first_injected() {
        pending_tree_result(true, true).await;
    }

    /// What its owner was told, in order.
    fn told(e: &Ends) -> Vec<String> {
        let messages = e.rt.board.ledger().unread_for_member(e.owner).unwrap();
        messages.into_iter().map(|message| message.body).collect()
    }

    #[track_caller]
    fn check_unconfirmed(body: &str, name: &str, person: bool) {
        assert!(body.contains("could not confirm that a terminal stopped"), "{body}");
        assert!(body.contains(&format!("Stop affects all of {name}'s terminals.")), "{body}");
        assert!(body.to_lowercase().contains(&format!("stop {name} again")), "{body}");
        assert!(
            body.to_lowercase().contains("only after the board has confirmed that all its terminals have stopped"),
            "{body}"
        );
        if person {
            let stop = body.find(&format!("cf4 team stop {name}")).unwrap_or_else(|| panic!("{body}"));
            let start = body.find(&format!("cf4 team start {name}")).unwrap_or_else(|| panic!("{body}"));
            assert!(stop < start && !body.contains("Start it with"), "{body}");
        } else {
            assert!(body.contains("Only the user can stop") && !body.contains("cf4 "), "{body}");
            assert!(body.contains("tell the user") || body.contains("report it to @chief"), "{body}");
        }
    }

    /// The person reads the worker's task notice or the lead's seat notice on a board
    /// without a Chief. With a Chief, the same notices go there without person commands.
    fn stopped_notice(role: MemberRole, person: bool) {
        let e = Ends::new(role);
        let (rt, key) = (&e.rt, e.key);
        let ledger = rt.board.ledger();
        let chief = ledger.chief(e.project.id).unwrap().unwrap().id;
        if person {
            ledger.member_leave(chief, NOW).unwrap();
        }
        if let Some(task) = key.task {
            ledger.task_set_given_by(task, None).unwrap();
            ledger.task_set_nudged(task, true).unwrap();
            ledger.task_set_said(task, Some("kept")).unwrap();
        }
        let messages =
            || if person { ledger.unread_for_person(e.project.id) } else { ledger.unread_for_member(chief) }.unwrap();
        e.queue(key, "First.");
        e.queue(key, "Second.");
        let (pane, at) = e.lost(key);
        inject_unconfirmed(rt, &pane.id, pane.run_gen);
        assert!(e.recover(&pane, at));
        pane.assert_ended();
        rt.forget_program(&pane.id);
        assert!(!e.stop());
        assert!(e.member().stopped && rt.start_blocked(key).is_some());
        let before = Snapshot::of(rt, key);
        e.passes();
        assert!(matches!(e.start(), Err(BoardError::Refused(_))));
        e.passes();
        let after = messages();
        assert_eq!(after.len(), 2, "{after:?}");
        assert!(after[0].body.contains("lost its board connection"));
        assert_eq!((after[1].task_id, after[1].from), (key.task, Party::Board));
        let body = &after[1].body;
        let who = if person { "you stopped it" } else { "the user stopped it" };
        assert!(body.contains("has not read the last message") && body.contains(who), "{body}");
        assert_eq!(Snapshot::of(rt, key), Snapshot { told_unread: true, ..before });
        if let Some(task) = key.task {
            let row = ledger.task(task).unwrap().unwrap();
            assert!(row.told && row.nudged && row.said.as_deref() == Some("kept"));
        }
        rt.stop_guard_end(key, &pane.id, pane.run_gen, true);
        e.passes();
        assert!(e.member().stopped && e.launches().is_empty());
        assert_eq!(e.start().unwrap(), None);
        assert_eq!(e.launches(), [same_again(&e, key)]);
        assert_eq!(messages().len(), 2);
        check_unconfirmed(body, "seat", person);
    }

    #[tokio::test]
    async fn stopped_task_to_person_injected() {
        stopped_notice(MemberRole::Worker, true);
    }

    #[tokio::test]
    async fn stopped_task_to_chief_injected() {
        stopped_notice(MemberRole::Worker, false);
    }

    #[tokio::test]
    async fn stopped_seat_to_person_injected() {
        stopped_notice(MemberRole::Lead, true);
    }

    #[tokio::test]
    async fn stopped_seat_to_chief_injected() {
        stopped_notice(MemberRole::Lead, false);
    }

    #[tokio::test]
    async fn sibling_exit_while_an_end_is_pending_observed() {
        let (e, pane, at) = due(MemberRole::Worker);
        let rt = &e.rt;
        let ledger = rt.board.ledger();
        let sibling = e.task();
        ledger.task_set_given_by(sibling.task.unwrap(), None).unwrap();
        ledger.member_leave(ledger.chief(e.project.id).unwrap().unwrap().id, NOW).unwrap();
        let other = e.pane(sibling);
        let taken = rt.take_lost_link(e.key, &pane.id, pane.run_gen, at).unwrap();
        let before = Snapshot::of(rt, e.key);
        rt.panes.kill(&other.id);
        other.assert_ended();
        rt.pane_ended(sibling, &other.id);
        rt.pane_ended(sibling, &other.id);
        assert_kept(&before, &Snapshot::of(rt, e.key));
        assert!(matches!(e.start(), Err(BoardError::Refused(_))));
        let messages = ledger.unread_for_person(e.project.id).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].task_id, sibling.task);
        let body = &messages[0].body;
        assert!(body.contains("terminal ended") && body.contains("Send a message to restart it"), "{body}");
        e.queue(sibling, "Continue this task.");
        rt.start_for(sibling);
        assert_eq!(e.launches(), [same_again(&e, sibling)]);
        assert!(rt.start_blocked(e.key).is_some());
        rt.end_lost_link(&taken);
        pane.assert_ended();
        assert!(body.contains("still being stopped") && body.contains("wait"), "{body}");
        assert!(!body.contains("cf4 team") && !body.contains("stop it again"), "{body}");
    }

    #[tokio::test]
    async fn pending_stop_tells_the_chief_to_wait_observed() {
        let (e, pane, at) = due(MemberRole::Lead);
        let rt = &e.rt;
        let ledger = rt.board.ledger();
        let chief = ledger.chief(e.project.id).unwrap().unwrap().id;
        let taken = rt.take_lost_link(e.key, &pane.id, pane.run_gen, at).unwrap();
        // A Stop has marked the member stopped, before its work to confirm the end.
        ledger.member_set_stopped(e.seat, true).unwrap();
        rt.tell_of_what_did_not_arrive(e.key);
        rt.end_lost_link(&taken);
        pane.assert_ended();
        let messages = ledger.unread_for_member(chief).unwrap();
        assert_eq!(messages.len(), 2);
        let body = &messages[1].body;
        for part in ["the user stopped it", "still being stopped", "once the board confirms", "tell the user"] {
            assert!(body.contains(part), "{body}");
        }
        for wrong in ["cf4 ", "again", "will start", "restarts"] {
            assert!(!body.contains(wrong), "{body}");
        }
    }

    /// Once the guarded task is retired only the guard remains. A different task
    /// failing to start still needs its own report, but Start is member-wide.
    #[tokio::test]
    async fn retired_guard_changes_only_the_siblings_advice_injected() {
        let (e, pane, at) = due(MemberRole::Worker);
        let rt = &e.rt;
        let ledger = rt.board.ledger();
        inject_unconfirmed(rt, &pane.id, pane.run_gen);
        assert!(e.recover(&pane, at));
        pane.assert_ended();
        ledger.task_set_state(e.key.task.unwrap(), cf_proto::TaskState::Finished, NOW).unwrap();
        rt.forget_slot(e.key);
        assert!(matches!(e.start(), Err(BoardError::Refused(_))));
        let sibling = e.task();
        e.queue(sibling, "Still waiting.");
        e.slot(sibling, |slot| {
            slot.failed_starts = START_TRIES;
            slot.start_error = Some("fixture failure".to_owned());
        });
        for _ in 0..2 {
            rt.tell_of_what_did_not_arrive(sibling);
        }
        let messages = told(&e);
        assert_eq!(messages.len(), 2);
        assert!(messages[1].contains("fixture failure") && !messages[1].contains("the user stopped it"));
        assert!(rt.start_blocked(e.key).is_some() && e.launches().is_empty());
        check_unconfirmed(&messages[1], "seat", false);
    }

    /// A worker serving as a backup has its own tasks. A manual switch to that
    /// already stopped backup must still be refused, with advice for the backup.
    #[tokio::test]
    async fn stopped_backup_with_an_unconfirmed_end_injected() {
        let e = Ends::new(MemberRole::Worker);
        let rt = &e.rt;
        let ledger = rt.board.ledger();
        let spare = member_on(rt, &e.project, "spare", MemberRole::Worker, "stand", None, Some(e.seat));
        let key = routed_task_on(rt, &e.project, &spare);
        e.queue(key, "Read this.");
        let (pane, at) = e.lost(key);
        inject_unconfirmed(rt, &pane.id, pane.run_gen);
        assert!(e.recover(&pane, at));
        pane.assert_ended();
        rt.forget_program(&pane.id);
        e.call(BoardCall::MemberStop { name: spare.name.clone() }).unwrap();
        assert!(matches!(e.call(BoardCall::MemberStart { name: spare.name.clone() }), Err(BoardError::Refused(_))));
        let chief = Caller::Member(ledger.chief(e.project.id).unwrap().unwrap());
        let refused = |caller: &Caller| match rt.member_to_backup_call(caller, &e.project, "seat", true) {
            Err(BoardError::Refused(why)) => why,
            other => panic!("{other:?}"),
        };
        let before = [e.key, key].map(|key| Snapshot::of(rt, key));
        let (person, agent) = (refused(&Caller::Person), refused(&chief));
        assert_eq!(before, [e.key, key].map(|key| Snapshot::of(rt, key)));
        assert!(person.contains("spare is stopped") && agent.contains("spare is stopped"));
        rt.stop_guard_end(key, &pane.id, pane.run_gen, true);
        assert!(refused(&Caller::Person).contains("start it first (cf4 team start spare)"));
        assert!(refused(&chief).contains("only the user can start it"));
        check_unconfirmed(&person, "spare", true);
        check_unconfirmed(&agent, "spare", false);
    }

    /// An end that is awaited is nobody's failure: its owner is told of the lost link, once, and
    /// neither that the terminal ended nor that its member did not read, whatever is heard of
    /// the pane late and whether or not something is unread. The person's Stop is its own reason
    /// and is told as ever, once, whether or not that Stop could confirm the end.
    #[tokio::test]
    async fn a_held_end_blames_nobody_injected() {
        for confirmed in [false, true] {
            let (e, pane, at) = due(MemberRole::Worker);
            let (rt, key) = (&e.rt, e.key);
            let only_lost = |when: &str| {
                for _ in 0..2 {
                    rt.pane_ended(key, &pane.id);
                    rt.tell_of_what_did_not_arrive(key);
                    e.passes();
                }
                let told = told(&e);
                assert!(told.len() == 1 && told[0].contains("lost its board connection"), "{when}: {told:?}");
            };
            let taken = rt.take_lost_link(key, &pane.id, pane.run_gen, at).unwrap();
            only_lost("still ending");
            inject_unconfirmed(rt, &pane.id, pane.run_gen);
            rt.end_lost_link(&taken);
            pane.assert_ended();
            only_lost("not confirmed");
            let queued = rt.next_unread(key).unwrap();
            rt.board.ledger().mark_read(&[queued], NOW).unwrap();
            only_lost("with nothing unread");
            e.queue(key, "Later.");
            only_lost("with something unread again");

            let kept = rt.pane_program(&pane.id).unwrap();
            if !confirmed {
                // Nothing is left for the Stop to see its end by.
                rt.forget_program(&pane.id);
            }
            e.stop();
            assert_eq!(rt.start_blocked(key).is_none(), confirmed);
            e.passes();
            let after = told(&e);
            assert_eq!(after.len(), 2, "{after:?}");
            for part in ["the user stopped it", "The board does not start stopped members."] {
                assert!(after[1].contains(part), "{}", after[1]);
            }
            if !confirmed {
                // A Start that is refused, and the end confirmed at last: neither has it told again.
                assert!(matches!(e.start(), Err(BoardError::Refused(_))));
                e.passes();
                rt.programs().known.push(MemberProgram {
                    member_id: e.seat,
                    pane_id: pane.id.clone(),
                    program: kept,
                    identity: None,
                });
                assert!(e.stop());
                check_unconfirmed(&after[1], "seat", false);
                assert!(after[1].contains("report it to @chief"), "{}", after[1]);
            } else {
                assert!(after[1].contains("Only the user can start it"), "{}", after[1]);
            }
            e.passes();
            assert!(e.launches().is_empty());
            assert_eq!(e.start().unwrap(), None);
            e.passes();
            assert_eq!((told(&e), e.launches().len()), (after, 1));
        }
    }

    /// One whose link is lost, with nothing to read, that ends by itself is told of as any other,
    /// and what that says is so: a message starts it again.
    #[tokio::test]
    async fn a_lost_one_that_ends_by_itself_is_told_of_observed() {
        let e = Ends::new(MemberRole::Worker);
        let (pane, _) = e.lost(e.key);
        e.rt.panes.kill(&pane.id);
        pane.assert_ended();
        e.rt.pane_ended(e.key, &pane.id);
        e.rt.pane_ended(e.key, &pane.id);
        let told = told(&e);
        assert!(told.len() == 1 && told[0].contains("Send a message to restart it"), "{told:?}");
        e.queue(e.key, "Go on.");
        e.passes();
        assert_eq!(e.launches(), [same_again(&e, e.key)]);
        assert!(incident(&e).is_some_and(|now| !now.relaunched), "its one start is not spent by that");
    }

    /// The person's Stop while its end is awaited, before that end: it is theirs, and the board
    /// starts nothing, whoever sees the end and whenever.
    #[tokio::test]
    async fn person_stop_ends_a_relaunch_observed() {
        let (e, pane, at) = due(MemberRole::Worker);
        let (rt, key) = (&e.rt, e.key);
        let taken = rt.take_lost_link(key, &pane.id, pane.run_gen, at).unwrap();
        assert!(e.stop());
        pane.assert_ended();
        rt.end_lost_link(&taken);
        assert_eq!((Snapshot::of(rt, key).stop_guard, incident(&e)), (None, None));
        e.queue(key, "Later.");
        e.passes();
        // No longer stopped, by anything but their Start, it would be started as any other is:
        // nothing of its board link is owed.
        assert!(!e.slot(key, |slot| slot.link_start_owed));
        assert!(e.launches().is_empty() && e.member().stopped);
        assert_eq!(e.start().unwrap(), None);
        assert_eq!(e.launches(), [same_again(&e, key)]);
    }
}
