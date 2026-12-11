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
    let cooldown = Cooldown { until_ms: NOW_EPOCH.saturating_add_ms(5), reason: "spent", share_bucket: true };
    // At the reset its record said, whatever the member's rest is.
    let reset = Some(NOW_EPOCH.saturating_add_ms(3_600_000));
    assert_eq!(quota_recovery_at(Some(&refusal(R::Quota)), Some(cooldown), NOW_EPOCH), reset);
    for refused in [R::Credits, R::ModelUnavailable] {
        assert_eq!(quota_recovery_at(Some(&refusal(refused)), Some(cooldown), NOW_EPOCH), None, "{refused:?}");
    }
    // An error that is no provider's refusal.
    assert_eq!(quota_recovery_at(None, None, NOW_EPOCH), None);
    let quota = refusal(R::Quota);
    let rest = Refused::cooldown(&quota, NOW_EPOCH, "spent");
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
        quota_recovery_at(Some(&credits), Some(Refused::cooldown(&credits, NOW_EPOCH, "spent")), NOW_EPOCH),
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
