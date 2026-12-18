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
                subject_member_id: None,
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
                subject_member_id: None,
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
                subject_member_id: None,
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
                subject_member_id: None,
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
                subject_member_id: None,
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
                subject_member_id: None,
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
                subject_member_id: None,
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
        let team = [spec("chief", MemberRole::Chief, "mock")];
        let (_, members) = board.project_start(&Caller::Person, "/work/old", None, &team, &["p-c".to_owned()]).unwrap();
        board.ledger().run_grant_issue("rg-earlier-host", members[0].id, None, 1, 1_000).unwrap();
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
        rt.handle(Some("rg-earlier-host"), Some("old"), None, None, BoardCall::Show { tasks: None }),
        Err(BoardError::NotAllowed(_))
    ));
}

/// A terminal in its harness's error, with the person's Try again for it taken (`due`) or not.
fn errored_pane(pane_id: &str, due: bool) -> LivePane {
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
    telling.status(0, Some(ProgramState::Error));
    let mut live = dummy_live_pane(pane_id, "rg-q", telling);
    live.quota_recover_now = due;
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
        subject_member_id: None,
    };
    rt.board.ledger().message_add(&note, 4).unwrap();
    assert!(rt.next_unread(key).is_some());
}

fn armed(rt: &BoardRuntime, key: PaneKey) -> bool {
    rt.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| live.quota_recover_now)
}

fn latched(rt: &BoardRuntime, key: PaneKey) -> bool {
    rt.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| live.quota_recover_on_unread)
}

#[test]
fn no_refusal_but_an_unavailable_model_holds_its_member_and_none_sets_a_time() {
    use cf_harness::record::Refused as R;
    for refused in [R::Rate, R::Usage, R::Credits] {
        let refusal = refusal(refused);
        assert_eq!(Refused::cooldown_until(&refusal, NOW_EPOCH), None, "{refused:?}");
        assert_eq!(Refused::of(&refusal, NOW_EPOCH, QuotaScope::Bucket).cooldown(), None, "{refused:?}");
    }
    let gone = refusal(R::ModelUnavailable);
    let until = NOW_EPOCH.saturating_add_ms(MODEL_UNAVAILABLE_HOLD_MS);
    assert_eq!(Refused::cooldown_until(&gone, NOW_EPOCH), Some(until));
}

#[tokio::test]
async fn a_terminal_left_in_its_error_never_wakes_the_delivery_loop_by_a_clock() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = named_runtime(tmp.path());
    let base = Instant::now();
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(1_000), base), None);
    // No task waits in line, and no rest holds any back.
    assert_eq!(rt.board.next_cooldown_expiry().unwrap(), None);
    rt.slots().insert(PaneKey::own(1), TerminalSlot { live: Some(errored_pane("p1", false)), ..Default::default() });
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(1_000), base), None);
    // Nor one that Try again asked for: the pass that takes it is woken by the call itself.
    rt.slots().get_mut(&PaneKey::own(1)).unwrap().live.as_mut().unwrap().quota_recover_now = true;
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(1_000), base), None);
}

#[tokio::test]
async fn try_again_recovers_a_terminal_in_its_error_once_only_where_work_waits_and_no_clock_does() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = make_runtime_with(tmp.path(), Arc::clone(&clock), vec![Arc::new(NamedHarness("shared"))]);
    let p = project_with_chief(&rt, tmp.path(), "p");
    let paused = project_with_chief(&rt, tmp.path(), "q");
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
    let in_paused = worker(&paused, "w8");
    for key in [due, unset, not_in_error, stopped, resting, in_paused] {
        unread_in(&rt, if key == in_paused { &paused } else { &p }, key);
    }
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "shared", None, None);
    let lead_key = PaneKey::own(lead.id);
    unread_in(&rt, &p, lead_key);
    rt.board.ledger().member_set_stopped(stopped.member, true).unwrap();
    rt.board.record_cooldown(resting.member, NOW + 60_000, REPEATED_ERRORS).unwrap();
    rt.set_paused(paused.id, true);
    let at = |key: PaneKey, due: bool| {
        let mut live = errored_pane(&format!("p{}", key.member), due);
        if key == not_in_error {
            live.telling.status(1, Some(ProgramState::Idle));
        }
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
    };
    for key in [due, not_in_error, stopped, nothing_waits, resting, in_paused, lead_key] {
        at(key, true);
    }
    at(unset, false);

    // A worker's task terminal and a lead's own, each tried once for its Try again.
    let mut found = rt.quota_recoveries_due();
    found.sort_by_key(|(key, _)| key.member);
    let lead_pane = format!("p{}", lead.id);
    let due_pane = format!("p{}", due.member);
    assert_eq!(found, [(due, due_pane.clone()), (lead_key, lead_pane.clone())]);
    // Taken, each that was due, whatever came of it: one on an operative hold is not armed again;
    // one with nothing to read waits for what comes.
    for key in [due, unset, not_in_error, stopped, nothing_waits, in_paused, lead_key, resting] {
        assert!(!armed(&rt, key), "{key:?}");
    }
    for key in [due, unset, not_in_error, stopped, in_paused, lead_key, resting] {
        assert!(!latched(&rt, key), "{key:?}");
    }
    assert!(latched(&rt, nothing_waits));
    assert_eq!(rt.quota_recoveries_due(), []);
    assert!(latched(&rt, nothing_waits));

    // Selection only. A terminal with no run of the board's (no pane, no grant of its own) is
    // never taken as ended: it is left as it is. A real one's end and start: [`try_again_after_an_ordinary_error_ends_its_run_for_real_and_starts_it_once_on_its_conversation_observed`].
    assert!(!rt.recover_after_quota_rest(due, &due_pane));
    assert_eq!(rt.slots().get(&due).unwrap().live.as_ref().unwrap().pane_id, due_pane);
    rt.slots().get_mut(&lead_key).unwrap().live = Some(errored_pane("p-started-by-the-person", false));
    assert!(!rt.recover_after_quota_rest(lead_key, &lead_pane));
    assert_eq!(rt.slots().get(&lead_key).unwrap().live.as_ref().unwrap().pane_id, "p-started-by-the-person");

    // Its hold over, the one that was on it is not taken by a clock, nor is any other: nothing
    // falls due without a new Try again (`QM-11`).
    clock.advance(2 * HOUR_MS);
    assert_eq!(rt.quota_recoveries_due(), []);
    assert!(!armed(&rt, resting) && !latched(&rt, resting));
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(1_000), Instant::now()), None);
    assert!(rt.slots().get(&resting).unwrap().live.is_some());
}

#[tokio::test]
async fn a_report_other_than_an_error_forgets_a_try_again_and_try_again_takes_only_its_own_member() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = named_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "shared", None, None);
    let w3 = member_on(&rt, &p, "w3", MemberRole::Worker, "other", None, None);
    let w3_pane = format!("p{}", w3.id);
    let unknown = "quota exceeded for key sk-SECRET";
    let keys = [&w1, &w2, &w3].map(|member| {
        let key = routed_task_on(&rt, &p, member);
        unread_in(&rt, &p, key);
        rt.board.record_cooldown(member.id, NOW + 3_600_000, unknown).unwrap();
        let live = errored_pane(&format!("p{}", member.id), member.id == w3.id);
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        key
    });

    // Still an error: kept. Anything else: forgotten.
    rt.reported(keys[2], &w3_pane, Some((ProgramState::Error, None)));
    assert!(armed(&rt, keys[2]));
    rt.reported(keys[2], &w3_pane, Some((ProgramState::Idle, None)));
    assert!(!armed(&rt, keys[2]));

    // Try again on w1: its own hold ends and its terminal is recovered by the next pass. w2, on
    // the same harness with the same hold, is left as it is (`QM-11`).
    assert_eq!(rt.quota_recoveries_due(), []);
    rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "w1".to_owned() }).unwrap();
    let found: Vec<PaneKey> = rt.quota_recoveries_due().into_iter().map(|(key, _)| key).collect();
    assert_eq!(found, [keys[0]]);
    assert!(rt.board.active_cooldown(w1.id).unwrap().is_none());
    assert_eq!(rt.board.active_cooldown(w2.id).unwrap().map(|hold| hold.reason), Some(unknown.to_owned()));
}

/// `QM-04`, `QM-06`, `QM-A11` (T-952). Credit spent on a worker's task, with no backup: the task
/// is held on its member, its coordinator told once, and its terminal ended for real at the hold,
/// so no pane is left in an error for a quota recovery to find. Passes, a timer and the message
/// left unread from before start nothing. The person's Try again starts it once, as a fresh
/// launch with a grant of its own, and only that start ends its fact; later passes and the same
/// request again start nothing more. The healthy terminals of a member on the same harness, one
/// at rest and one in a turn, are not ended, started, armed or written to, nor held (`QM-11`).
///
/// Observed: the hold's stop of a real child, and the relaunch's real child. Seeded: tasks, the
/// unread message and grants, through the ledger's API. Synthetic: [`teardown::Stand`].
/// Injected: nothing.
#[cfg(unix)]
#[tokio::test]
async fn try_again_now_starts_again_a_terminal_left_in_a_credit_refusal_and_no_terminal_that_is_well() {
    use held_restart::{credit_hold, held, restarted_once, Well};
    let clock = Arc::new(ManualClock::at(NOW));
    let e = teardown::Ends::by_clock(MemberRole::Worker, clock.clone());
    let well = Well::of(&e);
    let l = e.rt.board.ledger();
    let old = e.queue(e.key, "written before the hold");
    let pane = credit_hold(&e);
    let notes = (l.unread_for_member(e.owner).unwrap().len(), l.unread_for_person(e.project.id).unwrap().len());

    // Nothing restarts it by itself: not a pass, nor a timer past any rest, nor the old message.
    clock.advance(2 * HOUR_MS);
    e.passes();
    assert!(e.launches().is_empty());
    assert!(e.rt.quota_recoveries_due().is_empty());
    assert_eq!(l.unread_for_member(e.seat).unwrap().iter().map(|m| m.id).collect::<Vec<_>>(), [old]);
    held(&e, &pane);
    well.unchanged(&e);

    // The person tops up and asks it to try again: it starts once, as a fresh launch.
    let again = BoardCall::MemberStart { name: "seat".to_owned() };
    let reply = e.rt.handle(None, Some("p"), None, Some("again"), again.clone()).unwrap();
    assert!(matches!(&reply, BoardReply::MemberStarted { failed: None, .. }), "{reply:?}");
    let next = restarted_once(&e, &pane, 0);
    assert_eq!((l.unread_for_member(e.owner).unwrap().len(), l.unread_for_person(e.project.id).unwrap().len()), notes);

    // Later passes and the same request again start nothing more; the well are left be.
    e.passes();
    assert_eq!(e.rt.handle(None, Some("p"), None, Some("again"), again).unwrap(), reply);
    e.passes();
    assert_eq!(e.launches().len(), 1);
    next.assert_runs();
    assert_eq!(e.started(e.key).id, next.id);
    well.unchanged(&e);
}

/// `QM-04`, `QM-06`, `QM-A11`, `QM-A28`, `QM-A33` (T-952): a task held for spent credit, on its
/// own member, after its hold's stop. What starts it again, once, and what does not. Each test
/// says what it observes (real stops and starts of real children of the test's), injects (a real
/// stop's result reported as not confirmed, [`inject_unconfirmed`]) and seeds (the ledger's own
/// rows, written through its API).
#[cfg(unix)]
mod held_restart {
    use super::super::teardown::{
        assert_kept, inject_unconfirmed, with_delayed_result, ControlledPane, Ends, Snapshot, Stand, PATIENCE,
    };
    use super::*;
    use cf_ledger::{HeldWhy, RefusalCoverage, RefusalKind};
    use cf_proto::board::Coverage;

    fn label(e: &Ends) -> String {
        cf_proto::board::task_label(e.key.task.unwrap())
    }

    /// A run grant of `member`'s own terminal, as a launch issues it. Seeded.
    fn pass_of(e: &Ends, member: i64) -> String {
        let pass = format!("{GRANT_PREFIX}{member}-{}", Uuid::new_v4());
        e.rt.board.ledger().run_grant_issue(&pass, member, None, 1, NOW).unwrap();
        pass
    }

    fn unread(e: &Ends) -> Vec<i64> {
        e.rt.board.ledger().unread_for_member(e.seat).unwrap().iter().map(|m| m.id).collect()
    }

    /// `pane`'s turn ends in spent credit, and stands: the board takes it as a harness's own.
    fn fail_credit(e: &Ends, pane: &ControlledPane) {
        let seq = e.live(pane.key, |live| {
            live.telling.status(1, Some(ProgramState::Error));
            live.error_seq
        });
        e.rt.error_stood(pane.key, &pane.id, seq, None, (Some(refusal(cf_harness::record::Refused::Credits)), None));
    }

    /// The seat's task held for spent credit, with no backup: its terminal ended for real at the
    /// hold and the stop proven, its coordinator told once. Observed.
    pub(super) fn credit_hold(e: &Ends) -> ControlledPane {
        let pane = e.pane(e.key);
        fail_credit(e, &pane);
        pane.assert_ended();
        let l = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let fact = l.task_refusal(task).unwrap().expect("its fact");
        assert_eq!((fact.kind, fact.heading.as_str()), (RefusalKind::Credit, "account out of credit"));
        assert!(l.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
        assert!(e.rt.start_blocked(e.key).is_none());
        assert!(l.task(task).unwrap().unwrap().told);
        assert_eq!(l.unread_for_member(e.owner).unwrap().len(), 1);
        held(e, &pane);
        pane
    }

    /// The task as the person's view of it shows its refusal.
    fn shown(e: &Ends) -> Option<Coverage> {
        match e.call(BoardCall::TaskShow { task_id: Some(label(e)) }).unwrap() {
            BoardReply::Task { task } => task.refusal.map(|refusal| refusal.coverage),
            other => panic!("not a task: {other:?}"),
        }
    }

    /// Held on its member, and shown so, with no terminal running it and its run's grant refused.
    #[track_caller]
    pub(super) fn held(e: &Ends, pane: &ControlledPane) {
        let l = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let coverage = l.task_refusal(task).unwrap().map(|fact| fact.coverage);
        assert_eq!(coverage, Some(RefusalCoverage::Held(HeldWhy::NoBackup)));
        assert!(l.task_held(task).unwrap());
        assert_eq!(l.task(task).unwrap().unwrap().assignee, Some(e.seat));
        assert_eq!(shown(e), Some(Coverage::Held { why: cf_proto::board::HeldWhy::NoBackup }));
        assert!(e.rt.slots().get(&e.key).is_none_or(|slot| slot.live.is_none()));
        assert!(l.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_some());
    }

    /// Started again once, after `tried` launches before it: a fresh launch of its task, with a
    /// grant of its own, still on its member. Its fact is ended, and the held run's grant still
    /// refused. Observed.
    #[track_caller]
    pub(super) fn restarted_once(e: &Ends, was: &ControlledPane, tried: usize) -> ControlledPane {
        let l = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let launches = e.launches();
        assert_eq!(launches.len(), tried + 1, "started again once: {launches:?}");
        assert_eq!(launches[tried].task, Some(task.to_string()));
        let next = e.started(e.key);
        next.assert_runs();
        assert_ne!(next.id, was.id);
        assert_ne!(next.pass, was.pass);
        assert!(next.run_gen > was.run_gen);
        let grant = l.run_grant_lookup(&next.pass).unwrap().expect("its own grant");
        assert_eq!((grant.member_id, grant.task_id, grant.run_gen), (e.seat, Some(task), next.run_gen));
        assert_eq!(grant.revoked_at_ms, None);
        assert!(l.run_grant_lookup(&was.pass).unwrap().unwrap().revoked_at_ms.is_some());
        assert_eq!(l.task_refusal(task).unwrap(), None);
        assert!(!l.task_held(task).unwrap());
        assert_eq!(shown(e), None);
        assert_eq!(l.task(task).unwrap().unwrap().assignee, Some(e.seat));
        next
    }

    type Seen = (String, String, bool, bool, Option<u64>, u64);

    /// The healthy terminals of another member on the same harness: one at rest and one in a
    /// turn, real children of the test's.
    pub(super) struct Well {
        panes: Vec<ControlledPane>,
        seen: Vec<(Snapshot, Seen)>,
    }

    impl Well {
        pub fn of(e: &Ends) -> Self {
            let w2 = member_on(&e.rt, &e.project, "w2", MemberRole::Worker, "stand", None, None);
            let panes: Vec<_> = [ProgramState::Idle, ProgramState::Working]
                .into_iter()
                .map(|state| {
                    let pane = e.pane(routed_task_on(&e.rt, &e.project, &w2));
                    e.live(pane.key, |live| {
                        live.telling.status(1, Some(state));
                    });
                    pane
                })
                .collect();
            let seen = panes.iter().map(|pane| Self::look(e, pane)).collect();
            Self { panes, seen }
        }

        /// What it runs, under which grant, whether a quota recovery is armed or latched for it,
        /// and how much it has written.
        fn look(e: &Ends, pane: &ControlledPane) -> (Snapshot, Seen) {
            let (id, grant, armed, on_unread) = e.live(pane.key, |live| {
                (live.pane_id.clone(), live.grant.clone(), live.quota_recover_now, live.quota_recover_on_unread)
            });
            let revoked = e.rt.board.ledger().run_grant_lookup(&grant).unwrap().unwrap().revoked_at_ms;
            let written = pane.handle.replay_since(None).seq;
            (Snapshot::of(&e.rt, pane.key), (id, grant, armed, on_unread, revoked, written))
        }

        /// Not ended, started, armed for a recovery or written to: as they were.
        #[track_caller]
        pub fn unchanged(&self, e: &Ends) {
            let due: Vec<PaneKey> = e.rt.quota_recoveries_due().into_iter().map(|(key, _)| key).collect();
            for (pane, (snapshot, seen)) in self.panes.iter().zip(&self.seen) {
                pane.assert_runs();
                let (now, looked) = Self::look(e, pane);
                assert_kept(snapshot, &now);
                assert_eq!((now.stop_guard, &looked), (None, seen), "{:?}", pane.key);
                assert!(!due.contains(&pane.key), "{:?}", pane.key);
                assert_eq!(e.rt.board.ledger().member_cooldown_raw(pane.key.member).unwrap(), None);
                let task = pane.key.task.unwrap().to_string();
                assert!(e.launches().iter().all(|launch| launch.task.as_deref() != Some(task.as_str())));
            }
        }
    }

    /// A fresh message to the held task, written after the hold's stop was proven, starts it once
    /// as a fresh launch. Its reply is the message's, and the same request again gives that reply
    /// and adds nothing, before the start and after it. The message waits after the one left
    /// unread from before, in order. Nothing else starts it: passes and that old message before,
    /// passes after. No one is told anything new. Observed: the hold's stop and the start.
    /// Seeded: the old message, and the Lead's grant where it writes.
    fn a_fresh_message_starts_the_held_task_once(from_lead: bool) {
        let e = Ends::new(MemberRole::Worker);
        let l = e.rt.board.ledger();
        let old = e.queue(e.key, "written before the hold");
        let pane = credit_hold(&e);
        let notes = (l.unread_for_member(e.owner).unwrap().len(), l.unread_for_person(e.project.id).unwrap().len());
        e.passes();
        assert!(e.launches().is_empty());
        held(&e, &pane);
        let pass = from_lead.then(|| pass_of(&e, e.owner));
        let say = BoardCall::Say { to: "seat".into(), body: "carry on".into(), task_id: Some(label(&e)) };
        let said = e.rt.handle(pass.as_deref(), Some("p"), None, Some("S"), say.clone()).unwrap();
        assert!(matches!(&said, BoardReply::Message { .. }), "{said:?}");
        assert_eq!(e.rt.handle(pass.as_deref(), Some("p"), None, Some("S"), say.clone()).unwrap(), said);
        let waiting = unread(&e);
        assert_eq!((waiting.len(), waiting[0]), (2, old));
        let fresh = l.message(waiting[1]).unwrap().unwrap();
        let by = if from_lead { Party::Member(e.owner) } else { Party::Person };
        assert_eq!((fresh.from, fresh.task_id, fresh.body.as_str()), (by, e.key.task, "carry on"));
        e.passes();
        let next = restarted_once(&e, &pane, 0);
        // Whatever is still unread waits in the order it was written.
        assert!([old, fresh.id].ends_with(&unread(&e)));
        assert_eq!(e.rt.handle(pass.as_deref(), Some("p"), None, Some("S"), say).unwrap(), said);
        e.passes();
        assert_eq!(e.launches().len(), 1);
        next.assert_runs();
        let told = (l.unread_for_member(e.owner).unwrap().len(), l.unread_for_person(e.project.id).unwrap().len());
        assert_eq!(told, notes);
    }

    #[tokio::test]
    async fn a_fresh_message_from_the_person_after_the_proven_stop_starts_the_held_task_once_observed() {
        a_fresh_message_starts_the_held_task_once(false);
    }

    #[tokio::test]
    async fn a_fresh_message_from_its_lead_after_the_proven_stop_starts_the_held_task_once_observed() {
        a_fresh_message_starts_the_held_task_once(true);
    }

    /// `QM-12`, row `QM-A11`: the held task, started again once by the person's fresh message,
    /// is refused again. That is a new incident: held again on its member, its new terminal ended
    /// for real, and its coordinator given one new note. What waits unread stays as it was, and
    /// later passes start nothing and tell nothing more. Observed: both stops and the one start.
    #[tokio::test]
    async fn qm12_a11_a_held_task_started_again_and_refused_again_is_held_with_one_new_note_observed() {
        let e = Ends::new(MemberRole::Worker);
        let l = e.rt.board.ledger();
        e.queue(e.key, "written before the hold");
        let pane = credit_hold(&e);
        let say = BoardCall::Say { to: "seat".into(), body: "carry on".into(), task_id: Some(label(&e)) };
        assert!(matches!(e.call(say).unwrap(), BoardReply::Message { .. }));
        e.passes();
        let next = restarted_once(&e, &pane, 0);
        let told = l.unread_for_member(e.owner).unwrap().len();
        let waiting = unread(&e);
        fail_credit(&e, &next);
        next.assert_ended();
        held(&e, &next);
        assert!(l.task(e.key.task.unwrap()).unwrap().unwrap().told);
        assert!(l.latest_stop(e.seat, e.key.task).unwrap().unwrap().proven_at_ms.is_some());
        assert_eq!(l.unread_for_member(e.owner).unwrap().len(), told + 1);
        assert_eq!(l.unread_for_person(e.project.id).unwrap().len(), 2);
        e.passes();
        assert_eq!(e.launches().len(), 1);
        assert_eq!(unread(&e), waiting);
        assert_eq!(l.unread_for_member(e.owner).unwrap().len(), told + 1);
    }

    /// The hold's stop not confirmed (injected): Start is refused first, naming the task, and
    /// changes nothing, not even a count of failed starts. The same run's end then confirmed
    /// (observed) starts nothing by itself. A Start whose launch fails keeps the hold and its
    /// proof, and says the task and the launch's own reason; the next Start starts it once.
    #[tokio::test]
    async fn an_unconfirmed_hold_refuses_start_first_until_its_proof_then_starts_once_injected() {
        let e = Ends::new(MemberRole::Worker);
        let l = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        e.queue(e.key, "written before the hold");
        let pane = e.pane(e.key);
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        fail_credit(&e, &pane);
        pane.assert_ended();
        assert_eq!(Snapshot::of(&e.rt, e.key).stop_guard, Some((pane.id.clone(), pane.run_gen, true)));
        assert!(l.stop_unproven(e.seat, Some(task)).unwrap());
        assert!(matches!(l.task_refusal(task).unwrap().unwrap().coverage, RefusalCoverage::Held(_)));
        e.slot(e.key, |slot| slot.failed_starts = 1);
        let state = || {
            let rest = e.rt.board.active_cooldown(e.seat).unwrap().map(|rest| (rest.until_ms, rest.reason));
            let told = (l.unread_for_member(e.owner).unwrap().len(), l.unread_for_person(e.project.id).unwrap().len());
            let facts = (
                l.task_refusal(task).unwrap(),
                l.pending_handoff_get(task).unwrap(),
                l.latest_stop(e.seat, Some(task)).unwrap(),
            );
            (Snapshot::of(&e.rt, e.key), facts, rest, told, e.member().stopped, e.launches().len())
        };
        let before = state();
        match e.start() {
            Err(BoardError::Refused(why)) => assert!(why.contains(&label(&e)), "{why}"),
            other => panic!("not refused: {other:?}"),
        }
        assert_eq!(state(), before);
        e.passes();
        assert!(e.launches().is_empty());

        // The same run's end, confirmed late: its proof starts nothing by itself.
        e.rt.seen_ended(&pane.id);
        assert!(e.rt.end_leftovers(&pane.handle));
        assert!(e.rt.start_blocked(e.key).is_none());
        let proof = l.latest_stop(e.seat, Some(task)).unwrap().unwrap();
        assert_eq!((proof.run.pane_id.as_str(), proof.run.run_gen), (pane.id.as_str(), pane.run_gen));
        assert!(proof.proven_at_ms.is_some());
        e.passes();
        assert!(e.launches().is_empty());
        held(&e, &pane);

        // A launch that fails keeps the hold and its proof, and says the task and why.
        e.not_installed(true);
        let failed = e.start().unwrap().expect("not started");
        assert_eq!(e.launches().len(), 1, "a launch was tried: {failed}");
        let why = e.slot(e.key, |slot| slot.start_error.clone()).expect("its launch's reason");
        assert!(failed.contains(&label(&e)) && failed.contains(&why), "{failed}");
        // Checked apart from the terminal's own note (T-953): by the program that is not there.
        launch_failed(&failed);
        held(&e, &pane);
        assert_eq!(l.latest_stop(e.seat, Some(task)).unwrap(), Some(proof));
        e.not_installed(false);
        e.passes();
        assert_eq!(e.launches().len(), 1);
        assert_eq!(e.start().unwrap(), None);
        let next = restarted_once(&e, &pane, 1);
        e.passes();
        assert_eq!(e.launches().len(), 2);
        next.assert_runs();
    }

    /// A fresh message from the person wakes neither an interrupted transfer (`MoveNotCommitted`:
    /// a pause between its staging and its commit, its stop proven, observed) nor a blocked
    /// assignment (its stop not confirmed, injected, then its end confirmed late, observed). It
    /// waits unread after the one from before, and nothing starts, moves or is told.
    #[tokio::test]
    async fn a_fresh_message_wakes_no_interrupted_transfer_or_blocked_assignment() {
        for case in ["interrupted", "blocked"] {
            let e = Ends::new(MemberRole::Worker);
            let l = e.rt.board.ledger();
            let task = e.key.task.unwrap();
            let old = e.queue(e.key, "written before the hold");
            let pane = e.pane(e.key);
            if case == "interrupted" {
                member_on(&e.rt, &e.project, "reserve", MemberRole::Worker, "stand", None, Some(e.seat));
                let (ready, waiting) = std::sync::mpsc::channel();
                let (release, resume) = std::sync::mpsc::channel();
                let (e, pane) = (&e, &pane);
                std::thread::scope(|scope| {
                    scope.spawn(move || with_delayed_result(ready, resume, || fail_credit(e, pane)));
                    waiting.recv_timeout(PATIENCE).unwrap();
                    e.rt.set_paused(e.project.id, true);
                    e.rt.set_paused(e.project.id, false);
                    release.send(()).unwrap();
                });
                pane.assert_ended();
                let coverage = l.task_refusal(task).unwrap().unwrap().coverage;
                assert_eq!(coverage, RefusalCoverage::Held(HeldWhy::MoveNotCommitted));
            } else {
                member_on(&e.rt, &e.project, "w4", MemberRole::Worker, "stand", None, None);
                inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
                fail_credit(&e, &pane);
                pane.assert_ended();
                let assign = BoardCall::TaskAssign { task_id: label(&e), member: "w4".into() };
                e.call(assign).unwrap();
                assert_eq!(l.task_refusal(task).unwrap().unwrap().coverage, RefusalCoverage::Blocked);
                e.rt.seen_ended(&pane.id);
                assert!(e.rt.end_leftovers(&pane.handle));
            }
            assert!(l.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some(), "{case}");
            assert!(e.rt.start_blocked(e.key).is_none(), "{case}");
            let state = || {
                let task = l.task(task).unwrap().unwrap();
                let told =
                    (l.unread_for_member(e.owner).unwrap().len(), l.unread_for_person(e.project.id).unwrap().len());
                let facts = (l.task_refusal(task.id).unwrap(), l.pending_handoff_get(task.id).unwrap());
                ((task.state, task.assignee), facts, told, e.launches().len())
            };
            e.passes();
            let before = state();
            let say = BoardCall::Say { to: "seat".into(), body: "carry on".into(), task_id: Some(label(&e)) };
            let said = e.rt.handle(None, Some("p"), None, Some("S"), say).unwrap();
            assert!(matches!(&said, BoardReply::Message { .. }), "{case}: {said:?}");
            e.passes();
            e.passes();
            assert_eq!(state(), before, "{case}");
            assert_eq!(before.3, 0, "{case}");
            let waiting = unread(&e);
            assert_eq!((waiting.len(), waiting[0]), (2, old), "{case}");
            assert!(e.rt.slots().get(&e.key).is_none_or(|slot| slot.live.is_none()), "{case}");
        }
    }

    /// A failed launch's own reason, named by the synthetic program that is not installed
    /// ([`Ends::not_installed`]): never the words of an unconfirmed stop, of a task that awaits
    /// recovery, or of a hold that changed.
    #[track_caller]
    fn launch_failed(why: &str) {
        assert!(why.contains("cf4-test-not-installed"), "{why}");
        for not in ["confirm", "awaits recovery", "hold changed", "could not be ended"] {
            assert!(!why.contains(not), "{why}");
        }
    }

    /// How many unread notes its owning Lead and the person have.
    fn notes(e: &Ends) -> (usize, usize) {
        let l = e.rt.board.ledger();
        (l.unread_for_member(e.owner).unwrap().len(), l.unread_for_person(e.project.id).unwrap().len())
    }

    /// (T-953) A fresh message from the person, written to the task by its name, whose launch
    /// fails: the message keeps its reply, its receipt and its place after the one from before; the
    /// task keeps its hold and its hold's proof; the task's terminal says the launch's own reason,
    /// never the stop's. Nobody is told anything. Neither the same request again nor later passes,
    /// its harness back, try again. The person's Try again then starts it once. Observed: the
    /// hold's stop, the failed launch and the start. Seeded: the old message.
    #[tokio::test]
    async fn a_fresh_message_whose_launch_fails_keeps_its_receipt_order_and_hold_and_tries_no_more_observed() {
        let e = Ends::new(MemberRole::Worker);
        let l = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let old = e.queue(e.key, "written before the hold");
        let pane = credit_hold(&e);
        let proof = l.latest_stop(e.seat, Some(task)).unwrap();
        let told = notes(&e);
        e.not_installed(true);
        let say = BoardCall::Say { to: label(&e), body: "carry on".into(), task_id: None };
        let said = e.rt.handle(None, Some("p"), None, Some("S"), say.clone()).unwrap();
        assert!(matches!(&said, BoardReply::Message { .. }), "{said:?}");
        assert_eq!(e.launches().len(), 1, "one launch was tried");
        let why = e.slot(e.key, |slot| slot.start_error.clone()).expect("its launch's own reason");
        launch_failed(&why);
        held(&e, &pane);
        assert_eq!(l.latest_stop(e.seat, Some(task)).unwrap(), proof);
        let waiting = unread(&e);
        assert_eq!((waiting.len(), waiting[0]), (2, old));
        let fresh = l.message(waiting[1]).unwrap().unwrap();
        assert_eq!((fresh.from, fresh.task_id, fresh.body.as_str()), (Party::Person, Some(task), "carry on"));
        assert_eq!(e.rt.handle(None, Some("p"), None, Some("S"), say).unwrap(), said);
        e.not_installed(false);
        e.passes();
        assert_eq!(e.launches().len(), 1);
        held(&e, &pane);
        assert_eq!(unread(&e), waiting);
        assert_eq!(notes(&e), told);
        assert_eq!(e.start().unwrap(), None);
        let next = restarted_once(&e, &pane, 1);
        // Its hold was spent with that start: a fresh Start and passes start nothing more.
        assert_eq!(l.latest_stop(e.seat, Some(task)).unwrap(), proof);
        assert_eq!(e.start().unwrap(), None);
        e.passes();
        assert_eq!(e.launches().len(), 2);
        next.assert_runs();
        assert_eq!(e.started(e.key).id, next.id);
        assert_eq!(notes(&e), told);
    }

    /// (T-953) A fresh message wakes no work that is not to be woken: its member stopped, its
    /// project paused (then resumed), or a writer that is not its coordinator (the Chief, for a task
    /// its Lead gave). The message waits unread after the one from before, and nothing starts:
    /// not then, nor with passes, the resume or the same request again. The person's own Start then
    /// starts it once. Observed: the hold's stop and the start. Seeded: the old message, and the
    /// Chief's grant where it writes.
    #[tokio::test]
    async fn a_fresh_message_to_stopped_or_paused_work_or_from_no_coordinator_wakes_nothing_later_observed() {
        for case in ["stopped", "paused", "chief"] {
            let e = Ends::new(MemberRole::Worker);
            let l = e.rt.board.ledger();
            let old = e.queue(e.key, "written before the hold");
            let pane = credit_hold(&e);
            let pass = match case {
                "stopped" => {
                    e.stop();
                    None
                }
                "paused" => {
                    e.rt.set_paused(e.project.id, true);
                    None
                }
                _ => Some(pass_of(&e, l.chief(e.project.id).unwrap().unwrap().id)),
            };
            let told = notes(&e);
            let say = BoardCall::Say { to: "seat".into(), body: "carry on".into(), task_id: Some(label(&e)) };
            let said = e.rt.handle(pass.as_deref(), Some("p"), None, Some("S"), say.clone()).unwrap();
            assert!(matches!(&said, BoardReply::Message { .. }), "{case}: {said:?}");
            e.passes();
            if case == "paused" {
                e.call(BoardCall::ProjectResume).unwrap();
            }
            assert_eq!(e.rt.handle(pass.as_deref(), Some("p"), None, Some("S"), say).unwrap(), said, "{case}");
            e.passes();
            assert!(e.launches().is_empty(), "{case}");
            held(&e, &pane);
            let waiting = unread(&e);
            assert_eq!((waiting.len(), waiting[0]), (2, old), "{case}");
            assert_eq!(notes(&e), told, "{case}");
            assert_eq!(e.start().unwrap(), None, "{case}");
            restarted_once(&e, &pane, 0);
        }
    }

    /// (T-953, `QM-A33`) A move of the held task that its stop's unconfirmed end blocked
    /// (injected): the person's assignment to another worker, and separately the automatic move to
    /// its backup. Try again is refused first until that run's end is confirmed (observed). Then it
    /// gives the move up and starts the task once on the member it is held on, as a fresh launch
    /// with a grant of its own: the stage and the fact are ended, nothing starts for the other
    /// member, and neither passes nor the same request again start anything more.
    #[tokio::test]
    async fn try_again_gives_up_a_blocked_move_once_its_end_is_proven_and_starts_the_task_on_its_member_injected() {
        for case in ["assignment", "automatic"] {
            let e = Ends::new(MemberRole::Worker);
            let l = e.rt.board.ledger();
            let task = e.key.task.unwrap();
            e.queue(e.key, "written before the hold");
            let other = match case {
                "assignment" => member_on(&e.rt, &e.project, "w4", MemberRole::Worker, "stand", None, None),
                _ => member_on(&e.rt, &e.project, "reserve", MemberRole::Worker, "stand", None, Some(e.seat)),
            };
            let pane = e.pane(e.key);
            inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
            fail_credit(&e, &pane);
            pane.assert_ended();
            if case == "assignment" {
                e.call(BoardCall::TaskAssign { task_id: label(&e), member: "w4".into() }).unwrap();
            }
            let stage = l.pending_handoff_get(task).unwrap().expect("its move");
            assert!(stage.blocked && stage.to_member == other.id, "{case}");
            assert_eq!(l.task_refusal(task).unwrap().unwrap().coverage, RefusalCoverage::Blocked, "{case}");
            assert!(e.start().is_err(), "{case}");
            e.rt.seen_ended(&pane.id);
            assert!(e.rt.end_leftovers(&pane.handle), "{case}");
            e.passes();
            assert!(e.launches().is_empty(), "{case}");
            let again = BoardCall::MemberStart { name: "seat".to_owned() };
            let reply = e.rt.handle(None, Some("p"), None, Some("again"), again.clone()).unwrap();
            assert!(matches!(&reply, BoardReply::MemberStarted { failed: None, .. }), "{case}: {reply:?}");
            let next = restarted_once(&e, &pane, 0);
            assert_eq!(l.pending_handoff_get(task).unwrap(), None, "{case}");
            assert_eq!(l.refusal(e.seat, Some(task)).unwrap(), None, "{case}");
            e.passes();
            assert_eq!(e.rt.handle(None, Some("p"), None, Some("again"), again).unwrap(), reply, "{case}");
            e.passes();
            assert_eq!(e.launches().len(), 1, "{case}");
            next.assert_runs();
            let theirs = PaneKey { member: other.id, task: Some(task) };
            assert!(e.rt.slots().get(&theirs).is_none_or(|slot| slot.live.is_none()), "{case}");
        }
    }

    /// (T-953) A task moved to its member's backup for spent credit, then held there for the
    /// backup's own refusal: the person's Start of the backup starts it again once, on the backup,
    /// and ends the backup's own fact alone. Where it came from stays recorded: the first
    /// member's `moved` row, to the backup. Observed: both stops, the move and the starts.
    #[tokio::test]
    async fn a_task_held_on_the_backup_it_was_moved_to_starts_there_and_keeps_where_it_came_from_observed() {
        let e = Ends::new(MemberRole::Worker);
        let l = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let reserve = member_on(&e.rt, &e.project, "reserve", MemberRole::Worker, "stand", None, Some(e.seat));
        let pane = e.pane(e.key);
        fail_credit(&e, &pane);
        pane.assert_ended();
        e.passes();
        let theirs = PaneKey { member: reserve.id, task: Some(task) };
        assert_eq!(e.launches().len(), 1);
        let moved = l.refusal(e.seat, Some(task)).unwrap().expect("where it came from");
        assert_eq!((moved.coverage, moved.to_member_id), (RefusalCoverage::Moved(Party::Board), Some(reserve.id)));
        let first = e.started(theirs);
        fail_credit(&e, &first);
        first.assert_ended();
        assert!(matches!(l.refusal(reserve.id, Some(task)).unwrap().unwrap().coverage, RefusalCoverage::Held(_)));
        assert!(l.task_held(task).unwrap());
        assert!(l.latest_stop(reserve.id, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
        e.passes();
        assert_eq!(e.launches().len(), 1);
        let start = BoardCall::MemberStart { name: "reserve".to_owned() };
        let reply = e.call(start).unwrap();
        assert!(matches!(&reply, BoardReply::MemberStarted { failed: None, .. }), "{reply:?}");
        let launches = e.launches();
        assert_eq!(launches.len(), 2);
        assert_eq!(launches[1].task, Some(task.to_string()));
        let next = e.started(theirs);
        assert_ne!((next.id.as_str(), next.pass.as_str()), (first.id.as_str(), first.pass.as_str()));
        let grant = l.run_grant_lookup(&next.pass).unwrap().unwrap();
        assert_eq!((grant.member_id, grant.task_id, grant.revoked_at_ms), (reserve.id, Some(task), None));
        assert!(l.run_grant_lookup(&first.pass).unwrap().unwrap().revoked_at_ms.is_some());
        assert_eq!(l.refusal(reserve.id, Some(task)).unwrap(), None);
        assert_eq!(l.refusal(e.seat, Some(task)).unwrap(), Some(moved));
        assert!(!l.task_held(task).unwrap());
        assert_eq!(l.task(task).unwrap().unwrap().assignee, Some(reserve.id));
        e.passes();
        assert_eq!(e.launches().len(), 2);
        next.assert_runs();
    }

    /// (T-953, `QM-A28`, `QM-A33`, m-2789) The host recreated on the same store, a task held on its
    /// member. The project's resume starts nothing of it. With the hold's proof recorded before the
    /// close, Try again starts it once, as a launch of this host's with a grant of its own; the old
    /// protection and its proof are left as they were, and neither the same request again, a
    /// message nor a pass starts another. With no proof, Try again is refused first, naming the
    /// task, and a fresh message from the person starts nothing. Seeded: the hold, its run's
    /// protection and its proof, through the ledger's own API, as the hold writes them. Observed:
    /// the start.
    #[tokio::test]
    async fn a_reopened_hold_starts_once_on_try_again_with_its_proof_and_not_without_it_seeded() {
        for proven in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let (rt, _) = file_runtime(tmp.path());
            let p = project_with_chief(&rt, tmp.path(), "p");
            let seat = member_on(&rt, &p, "seat", MemberRole::Worker, "mock", None, None);
            let key = routed_task_on(&rt, &p, &seat);
            let task = key.task.unwrap();
            let ledger = rt.board.ledger();
            let run = cf_ledger::StopRun {
                member_id: seat.id,
                task_id: key.task,
                pane_id: "fixture".into(),
                run_gen: 1,
                host_open: ledger.host_open(),
            };
            ledger.protect_stop(&run).unwrap();
            ledger
                .refusal_record(&cf_ledger::Refusal {
                    member_id: seat.id,
                    task_id: key.task,
                    kind: RefusalKind::Credit,
                    heading: "account out of credit".into(),
                    at_ms: NOW,
                    provider_reset_ms: None,
                    coverage: RefusalCoverage::Held(HeldWhy::NoBackup),
                    to_member_id: None,
                    told: false,
                    stage_id: None,
                })
                .unwrap();
            if proven {
                assert!(ledger.record_stop_proof(&run, NOW).unwrap());
            }
            let before = ledger.latest_stop(seat.id, key.task).unwrap();
            drop(rt);
            let (rt, _) = file_runtime(tmp.path());
            let ledger = rt.board.ledger();
            assert_ne!(ledger.host_open(), run.host_open);
            // Back paused, as a reopened project is: its resume alone starts nothing of it.
            rt.handle(None, Some("p"), None, None, BoardCall::ProjectResume).unwrap();
            rt.deliver();
            assert!(rt.slots().get(&key).is_none_or(|slot| slot.live.is_none()), "{proven}");
            let label = cf_proto::board::task_label(task);
            let start = BoardCall::MemberStart { name: "seat".into() };
            let say = BoardCall::Say { to: "seat".into(), body: "carry on".into(), task_id: Some(label.clone()) };
            if proven {
                let reply = rt.handle(None, Some("p"), None, Some("again"), start.clone()).unwrap();
                assert!(matches!(&reply, BoardReply::MemberStarted { failed: None, .. }), "{reply:?}");
                let (pane_id, pass) = {
                    let slots = rt.slots();
                    let live = slots[&key].live.as_ref().expect("started again");
                    (live.pane_id.clone(), live.grant.clone())
                };
                let grant = ledger.run_grant_lookup(&pass).unwrap().unwrap();
                assert_eq!((grant.member_id, grant.task_id, grant.revoked_at_ms), (seat.id, Some(task), None));
                assert_eq!(ledger.refusal(seat.id, Some(task)).unwrap(), None);
                assert_eq!(ledger.latest_stop(seat.id, key.task).unwrap(), before);
                assert_eq!(rt.handle(None, Some("p"), None, Some("again"), start).unwrap(), reply);
                rt.handle(None, Some("p"), None, None, say).unwrap();
                rt.deliver();
                assert_eq!(rt.slots()[&key].live.as_ref().map(|live| live.pane_id.clone()), Some(pane_id));
            } else {
                match rt.handle(None, Some("p"), None, None, start) {
                    Err(BoardError::Refused(why)) => assert!(why.contains(&label), "{why}"),
                    other => panic!("not refused: {other:?}"),
                }
                rt.handle(None, Some("p"), None, None, say).unwrap();
                rt.deliver();
                assert!(rt.slots().get(&key).is_none_or(|slot| slot.live.is_none()));
                assert!(ledger.task_held(task).unwrap());
                assert_eq!(ledger.latest_stop(seat.id, key.task).unwrap(), before);
            }
        }
    }

    /// The seat's question on its task, asked through its own terminal's grant (observed), as it
    /// waits with its coordinator: the Lead that gave the task.
    fn ask(e: &Ends, pane: &ControlledPane) -> cf_ledger::Message {
        let l = e.rt.board.ledger();
        let ask = BoardCall::Ask { question: "which way?".into(), task_id: Some(label(e)) };
        e.rt.handle(Some(&pane.pass), Some("p"), None, None, ask).unwrap();
        let question = l.unread_for_member(e.owner).unwrap().pop().expect("its question");
        assert_eq!((question.kind, question.from), (cf_proto::MessageKind::Question, Party::Member(e.seat)));
        assert_eq!((question.to, question.task_id), (Party::Member(e.owner), e.key.task));
        question
    }

    /// The answer `answered` gave: the seat's last unread message, to its task, in reply to
    /// `question`, from `by`; the question itself read.
    #[track_caller]
    fn the_answer(e: &Ends, question: &cf_ledger::Message, by: Party) -> i64 {
        let l = e.rt.board.ledger();
        let answer = l.message(*unread(e).last().expect("the answer waits")).unwrap().unwrap();
        assert_eq!((answer.kind, answer.from, answer.task_id), (cf_proto::MessageKind::Answer, by, e.key.task));
        assert_eq!((answer.reply_to, answer.body.as_str()), (Some(question.id), "this way"));
        assert!(l.message(question.id).unwrap().unwrap().read_at_ms.is_some());
        answer.id
    }

    /// (T-953, m-3186 #1, `QM-06`) The seat's own question on its task, asked before the hold, is
    /// answered after the hold's stop is proven, by its Lead or the person: that answer is a fresh
    /// message to the task, and starts it once. Its reply is the answer's, and the same request
    /// again gives that reply and starts nothing more; nor do passes. The answer waits after the
    /// message from before, in order; nobody is told anything new. Observed: the question, the
    /// hold's stop, the answer and the start. Seeded: the old message, and the Lead's grant.
    fn an_answer_after_the_proven_stop_starts_the_held_task_once(from_lead: bool) {
        let e = Ends::new(MemberRole::Worker);
        let l = e.rt.board.ledger();
        let old = e.queue(e.key, "written before the hold");
        let pane = e.pane(e.key);
        let question = ask(&e, &pane);
        fail_credit(&e, &pane);
        pane.assert_ended();
        assert!(l.latest_stop(e.seat, e.key.task).unwrap().unwrap().proven_at_ms.is_some());
        held(&e, &pane);
        e.passes();
        assert!(e.launches().is_empty());
        let (owner, person) = notes(&e);
        let pass = from_lead.then(|| pass_of(&e, e.owner));
        let answer = BoardCall::Answer { message_id: format!("m-{}", question.id), body: "this way".into() };
        let answered = e.rt.handle(pass.as_deref(), Some("p"), None, Some("A"), answer.clone()).unwrap();
        assert!(matches!(&answered, BoardReply::Message { .. }), "{answered:?}");
        let next = restarted_once(&e, &pane, 0);
        let by = if from_lead { Party::Member(e.owner) } else { Party::Person };
        let id = the_answer(&e, &question, by);
        assert_eq!(unread(&e), [old, id]);
        assert_eq!(e.rt.handle(pass.as_deref(), Some("p"), None, Some("A"), answer).unwrap(), answered);
        e.passes();
        assert_eq!(e.launches().len(), 1);
        next.assert_runs();
        assert_eq!(e.started(e.key).id, next.id);
        assert_eq!(unread(&e), [old, id]);
        // Only its question, answered, is read: nothing new was told.
        assert_eq!(notes(&e), (owner - 1, person));
    }

    #[tokio::test]
    async fn an_answer_from_its_lead_after_the_proven_stop_starts_the_held_task_once_observed() {
        an_answer_after_the_proven_stop_starts_the_held_task_once(true);
    }

    #[tokio::test]
    async fn an_answer_from_the_person_after_the_proven_stop_starts_the_held_task_once_observed() {
        an_answer_after_the_proven_stop_starts_the_held_task_once(false);
    }

    /// (T-953, m-3186 #1) An answer to the seat's question that wakes nothing: given before the
    /// hold's stop is confirmed, with that stop confirmed later (injected, then observed); given
    /// while the seat is stopped, or its project paused (then resumed); given before the hold. The
    /// answer keeps its reply and waits unread after the message from before; nothing starts, not
    /// with passes, the resume or the same request again. The person's own Start then starts the
    /// task once. (The person cannot dismiss a worker's question, which is its Lead's: no
    /// dismissal reaches a held worker.) Observed: the question, the hold's stop, the late proof
    /// and the start. Seeded: the old message, the Lead's grant.
    #[tokio::test]
    async fn an_answer_too_early_or_to_stopped_or_paused_work_wakes_nothing_later_observed() {
        for case in ["unproven", "stopped", "paused", "before"] {
            let e = Ends::new(MemberRole::Worker);
            let l = e.rt.board.ledger();
            let old = e.queue(e.key, "written before the hold");
            let pane = e.pane(e.key);
            let question = ask(&e, &pane);
            let pass = pass_of(&e, e.owner);
            let answer = BoardCall::Answer { message_id: format!("m-{}", question.id), body: "this way".into() };
            let give = || e.rt.handle(Some(&pass), Some("p"), None, Some("A"), answer.clone()).unwrap();
            let early = (case == "before").then(give);
            if case == "unproven" {
                inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
            }
            fail_credit(&e, &pane);
            pane.assert_ended();
            match case {
                "stopped" => {
                    e.stop();
                }
                "paused" => {
                    e.rt.set_paused(e.project.id, true);
                }
                _ => {}
            }
            let reply = match case {
                "before" => early.unwrap(),
                _ => give(),
            };
            assert!(matches!(&reply, BoardReply::Message { .. }), "{case}: {reply:?}");
            e.passes();
            match case {
                "paused" => {
                    e.call(BoardCall::ProjectResume).unwrap();
                }
                "unproven" => {
                    // Its end, confirmed late: that proof starts nothing by itself.
                    assert!(l.stop_unproven(e.seat, e.key.task).unwrap(), "{case}");
                    e.rt.seen_ended(&pane.id);
                    assert!(e.rt.end_leftovers(&pane.handle));
                    assert!(l.latest_stop(e.seat, e.key.task).unwrap().unwrap().proven_at_ms.is_some());
                }
                _ => {}
            }
            assert_eq!(e.rt.handle(Some(&pass), Some("p"), None, Some("A"), answer.clone()).unwrap(), reply);
            e.passes();
            assert!(e.launches().is_empty(), "{case}: {:?}", e.launches());
            let waiting = vec![old, the_answer(&e, &question, Party::Member(e.owner))];
            assert_eq!(unread(&e), waiting, "{case}");
            if case != "stopped" {
                held(&e, &pane);
            }
            assert_eq!(e.start().unwrap(), None, "{case}");
            restarted_once(&e, &pane, 0);
            assert_eq!(unread(&e), waiting, "{case}");
        }
    }

    /// (T-953, m-3186 #2) [`Ends`]'s seat on a board whose store is a file, for a second
    /// connection to it to make one of the board's writes fail (`file_runtime`), its own
    /// directory under the process's temporary one. Its chief and its Lead run as far as the board
    /// knows; the seat's terminals are [`Stand`]'s real children. Synthetic.
    struct OnFile {
        rt: Arc<BoardRuntime>,
        db: PathBuf,
        stand: Arc<Stand>,
        seat: cf_ledger::Member,
        owner: i64,
        key: PaneKey,
        _tmp: tempfile::TempDir,
    }

    impl OnFile {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let db = tmp.path().join("board.sqlite3");
            let stand = Arc::new(Stand::default());
            let mut rt = disk_runtime_with(tmp.path(), NOW, stand.clone());
            Arc::get_mut(&mut rt).unwrap().began = Instant::now() - Duration::from_secs(300);
            let project = project_of(&rt, tmp.path(), "p");
            let [_, owner] = [("chief", MemberRole::Chief), ("owner", MemberRole::Lead)].map(|(name, role)| {
                let id = member_on(&rt, &project, name, role, "stand", None, None).id;
                let live = dummy_live_pane(name, name, Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
                rt.slots().entry(PaneKey::own(id)).or_default().live = Some(live);
                id
            });
            let seat = member_on(&rt, &project, "seat", MemberRole::Worker, "stand", None, None);
            let key = routed_task_on(&rt, &project, &seat);
            rt.board.ledger().task_set_given_by(key.task.unwrap(), Some(owner)).unwrap();
            Self { rt, db, stand, seat, owner, key, _tmp: tmp }
        }

        fn label(&self) -> String {
            cf_proto::board::task_label(self.key.task.unwrap())
        }

        /// Something to read in the seat's task's terminal, from its Lead. Seeded.
        fn queue(&self, body: &str) -> i64 {
            let message = cf_ledger::NewMessage {
                project_id: self.seat.project_id,
                to: Party::Member(self.seat.id),
                from: Party::Member(self.owner),
                task_id: self.key.task,
                kind: cf_proto::MessageKind::Note,
                body,
                reply_to: None,
                subject_member_id: None,
            };
            self.rt.board.ledger().message_add(&message, 1).unwrap().id
        }

        /// The seat's task held for spent credit, with no backup, its hold's run (a synthetic one
        /// of this host's) proven ended. Seeded through the store's own calls.
        fn hold(&self) -> cf_ledger::StopProtection {
            let l = self.rt.board.ledger();
            let run = cf_ledger::StopRun {
                member_id: self.seat.id,
                task_id: self.key.task,
                pane_id: "the held run".into(),
                run_gen: 1,
                host_open: l.host_open(),
            };
            l.protect_stop(&run).unwrap();
            l.refusal_record(&cf_ledger::Refusal {
                member_id: self.seat.id,
                task_id: self.key.task,
                kind: RefusalKind::Credit,
                heading: "account out of credit".into(),
                at_ms: NOW,
                provider_reset_ms: None,
                coverage: RefusalCoverage::Held(HeldWhy::NoBackup),
                to_member_id: None,
                told: false,
                stage_id: None,
            })
            .unwrap();
            assert!(l.record_stop_proof(&run, NOW).unwrap());
            l.latest_stop(self.seat.id, self.key.task).unwrap().unwrap()
        }

        fn sql(&self, batch: &str) {
            rusqlite::Connection::open(&self.db).unwrap().execute_batch(batch).unwrap();
        }

        /// The end of the seat's own fact on its task fails at its write, until [`Self::let_go`]:
        /// the last write of the transaction that ends a hold with its start. Injected.
        fn keep_hold(&self) {
            self.sql(&format!(
                "CREATE TRIGGER keep_hold BEFORE DELETE ON refusals
                 WHEN OLD.member_id = {} AND OLD.task_id = {}
                 BEGIN SELECT RAISE(ABORT, 'injected: the hold is kept'); END;",
                self.seat.id,
                self.key.task.unwrap()
            ));
        }

        fn let_go(&self) {
            self.sql("DROP TRIGGER keep_hold;");
        }

        /// The grants of the seat's task's terminal still live.
        fn live_grants(&self) -> i64 {
            rusqlite::Connection::open(&self.db)
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM run_grants WHERE member_id = ?1 AND task_id = ?2 AND revoked_at_ms IS NULL",
                    [self.seat.id, self.key.task.unwrap()],
                    |row| row.get(0),
                )
                .unwrap()
        }

        fn unread(&self) -> Vec<i64> {
            self.rt.board.ledger().unread_for_member(self.seat.id).unwrap().iter().map(|m| m.id).collect()
        }

        /// How many unread notes its Lead and the person have.
        fn notes(&self) -> (usize, usize) {
            let l = self.rt.board.ledger();
            (l.unread_for_member(self.owner).unwrap().len(), l.unread_for_person(self.seat.project_id).unwrap().len())
        }

        fn call(&self, op: Option<&str>, call: BoardCall) -> Result<BoardReply, BoardError> {
            self.rt.handle(None, Some("p"), None, op, call)
        }

        fn error(&self) -> Option<String> {
            self.rt.slots().get(&self.key).and_then(|slot| slot.start_error.clone())
        }

        /// Kept as it was: the seat's own fact, the hold, the task on the seat.
        #[track_caller]
        fn still_held(&self, fact: &Option<cf_ledger::Refusal>) {
            let l = self.rt.board.ledger();
            let task = self.key.task.unwrap();
            assert_eq!(&l.refusal(self.seat.id, Some(task)).unwrap(), fact);
            assert!(l.task_held(task).unwrap());
            assert_eq!(l.task(task).unwrap().unwrap().assignee, Some(self.seat.id));
            assert!(self.rt.slots().get(&self.key).is_none_or(|slot| slot.live.is_none()));
        }
    }

    impl Drop for OnFile {
        fn drop(&mut self) {
            let ended: Vec<_> =
                self.rt.panes.list().iter().map(|pane| self.rt.panes.kill_and_wait(&pane.pane_id)).collect();
            if !std::thread::panicking() {
                assert!(ended.iter().all(|ended| *ended == Some(true)), "{ended:?}");
                let waiting = self.rt.unconfirmed_ends.lock().unwrap();
                assert!(waiting.is_empty(), "never asked for: {waiting:?}");
            }
        }
    }

    /// What a start that ran, but whose hold could not be ended with it, says: the task, the
    /// store's own error, and never the words of a launch that failed or of a task that awaits
    /// recovery.
    #[track_caller]
    fn hold_kept(f: &OnFile, why: &str) {
        assert!(why.contains(&f.label()), "{why}");
        assert!(why.contains("its hold could not be ended") && why.contains("injected: the hold is kept"), "{why}");
        for not in ["cf4-test-not-installed", "awaits recovery", "hold changed"] {
            assert!(!why.contains(not), "{why}");
        }
    }

    /// (T-953, m-3186 #2) The person's Try again (or a fresh message from the person) starts the
    /// held task, but the transaction that would end its hold with that start fails at its last
    /// write (injected). The run just started is taken back under its own stop protection: its
    /// grant revoked, its end awaited off the board's turn and proven (observed), and nothing of
    /// it runs. The hold, its fact, what waits unread and the notes are as they were; the reply is
    /// the call's own (the Start's names the task and the store's error, the message's is the
    /// message's, its terminal saying the same). Neither the same request again nor passes try
    /// again. Once that write can go through, the person's Try again starts it once, on that
    /// run's proof. Seeded: the hold and its proof, the old message.
    #[tokio::test]
    async fn a_start_whose_hold_cannot_be_ended_takes_its_run_back_and_keeps_the_hold_observed() {
        for by_message in [false, true] {
            let f = OnFile::new();
            let l = f.rt.board.ledger();
            let task = f.key.task.unwrap();
            let old = f.queue("written before the hold");
            let proof = f.hold();
            let fact = l.refusal(f.seat.id, Some(task)).unwrap();
            let told = f.notes();
            f.keep_hold();
            let (op, call) = if by_message {
                ("S", BoardCall::Say { to: "seat".into(), body: "carry on".into(), task_id: Some(f.label()) })
            } else {
                ("again", BoardCall::MemberStart { name: "seat".into() })
            };
            let reply = f.call(Some(op), call.clone()).unwrap();
            assert_eq!(f.stand.launch_count(), 1, "{by_message}: one launch");
            let error = f.error().expect("its terminal says why");
            let waiting = match &reply {
                BoardReply::Message { .. } if by_message => {
                    hold_kept(&f, &format!("{}'s terminal: {error}", f.label()));
                    let waiting = f.unread();
                    assert_eq!((waiting.len(), waiting[0]), (2, old));
                    waiting
                }
                BoardReply::MemberStarted { failed: Some(why), .. } if !by_message => {
                    hold_kept(&f, why);
                    assert_eq!(why, &format!("{}'s terminal: {error}", f.label()));
                    vec![old]
                }
                other => panic!("{by_message}: {other:?}"),
            };
            assert!(!error.contains("confirm"), "{error}");
            // Taken back under its own stop, and its end proven: nothing of it runs or may ask.
            let taken = l.latest_stop(f.seat.id, Some(task)).unwrap().expect("its own stop");
            assert_ne!(taken.id, proof.id);
            assert_eq!((taken.run.member_id, taken.run.task_id), (f.seat.id, Some(task)));
            assert_eq!(taken.run.host_open, l.host_open());
            assert!(taken.proven_at_ms.is_some(), "{taken:?}");
            assert!(f.rt.panes.get(&taken.run.pane_id).is_none());
            assert!(f.rt.slots().get(&f.key).is_none_or(|slot| slot.stop_guard.is_none()));
            assert!(f.rt.start_blocked(f.key).is_none());
            assert_eq!(f.live_grants(), 0);
            f.still_held(&fact);
            assert_eq!(f.unread(), waiting);
            assert_eq!(f.notes(), told);
            assert_eq!(f.call(Some(op), call).unwrap(), reply);
            f.rt.deliver();
            assert_eq!(f.stand.launch_count(), 1, "{by_message}");
            f.still_held(&fact);
            // Its run's end proven, and the write possible again: the person's Try again starts it
            // once, on that run's proof, which stays the latest.
            f.let_go();
            let again = f.call(Some("again2"), BoardCall::MemberStart { name: "seat".into() }).unwrap();
            assert!(matches!(&again, BoardReply::MemberStarted { failed: None, .. }), "{again:?}");
            assert_eq!(f.stand.launch_count(), 2);
            assert_eq!(l.refusal(f.seat.id, Some(task)).unwrap(), None);
            assert!(!l.task_held(task).unwrap());
            assert_eq!(l.latest_stop(f.seat.id, Some(task)).unwrap().as_ref(), Some(&taken));
            assert_eq!(f.live_grants(), 1);
            f.rt.deliver();
            assert_eq!(f.stand.launch_count(), 2);
            assert_eq!(f.unread(), waiting);
        }
    }

    /// (T-953, m-3186 #2) As above, by the person's Try again, but the end of the run taken back
    /// is not confirmed (injected, as that end is awaited off the board's turn). That run is held
    /// by its own unproven stop: neither the person's Start (refused first, naming the task), a
    /// fresh message, the same request again nor passes start anything or give it work, and the
    /// hold's older proof releases nothing; the reply names the task, the store's error and the
    /// unconfirmed stop. Its end confirmed late (observed) starts nothing by itself; the person's
    /// Try again then starts the task once. Seeded: the hold and its proof, the old message.
    #[tokio::test]
    async fn a_run_taken_back_whose_end_is_not_confirmed_holds_all_until_its_proof_injected() {
        let f = OnFile::new();
        let l = f.rt.board.ledger();
        let task = f.key.task.unwrap();
        let old = f.queue("written before the hold");
        let proof = f.hold();
        let fact = l.refusal(f.seat.id, Some(task)).unwrap();
        let told = f.notes();
        f.keep_hold();
        let start = BoardCall::MemberStart { name: "seat".into() };
        let (ready, readied) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let (rt, call) = (Arc::clone(&f.rt), start.clone());
        let caller = std::thread::spawn(move || {
            let mut reply = None;
            with_delayed_result(ready, released, || {
                reply = Some(rt.handle(None, Some("p"), None, Some("again"), call));
            });
            reply.unwrap()
        });
        readied.recv_timeout(PATIENCE).expect("the run taken back is ended under its own stop");
        let (pane_id, run_gen, _) = Snapshot::of(&f.rt, f.key).stop_guard.expect("its end awaited");
        inject_unconfirmed(&f.rt, &pane_id, run_gen);
        release.send(()).unwrap();
        let reply = caller.join().unwrap().unwrap();
        let BoardReply::MemberStarted { failed: Some(why), .. } = &reply else { panic!("{reply:?}") };
        hold_kept(&f, why);
        assert!(why.contains("could not be confirmed stopped"), "{why}");
        assert_eq!(f.error().map(|error| format!("{}'s terminal: {error}", f.label())).as_ref(), Some(why));
        assert_eq!(f.stand.launch_count(), 1);
        assert_eq!(Snapshot::of(&f.rt, f.key).stop_guard, Some((pane_id.clone(), run_gen, true)));
        let taken = l.latest_stop(f.seat.id, Some(task)).unwrap().expect("its own stop");
        assert_ne!(taken.id, proof.id);
        assert_eq!(
            (taken.run.pane_id.as_str(), taken.run.run_gen, taken.proven_at_ms),
            (pane_id.as_str(), run_gen, None)
        );
        assert!(l.stop_unproven(f.seat.id, Some(task)).unwrap());
        assert_eq!(f.live_grants(), 0);
        f.still_held(&fact);
        // The write could go through now: what holds the task is that run's unconfirmed end.
        f.let_go();
        match f.call(None, start.clone()) {
            Err(BoardError::Refused(refused)) => assert!(refused.contains(&f.label()), "{refused}"),
            other => panic!("not refused: {other:?}"),
        }
        let say = BoardCall::Say { to: "seat".into(), body: "carry on".into(), task_id: Some(f.label()) };
        let said = f.call(Some("S"), say).unwrap();
        assert!(matches!(&said, BoardReply::Message { .. }), "{said:?}");
        assert_eq!(f.call(Some("again"), start.clone()).unwrap(), reply);
        f.rt.deliver();
        assert_eq!(f.stand.launch_count(), 1);
        f.still_held(&fact);
        let waiting = f.unread();
        assert_eq!((waiting.len(), waiting[0]), (2, old));
        assert_eq!(f.notes(), told);
        // Its end, confirmed late: that starts nothing by itself; the person's Try again does, once.
        let handle = f.rt.slots()[&f.key].guarded_tree.as_ref().map(|tree| Arc::clone(&tree.pane)).unwrap();
        f.rt.seen_ended(&pane_id);
        assert!(f.rt.end_leftovers(&handle));
        assert!(f.rt.start_blocked(f.key).is_none());
        let proven = l.latest_stop(f.seat.id, Some(task)).unwrap().unwrap();
        assert_eq!(proven.id, taken.id);
        assert!(proven.proven_at_ms.is_some());
        f.rt.deliver();
        assert_eq!(f.stand.launch_count(), 1);
        f.still_held(&fact);
        let again = f.call(Some("again2"), start).unwrap();
        assert!(matches!(&again, BoardReply::MemberStarted { failed: None, .. }), "{again:?}");
        assert_eq!(f.stand.launch_count(), 2);
        assert_eq!(l.refusal(f.seat.id, Some(task)).unwrap(), None);
        assert_eq!(f.live_grants(), 1);
        assert_eq!(f.unread(), waiting);
        assert_eq!(f.notes(), told);
    }

    /// (T-953, m-3186 #1) The Lead's answer to the seat's question, given after the hold's stop is
    /// proven, whose call is rolled back at its receipt's write (injected): nothing of it is kept,
    /// the question still waits unanswered, and nothing starts, not with passes either. Given
    /// again once that write goes through, the same answer starts the task once, and again gives
    /// its reply and starts nothing more. Seeded: the question (the board's own call, as the
    /// seat), the hold and its proof, the Lead's grant. Observed: the start.
    #[tokio::test]
    async fn an_answer_rolled_back_with_its_receipt_starts_nothing_and_once_kept_starts_the_task_once_injected() {
        let f = OnFile::new();
        let l = f.rt.board.ledger();
        let task = f.key.task.unwrap();
        let question = f.rt.board.ask(&cf_engine::Caller::Member(f.seat.clone()), Some(task), "which way?").unwrap();
        assert_eq!((question.to, question.task_id), (Party::Member(f.owner), Some(task)));
        f.hold();
        let fact = l.refusal(f.seat.id, Some(task)).unwrap();
        let pass = format!("{GRANT_PREFIX}{}-{}", f.owner, Uuid::new_v4());
        l.run_grant_issue(&pass, f.owner, None, 1, NOW).unwrap();
        f.sql(
            "CREATE TRIGGER lose_receipt BEFORE INSERT ON operation_receipts
             BEGIN SELECT RAISE(ABORT, 'injected: no receipt'); END;",
        );
        let answer = BoardCall::Answer { message_id: format!("m-{}", question.id), body: "this way".into() };
        let lost = f.rt.handle(Some(&pass), Some("p"), None, Some("A"), answer.clone());
        assert!(lost.is_err(), "{lost:?}");
        assert_eq!(f.stand.launch_count(), 0);
        assert!(l.message(question.id).unwrap().unwrap().read_at_ms.is_none());
        assert!(f.unread().is_empty());
        f.rt.deliver();
        assert_eq!(f.stand.launch_count(), 0);
        f.still_held(&fact);
        f.sql("DROP TRIGGER lose_receipt;");
        let answered = f.rt.handle(Some(&pass), Some("p"), None, Some("A"), answer.clone()).unwrap();
        assert!(matches!(&answered, BoardReply::Message { .. }), "{answered:?}");
        assert_eq!(f.stand.launch_count(), 1);
        assert_eq!(l.refusal(f.seat.id, Some(task)).unwrap(), None);
        assert_eq!(f.live_grants(), 1);
        let waiting = f.unread();
        let given = l.message(waiting[0]).unwrap().unwrap();
        assert_eq!((waiting.len(), given.kind, given.reply_to), (1, cf_proto::MessageKind::Answer, Some(question.id)));
        assert_eq!(f.rt.handle(Some(&pass), Some("p"), None, Some("A"), answer).unwrap(), answered);
        f.rt.deliver();
        assert_eq!(f.stand.launch_count(), 1);
        assert_eq!(f.unread(), waiting);
    }
}

/// A worker's task left in an ordinary error (its harness's own, with no backup to move it to),
/// and the person's Try again for it: due once. Observed.
#[cfg(unix)]
fn tried_again_in_an_ordinary_error(e: &teardown::Ends) -> teardown::ControlledPane {
    let pane = e.pane(e.key);
    let seq = e.live(e.key, |live| {
        live.telling.status(1, Some(ProgramState::Error));
        live.error_seq
    });
    e.rt.error_stood(e.key, &pane.id, seq, Some("model not found".to_owned()), (None, None));
    assert!(e.rt.quota_recoveries_due().is_empty());
    assert_eq!(e.start().unwrap(), None);
    assert_eq!(e.rt.quota_recoveries_due(), [(e.key, pane.id.clone())]);
    pane.assert_runs();
    pane
}

/// `QM-11`, T-700: the person's Try again for a worker's task left in an ordinary error. Its run
/// is taken under its own stop protection, the test's own child ended for real and its end
/// proven, and only then is its terminal started again, once, on its own conversation. Cut off in
/// its task with nothing to read, it is written one line; with a message waiting, none on top.
/// The same recovery again and later passes start nothing more. Observed: the stop and the start
/// of real children. Injected: nothing.
#[cfg(unix)]
#[tokio::test]
async fn try_again_after_an_ordinary_error_ends_its_run_for_real_and_starts_it_once_on_its_conversation_observed() {
    for waits in [false, true] {
        let e = teardown::Ends::new(MemberRole::Worker);
        let l = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        if waits {
            e.queue(e.key, "go on");
        }
        let pane = tried_again_in_an_ordinary_error(&e);
        let waiting = || e.rt.board.waiting_for(e.seat, e.key.task).unwrap();
        let before = waiting();
        assert!(e.rt.recover_after_quota_rest(e.key, &pane.id), "{waits}");
        pane.assert_ended();
        let stop = l.latest_stop(e.seat, Some(task)).unwrap().expect("its stop");
        assert_eq!((stop.run.pane_id.as_str(), stop.run.run_gen), (pane.id.as_str(), pane.run_gen));
        assert!(stop.proven_at_ms.is_some());
        assert!(l.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_some());
        assert_eq!(e.rt.start_blocked(e.key), None);
        assert_eq!(waiting() - before, if waits { 0 } else { 1 }, "{waits}");
        assert!(e.launches().is_empty());
        e.passes();
        let again = teardown::Launched { task: Some(task.to_string()), takes_up: Some(e.conversation(e.key)) };
        assert_eq!(e.launches(), std::slice::from_ref(&again), "{waits}");
        let next = e.started(e.key);
        next.assert_runs();
        assert!(next.id != pane.id && next.run_gen > pane.run_gen);
        assert!(!e.rt.recover_after_quota_rest(e.key, &pane.id));
        e.passes();
        assert_eq!(e.launches(), [again]);
        next.assert_runs();
    }
}

/// The same Try again, its run's end not confirmed: the stop of its real child ran in full, and
/// then that one result alone was reported as not confirmed. Its terminal stays held by that
/// stop, unproven, with nothing started there and its unread, task, conversation and counts as
/// they were, and no line written. Later passes, the same recovery again and the person's Start
/// start nothing. Observed: the stop of a real child. Injected: its result, after it was reaped.
#[cfg(unix)]
#[tokio::test]
async fn try_again_after_an_ordinary_error_whose_end_is_not_confirmed_starts_nothing_injected() {
    let e = teardown::Ends::new(MemberRole::Worker);
    let pane = tried_again_in_an_ordinary_error(&e);
    let before = teardown::Snapshot::of(&e.rt, e.key);
    teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
    assert!(!e.rt.recover_after_quota_rest(e.key, &pane.id));
    pane.assert_ended();
    let held = |e: &teardown::Ends| {
        let now = teardown::Snapshot::of(&e.rt, e.key);
        teardown::assert_kept(&before, &now);
        assert_eq!(now.stop_guard, Some((pane.id.clone(), pane.run_gen, true)));
        assert_eq!(now.pane(e.key), None);
        assert!(e.rt.start_blocked(e.key).is_some());
        let stop = e.rt.board.ledger().latest_stop(e.seat, e.key.task).unwrap().expect("its stop");
        assert_eq!((stop.run.pane_id.as_str(), stop.proven_at_ms), (pane.id.as_str(), None));
        assert!(e.launches().is_empty());
    };
    held(&e);
    e.passes();
    assert!(!e.rt.recover_after_quota_rest(e.key, &pane.id));
    assert!(e.start().is_err());
    e.passes();
    held(&e);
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
        subject_member_id: None,
    };
    rt.board.ledger().message_add(&message, 5).unwrap();
    assert!(rt.next_unread(key).is_some());
}

#[tokio::test]
async fn a_coordinator_tried_again_with_nothing_to_read_is_recovered_by_the_first_message_that_comes() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(NamedHarness("shared"))]);
    let p = project_of(&rt, tmp.path(), "p");
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "shared", None, None);
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "shared", None, None);
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let (lead_key, chief_key) = (PaneKey::own(lead.id), PaneKey::own(chief.id));
    let pane = |key: PaneKey| format!("p{}", key.member);
    for key in [lead_key, chief_key] {
        rt.slots().insert(key, TerminalSlot { live: Some(errored_pane(&pane(key), true)), ..Default::default() });
    }

    // Tried again with nothing to read: it waits for what comes, and sets no deadline (the
    // pass would find nothing each time it woke).
    assert_eq!(rt.quota_recoveries_due(), []);
    for key in [lead_key, chief_key] {
        assert_eq!((armed(&rt, key), latched(&rt, key)), (false, true), "{key:?}");
    }
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(1_000), Instant::now()), None);
    // Still nothing: it waits on.
    assert_eq!(rt.quota_recoveries_due(), []);
    assert!(latched(&rt, lead_key) && latched(&rt, chief_key));
    // A report other than an error forgets it.
    rt.reported(chief_key, &pane(chief_key), Some((ProgramState::Idle, None)));
    assert!(!latched(&rt, chief_key));
    let mut again = errored_pane("p-chief-again", false);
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
}

#[tokio::test]
async fn a_worker_cut_off_in_its_task_with_nothing_to_read_is_due_for_its_try_again() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(NamedHarness("shared"))]);
    let p = project_with_chief(&rt, tmp.path(), "p");
    let worker = |name: &str| {
        let member = member_on(&rt, &p, name, MemberRole::Worker, "shared", None, None);
        routed_task_on(&rt, &p, &member)
    };
    let (mid, replaced, waited, started, rests_again) =
        (worker("w1"), worker("w2"), worker("w3"), worker("w4"), worker("w5"));
    unread_in(&rt, &p, waited);
    rt.board.record_cooldown(started.member, NOW + 3_600_000, "spent").unwrap();
    let pane = |key: PaneKey| format!("p{}", key.member);
    // Each asked for by a Try again but `started`, whose hold stands.
    for (key, due) in [(mid, true), (replaced, true), (waited, true), (started, false), (rests_again, true)] {
        rt.slots().insert(key, TerminalSlot { live: Some(errored_pane(&pane(key), due)), ..Default::default() });
    }
    let waiting = |key: PaneKey| rt.board.waiting_for(key.member, key.task).unwrap();

    // Its task under way and nothing to read: due all the same.
    let mut found = rt.quota_recoveries_due();
    found.sort_by_key(|(key, _)| key.member);
    let keys: Vec<PaneKey> = found.iter().map(|(key, _)| *key).collect();
    assert_eq!(keys, [mid, replaced, waited, rests_again]);

    // Selection only: none of these has a run of the board's, so none is ever taken as ended,
    // nor written to. Ended for real, with one line or none on top: [`try_again_after_an_ordinary_error_ends_its_run_for_real_and_starts_it_once_on_its_conversation_observed`].
    for key in [mid, waited] {
        assert!(!rt.recover_after_quota_rest(key, &pane(key)));
        assert!(rt.slots().get(&key).unwrap().live.is_some());
    }
    assert_eq!((waiting(mid), waiting(waited)), (0, 1));
    // A terminal the person started again meanwhile: not ended, nor written to.
    rt.slots().get_mut(&replaced).unwrap().live = Some(errored_pane("p-started-by-the-person", false));
    assert!(!rt.recover_after_quota_rest(replaced, &pane(replaced)));
    assert_eq!(waiting(replaced), 0);
    // Held again before it was ended: left as it is, and not armed for when that hold ends.
    rt.board.record_cooldown(rests_again.member, NOW + 60_000, "spent again").unwrap();
    assert!(!rt.recover_after_quota_rest(rests_again, &pane(rests_again)));
    assert!(!armed(&rt, rests_again));
    assert!(rt.slots().get(&rests_again).unwrap().live.is_some());
    assert_eq!(waiting(rests_again), 0);

    // "Try again now": due at once.
    assert_eq!(rt.quota_recoveries_due(), []);
    rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "w4".to_owned() }).unwrap();
    assert_eq!(rt.quota_recoveries_due(), [(started, pane(started))]);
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
                        subject_member_id: None,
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
                            subject_member_id: None,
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
            subject_member_id: None,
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
                    subject_member_id: None,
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
        // What the empty first read carried, given again with this turn's first message.
        assert_eq!(
            standing.as_deref(),
            Some("previous interruption\n\nYour team as it stands:\n@chief: chief on mock")
        );
        assert!(brief.is_some());
        assert_eq!(rt.next_unread(key), Some(b));
        assert_eq!(ledger.turn_under_way(chief.id).unwrap(), Some((10_000, Some(a), 0)));
        // Only a Done that ends an observed Working holds delivery for its record. Idle,
        // withdrawal and a Done without Working end the turn with no such check.
        let held = || rt.slots()[&key].live.as_ref().unwrap().refusal_check;
        let done = match end {
            "idle" => rt.record_report(key, "pane", Some((ProgramState::Idle, None))),
            "withdrawn" => rt.record_report(key, "pane", None),
            _ => rt.record_report(key, "pane", Some((ProgramState::Done, None))),
        };
        assert_eq!((done.is_some(), held()), (end == "done", end == "done"), "{end}");
        assert_eq!(ledger.turn_under_way(chief.id).unwrap(), None, "{end}");
        if end == "withdrawn" {
            report(ProgramState::Idle);
        }
        if let Some(done) = done {
            // B is due, yet nothing is written nor an attempt spent before A's end is settled.
            let telling = || rt.slots()[&key].live.as_ref().unwrap().telling.clone();
            let before = telling();
            rt.step(key);
            assert!(!path.exists(), "{end}: B written before A's turn end was settled");
            assert_eq!(telling(), before, "{end}: an attempt was spent while held");
            assert_eq!(rt.next_unread(key), Some(b));
            // Settled: not refused.
            rt.turn_ended_as_known(done, None, None, None);
            assert!(!held(), "{end}");
            assert!(!path.exists(), "{end}: settling writes nothing itself");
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
        let p = project_with_chief(&rt, tmp.path(), "p");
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
    disk_runtime_with(dir, 10_000, Arc::new(MockHarness("mock")))
}

/// A host on the board store of `dir`, made where there is none yet.
pub(super) fn disk_runtime_with(dir: &Path, now_ms: u64, harness: Arc<dyn Harness>) -> Arc<BoardRuntime> {
    let path = dir.join("board.sqlite3");
    let cfg = BoardConfig {
        ledger_path: path.clone(),
        launches_root: dir.join("launches"),
        cf4: PathBuf::from("/usr/bin/true"),
        env: Env::from_pairs([("HOME", dir.as_os_str().to_os_string())]),
        harnesses: vec![harness],
        leftovers: Leftovers::End,
        #[cfg(feature = "fault-inject")]
        crash_at: None,
    };
    BoardRuntime::open_with(
        Ledger::open(&path).unwrap(),
        Arc::new(ManualClock::at(now_ms)),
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
    let p = project_with_chief(&rt, tmp.path(), "p");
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
                // Its Done: a standing seat's turn end waits, as a task's does, for its record
                // to say whether it was refused. Nothing is told to it meanwhile.
                let held = || rt.slots()[&key].live.as_ref().unwrap().refusal_check;
                let end = rt.record_report(key, "pane", Some((ProgramState::Done, None))).expect("its turn ended");
                assert!(held());
                rt.step_at(key, || at);
                assert!(!path.exists(), "nothing written before its end is settled");
                // Settled: not refused.
                rt.turn_ended_as_known(end, None, None, None);
                assert!(!held());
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
    if matches!(door, DeliveryDoor::Command { .. }) {
        assert!(live.telling.thread_proved("ready", cf_engine::Proof::Call));
    } else {
        live.telling.session("ready");
    }
    live.door = door;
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
    assert!(rt.slots()[&key].live.as_ref().unwrap().command_running());
    rt.reported(key, "pane", Some((ProgramState::Working, None)));
    if newer {
        rt.reported(key, "pane", Some((ProgramState::Idle, None)));
        rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Inbox).unwrap();
    }
    rt.wake.notified().await;
    assert_eq!(std::fs::read_to_string(pipe).unwrap(), "failed\n");
    rt.wake.notified().await;
    assert!(!rt.slots()[&key].live.as_ref().unwrap().command_running());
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
    let p = project_with_chief(&rt, tmp.path(), "p");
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
    let p = project_with_chief(&rt, tmp.path(), "p");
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
    let finish = BoardCall::TaskFinish { task_id: None, result: "done".into(), outcome: None, memory: None };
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
    assert!(rt.slots()[&key].live.as_ref().unwrap().command_running());
    rt.reported(key, "pane", Some((ProgramState::Done, None)));
    assert_eq!(rt.board.ledger().turn_under_way(key.member).unwrap(), None);
    assert!(!queued.exists());
    assert_eq!(drain_fifo(pipe), "ready\n");
    let finished = || async {
        tokio::time::timeout(Duration::from_secs(6), async {
            while rt.slots()[&key].live.as_ref().unwrap().command_running() {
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
    // Its Done holds the Chief's delivery until its record says it was not refused.
    let held = || rt.slots()[&key].live.as_ref().unwrap().refusal_check;
    let done = rt.record_report(key, "pane", Some((ProgramState::Done, None))).expect("A's turn ended");
    assert!(held());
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
    // Held: not even its due retry is written, and no attempt is spent.
    let telling = || rt.slots()[&key].live.as_ref().unwrap().telling.clone();
    let before = telling();
    assert_eq!(deliveries.map(&pickup), [false; 4], "held, checked at {deliveries:?}");
    assert_eq!(telling(), before, "an attempt was spent while held");
    assert!(held());
    // Settled: not refused. The reservation keeps its own timing.
    rt.turn_ended_as_known(done, None, None, None);
    assert!(!held());
    assert!(!path.exists(), "settling writes nothing itself");
    assert_eq!(deliveries.map(&pickup), [false, false, true, false], "B reserved at {at:?}, checked at {deliveries:?}");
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
        // Its Done holds the Chief's delivery until its record says it was not refused.
        let held = || rt.slots()[&key].live.as_ref().unwrap().refusal_check;
        let done = rt.record_report(key, "pane", Some((ProgramState::Done, None))).expect("A's turn ended");
        assert!(held(), "read: {read}");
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
        let telling = || rt.slots()[&key].live.as_ref().unwrap().telling.clone();
        if read {
            std::fs::remove_file(&path).unwrap();
            let newer_receipt_kept = || {
                let slots = rt.slots();
                let live = slots[&key].live.as_ref().unwrap();
                assert_eq!(live.early_read.unwrap().message_id, b);
                assert!(live.telling.at_rest(settled.as_u64()), "a late completion restored pickup grace");
            };
            newer_receipt_kept();
            assert_eq!(rt.next_unread(key), None);
            // Settled: not refused. B's receipt stands, and nothing is due to be written.
            rt.turn_ended_as_known(done, None, None, None);
            assert!(!held());
            newer_receipt_kept();
            rt.step_at(key, || settled);
            assert!(!path.exists());
            newer_receipt_kept();
        } else {
            std::fs::remove_dir(&path).unwrap();
            std::fs::remove_file(partial).unwrap();
            assert_eq!(rt.next_unread(key), Some(b));
            // Held: neither the initial attempt nor its retry is written or spent.
            let before = telling();
            for delay in [0, 10_000, 20_000] {
                rt.step_at(key, || settled.saturating_add_ms(delay));
                assert!(!path.exists(), "held, +{delay}");
            }
            assert_eq!(telling(), before, "an attempt was spent while held");
            assert!(held());
            // Settled: not refused. Both the initial attempt and its retry are still available.
            rt.turn_ended_as_known(done, None, None, None);
            assert!(!held());
            assert!(!path.exists(), "settling writes nothing itself");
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

/// The tests above settle a Chief's Done by hand (`record_report`, then `turn_ended_as_known`).
/// Here its Done is reported as its harness reports it, and the host's own record reader
/// settles it, in real time, for a mock harness with no record in the test's private home:
/// waited for on the board's wake signal, within a bound. A settlement left from an earlier
/// Done, overtaken by a newer Working, releases nothing.
#[tokio::test]
async fn a_chiefs_reported_done_holds_delivery_until_its_record_reader_settles() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let key = PaneKey::own(chief.id);
    let ledger = rt.board.ledger();
    ledger.run_grant_issue("rg-chief", chief.id, None, 1, 10_000).unwrap();
    let path = tmp.path().join("line");
    let mut live = dummy_live_pane("pane", "rg-chief", Telling::new(Way::File, 0, 0));
    live.door = DeliveryDoor::File { path: path.clone() };
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
    let report = |state| rt.reported(key, "pane", Some((state, None)));
    let read = || rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Inbox).unwrap();
    let held = || rt.slots()[&key].live.as_ref().unwrap().refusal_check;
    let telling = || rt.slots()[&key].live.as_ref().unwrap().telling.clone();
    report(ProgramState::Idle);
    unread_in(&rt, &p, key);
    let a = rt.next_unread(key).unwrap();
    assert!(matches!(read(), BoardReply::Inbox { again: false, messages, .. }
        if messages[0].id == cf_proto::board::message_label(a)));
    unread_in(&rt, &p, key);
    let b = rt.next_unread(key).unwrap();
    report(ProgramState::Working);
    assert_eq!(ledger.turn_under_way(chief.id).unwrap(), Some((10_000, Some(a), 0)));

    // A's Done, whose settlement comes late: a newer Working overtakes it.
    let stale = rt.record_report(key, "pane", Some((ProgramState::Done, None))).expect("A's turn ended");
    assert!(held());
    report(ProgramState::Working);
    assert!(!held());
    assert_eq!(ledger.turn_under_way(chief.id).unwrap(), Some((10_000, None, 0)));
    // That turn's Done, as reported: the host's reader is spawned for it alone.
    let reported_at = Instant::now();
    report(ProgramState::Done);
    assert!(held());
    assert_eq!(ledger.turn_under_way(chief.id).unwrap(), None);
    rt.turn_ended_as_known(stale, None, None, None);
    assert!(held(), "a stale settlement released a newer check");
    let before = telling();
    rt.step(key);
    assert!(!path.exists(), "B written before its Done was settled");
    assert_eq!(telling(), before, "an attempt was spent while held");

    // The reader looks after `REFUSAL_LOOK`, and may wait `RECORD_FLUSH_WAIT` once.
    tokio::time::timeout(Duration::from_secs(10), async {
        while held() {
            rt.wake.notified().await;
        }
    })
    .await
    .expect("its record reader settled the Done");
    assert!(reported_at.elapsed() >= REFUSAL_LOOK, "settled before its reader looked");
    assert!(!path.exists(), "settling writes nothing itself");
    assert_eq!(rt.next_unread(key), Some(b));
    rt.step(key);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text::pointer(false));
    std::fs::remove_file(&path).unwrap();
    rt.step(key);
    assert!(!path.exists(), "B written twice within its pickup grace");
    report(ProgramState::Working);
    assert!(matches!(read(), BoardReply::Inbox { again: false, messages, .. }
        if messages[0].id == cf_proto::board::message_label(b)));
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
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let (a, b) = (routed_task_on(&rt, &p, &w), routed_task_on(&rt, &p, &w));
    unread_in(&rt, &p, a);
    unread_in(&rt, &p, b);
    let id = rt.next_unread(b).unwrap();
    let ledger = rt.board.ledger();
    ledger.run_grant_issue("rg-b", w.id, b.task, 1, 10_000).unwrap();
    let mut telling = Telling::new(Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 }, 0, 0);
    assert!(telling.thread_proved("one", cf_engine::Proof::Call));
    telling.status(0, Some(ProgramState::Idle));
    let token = telling.command_started(id);
    let mut live = dummy_live_pane("pane", "rg-b", telling);
    live.set_command_running(true);
    rt.slots().insert(b, TerminalSlot { live: Some(live), ..Default::default() });
    ledger.turn_cut(w.id, 10_000, rt.next_unread(a), text::CutBy::Host.code()).unwrap();
    assert!(matches!(rt.handle(Some("rg-b"), Some("p"), None, None, BoardCall::Inbox),
        Err(BoardError::Refused(reason)) if reason.contains("another task")));
    ledger.turn_ended(w.id).unwrap();
    assert_eq!(rt.next_unread(b), Some(id));
    let mut telling = rt.slots()[&b].live.as_ref().unwrap().telling.clone();
    assert!(!telling.command_ended(1_000, token, cf_engine::Outcome::Exit(true)));
    assert_eq!(
        telling.next(1_001, Some(id), false),
        Step::Run { session: "one".into(), upto: id, selection: telling.selection() }
    );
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
            ("a command running", |l| l.set_command_running(true), |l| l.set_command_running(false)),
            ("a refusal looked for", |l| l.refusal_check = true, |l| l.refusal_check = false),
            ("an error looked at", |l| l.error_check = true, |l| l.error_check = false),
            ("a Try again", |l| l.quota_recover_now = true, |l| l.quota_recover_now = false),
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
                Box::new(|| ledger.pending_handoff_seed_legacy(task, e.seat, e.owner, "quota", NOW).unwrap()),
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
                    rt.board
                        .ledger()
                        .pending_handoff_seed_legacy(key.task.unwrap(), key.member, to, "quota", NOW)
                        .unwrap();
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
        assert!(
            matches!(e.call(seat_switch("plain", false, fresh)), Ok(BoardReply::MemberSwitched { member, moves, .. })
            if member.switching_to.is_some() && moves.is_empty())
        );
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

    /// Launches of the worker's task terminal (a Resume starts the Chief as well).
    fn worker_launches(e: &Ends) -> usize {
        e.launches().iter().filter(|launch| launch.task.is_some()).count()
    }

    /// Injected results not yet used up, of this run's.
    fn injections_left(e: &Ends, pane: &ControlledPane) -> usize {
        let waiting = e.rt.unconfirmed_ends.lock().unwrap();
        waiting.iter().filter(|(id, run_gen)| *id == pane.id && *run_gen == pane.run_gen).count()
    }

    /// Ends nobody's but this run's own do not release it: an older generation, another pane,
    /// the same pane under a sibling key, or another pane seen to be gone.
    fn others_release_nothing(e: &Ends, pane: &ControlledPane, sibling: PaneKey) {
        let before = Snapshot::of(&e.rt, e.key).stop_guard;
        assert!(before.is_some());
        e.rt.stop_guard_end(e.key, &pane.id, pane.run_gen - 1, true);
        e.rt.stop_guard_end(e.key, "another", pane.run_gen, true);
        e.rt.stop_guard_end(sibling, &pane.id, pane.run_gen, true);
        e.rt.seen_ended("another");
        assert_eq!(Snapshot::of(&e.rt, e.key).stop_guard, before);
        assert!(e.rt.start_blocked(e.key).is_some());
        assert!(e.rt.start_blocked(sibling).is_none());
    }

    /// A lost link's run taken, and the project closed before its end is confirmed. Close's
    /// sweep of the worker's task is the one that ends it, and its one result is reported as
    /// unconfirmed. The own terminal's sweep after it leaves another key's guarded run alone,
    /// so it neither uses a second result nor releases anything. The original waiter's own
    /// confirmed result then releases just that run's guard; nothing starts until the
    /// person's Start.
    #[tokio::test]
    async fn project_close_before_confirmation_injected() {
        let (e, pane, at) = due(MemberRole::Worker);
        let sibling = PaneKey::own(e.seat);
        let taken = e.rt.take_lost_link(e.key, &pane.id, pane.run_gen, at).unwrap();
        let open = incident(&e).unwrap();
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        assert!(!close_project(&e));
        pane.assert_ended();
        assert_eq!(injections_left(&e, &pane), 0, "Close's own sweep used its result");
        // Still the original run's, still awaited: neither sweep released it.
        assert_eq!(Snapshot::of(&e.rt, e.key).stop_guard, Some((pane.id.clone(), pane.run_gen, false)));
        assert!(e.rt.pane_program(&pane.id).is_some(), "kept until its own end is confirmed");
        others_release_nothing(&e, &pane, sibling);
        resume_held(&e, open);
        assert!(e.rt.start_blocked(e.key).is_some(), "blocked through Resume");
        e.rt.end_lost_link(&taken);
        assert_eq!(Snapshot::of(&e.rt, e.key).stop_guard, None);
        assert!(e.rt.start_blocked(e.key).is_none());
        assert!(e.rt.pane_program(&pane.id).is_none());
        assert!(!e.slot(e.key, |slot| slot.link_start_owed));
        resume_held(&e, open);
        assert_eq!(worker_launches(&e), 0, "{:?}", e.launches());
        assert_eq!(e.start().unwrap(), None);
        assert_eq!(worker_launches(&e), 1, "{:?}", e.launches());
        e.started(e.key).assert_runs();
    }

    /// The same, with the original waiter's own result reported as unconfirmed too. Its guard
    /// stays, now unconfirmed, through later passes, the person's Start and Resume, and no end
    /// but that run's own releases it. Only a later confirmed end of that run, seen on its
    /// pinned handle, lets it start, and then by the person's Start alone.
    #[tokio::test]
    async fn project_close_and_its_own_wait_unconfirmed_injected() {
        let (e, pane, at) = due(MemberRole::Worker);
        let sibling = PaneKey::own(e.seat);
        let taken = e.rt.take_lost_link(e.key, &pane.id, pane.run_gen, at).unwrap();
        let open = incident(&e).unwrap();
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        assert!(!close_project(&e));
        pane.assert_ended();
        assert_eq!(injections_left(&e, &pane), 1, "one Close sweep alone looked at the run");
        assert_eq!(Snapshot::of(&e.rt, e.key).stop_guard, Some((pane.id.clone(), pane.run_gen, false)));
        resume_held(&e, open);
        e.rt.end_lost_link(&taken);
        assert_eq!(injections_left(&e, &pane), 0, "the original waiter used the second");
        let held = Some((pane.id.clone(), pane.run_gen, true));
        assert_eq!(Snapshot::of(&e.rt, e.key).stop_guard, held);
        assert!(e.rt.pane_program(&pane.id).is_some(), "kept until its own end is confirmed");
        others_release_nothing(&e, &pane, sibling);
        e.passes();
        let start = e.start();
        assert!(matches!(&start, Err(BoardError::Refused(why)) if why.contains("could not be confirmed stopped")));
        resume_held(&e, open);
        e.passes();
        assert_eq!(Snapshot::of(&e.rt, e.key).stop_guard, held);
        assert_eq!(incident(&e), Some(open));
        assert_eq!(worker_launches(&e), 0, "{:?}", e.launches());
        // That run's own end, confirmed later on the handle pinned when it was taken.
        assert!(e.rt.end_leftovers(&pane.handle));
        assert_eq!(Snapshot::of(&e.rt, e.key).stop_guard, None);
        assert!(e.rt.start_blocked(e.key).is_none());
        assert!(e.rt.pane_program(&pane.id).is_none());
        assert!(!e.slot(e.key, |slot| slot.link_start_owed));
        resume_held(&e, open);
        assert_eq!(worker_launches(&e), 0, "{:?}", e.launches());
        assert_eq!(e.start().unwrap(), None);
        assert_eq!(worker_launches(&e), 1, "{:?}", e.launches());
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
        let outcome = e.rt.moved_to_backup_for(
            e.key,
            &Cause::ProviderRefusal { kind: RefusalCause::Usage, detail: "quota", said: None, backup_why: None },
            Some(&again.id),
            None,
        );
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
        assert!(!e.live(e.key, |live| live.quota_recover_now));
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
                        task_id: None,
                        left_alone_said: false,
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

    /// The Chief reads a worker's task notice and a lead's seat notice, without person commands;
    /// the person reads a Counsel's, with them.
    fn stopped_notice(role: MemberRole) {
        let person = role == MemberRole::Counsel;
        let e = Ends::new(role);
        let (rt, key) = (&e.rt, e.key);
        let ledger = rt.board.ledger();
        let chief = ledger.chief(e.project.id).unwrap().unwrap().id;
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
    async fn stopped_task_to_chief_injected() {
        stopped_notice(MemberRole::Worker);
    }

    #[tokio::test]
    async fn stopped_seat_to_person_injected() {
        stopped_notice(MemberRole::Counsel);
    }

    #[tokio::test]
    async fn stopped_seat_to_chief_injected() {
        stopped_notice(MemberRole::Lead);
    }

    #[tokio::test]
    async fn sibling_exit_while_an_end_is_pending_observed() {
        let (e, pane, at) = due(MemberRole::Worker);
        let rt = &e.rt;
        let ledger = rt.board.ledger();
        let sibling = e.task();
        ledger.task_set_given_by(sibling.task.unwrap(), None).unwrap();
        let chief = ledger.chief(e.project.id).unwrap().unwrap().id;
        let other = e.pane(sibling);
        let taken = rt.take_lost_link(e.key, &pane.id, pane.run_gen, at).unwrap();
        let before = Snapshot::of(rt, e.key);
        rt.panes.kill(&other.id);
        other.assert_ended();
        rt.pane_ended(sibling, &other.id);
        rt.pane_ended(sibling, &other.id);
        assert_kept(&before, &Snapshot::of(rt, e.key));
        assert!(matches!(e.start(), Err(BoardError::Refused(_))));
        let messages = ledger.unread_for_member(chief).unwrap();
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
        assert!(body.contains("still being stopped") && body.contains("once the board confirms the stop"), "{body}");
        assert!(!body.contains("cf4 ") && !body.contains("stop it again"), "{body}");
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
        let refused =
            |caller: &Caller| match rt.member_to_backup_call(caller, &e.project, "seat", true, &mut None, &mut None) {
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

/// QM-05 (`.specs/quota-management`): a Chief's or a lead's change within its harness ends its
/// terminal through T-700's stop guard, and starts it again on its own conversation only after
/// that run's own end is confirmed, once. Every terminal here is a child of the test's own,
/// ended for real ([`teardown`]).
#[cfg(unix)]
mod change_stop {
    use super::super::teardown::{self, assert_kept, inject_unconfirmed, ControlledPane, Ends, Launched, Snapshot};
    use super::*;

    const UNCONFIRMED: &str = "its terminal did not confirm its stop";

    fn queued(e: &Ends) -> Vec<i64> {
        e.rt.board.ledger().unread_for_member(e.seat).unwrap().iter().map(|m| m.id).collect()
    }

    /// The person changes the arguments the seat runs with: its terminal is to be started
    /// again on its own conversation once it is at rest.
    fn change(e: &Ends, args: &[&str]) {
        let call = BoardCall::MemberChange {
            name: "seat".into(),
            new_name: None,
            harness: "stand".into(),
            model: None,
            effort: None,
            read: None,
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        };
        assert!(matches!(e.call(call).unwrap(), BoardReply::MemberChanged { .. }));
        assert!(e.slot(e.key, |s| s.change_at_rest));
    }

    /// A Lead at its prompt, two messages waiting for it, changed.
    fn changed(e: &Ends) -> (ControlledPane, Vec<i64>) {
        let pane = e.pane(e.key);
        let ids = vec![e.queue(e.key, "one"), e.queue(e.key, "two")];
        change(e, &["--fast"]);
        (pane, ids)
    }

    fn same_conversation(e: &Ends) -> Launched {
        Launched { task: None, takes_up: Some(e.conversation(e.key)) }
    }

    /// The run whose end was protected, and whether its end is proven.
    fn protected(e: &Ends) -> Option<(String, i64, bool)> {
        let stop = e.rt.board.ledger().latest_stop(e.seat, None).unwrap()?;
        Some((stop.run.pane_id, stop.run.run_gen, stop.proven_at_ms.is_some()))
    }

    /// Holds the published result of the board's own stop of `pane` (its child ended for
    /// real) while `inspect` runs.
    fn during_change(e: &Ends, pane: &ControlledPane, inspect: impl FnOnce()) {
        let (ready, waiting) = std::sync::mpsc::channel();
        let (release, resume) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || teardown::with_delayed_result(ready, resume, || e.rt.change_at_rest(e.seat)));
            waiting.recv_timeout(teardown::PATIENCE).unwrap();
            // Off the board's turn, with its grant revoked and its protection written first.
            assert!(e.rt.turn.try_lock().is_ok());
            let ledger = e.rt.board.ledger();
            assert!(ledger.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_some());
            assert_eq!(protected(e), Some((pane.id.clone(), pane.run_gen, false)));
            assert!(e.slot(e.key, |s| s.live.is_none() && s.link_stop_since.is_none() && !s.link_start_owed));
            assert!(matches!(e.start(), Err(BoardError::Refused(_))));
            // Another pass meanwhile neither ends nor starts anything.
            e.passes();
            assert!(e.launches().is_empty());
            inspect();
            release.send(()).unwrap();
        });
        pane.assert_ended();
    }

    /// Observed: the board's own stop ends the test's child, that run's proof is recorded
    /// before its guard goes, and one start follows, on the same conversation and with a new
    /// grant. Later passes, and a late end of the old run, start and end nothing more.
    #[tokio::test]
    async fn change_restarts_once_after_its_own_end_observed() {
        let e = Ends::new(MemberRole::Lead);
        let (pane, ids) = changed(&e);
        let (rt, key) = (&e.rt, e.key);
        let ledger = rt.board.ledger();
        let before = Snapshot::of(rt, key);
        e.passes();
        pane.assert_ended();
        assert_eq!(protected(&e), Some((pane.id.clone(), pane.run_gen, true)));
        assert!(ledger.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_some());
        assert_eq!(e.launches(), [same_conversation(&e)]);
        let started = e.started(key);
        started.assert_runs();
        assert!(started.run_gen > pane.run_gen && started.pass != pane.pass);
        assert!(ledger.run_grant_lookup(&started.pass).unwrap().unwrap().revoked_at_ms.is_none());
        assert_eq!(e.member().args, ["--fast"]);
        // Said once more, late, and passes after it: nothing more starts or ends.
        rt.stop_guard_end(key, &pane.id, pane.run_gen, true);
        rt.seen_ended(&pane.id);
        e.passes();
        assert_eq!(e.launches().len(), 1);
        started.assert_runs();
        assert_eq!(queued(&e), ids);
        assert!(e.slot(key, |s| !s.change_at_rest && s.start_error.is_none()));
        let after = Snapshot::of(rt, key);
        assert_eq!((after.starts, after.stop_guard), (before.starts + 1, None));
        assert_eq!(after.unread, before.unread);
    }

    /// Injected: the test's child ended for real, and that one result alone reported as not
    /// confirmed. The change waits, said on the member, and nothing starts: no pass, message,
    /// Start or Resume, nor another run's end. That run's own later proof lets it start once.
    #[tokio::test]
    async fn change_waits_for_its_own_end_injected() {
        let e = Ends::new(MemberRole::Lead);
        let (pane, mut ids) = changed(&e);
        let (rt, key) = (&e.rt, e.key);
        let before = Snapshot::of(rt, key);
        inject_unconfirmed(rt, &pane.id, pane.run_gen);
        e.passes();
        pane.assert_ended();
        let held = |ids: &[i64]| {
            assert!(e.launches().is_empty());
            assert_eq!(protected(&e), Some((pane.id.clone(), pane.run_gen, false)));
            assert!(rt.start_blocked(key).is_some());
            assert_eq!(Snapshot::of(rt, key).stop_guard, Some((pane.id.clone(), pane.run_gen, true)));
            assert_eq!(e.slot(key, |s| s.start_error.clone()).as_deref(), Some(UNCONFIRMED));
            assert_eq!(queued(&e), ids);
        };
        held(&ids);
        ids.push(e.queue(key, "three"));
        e.passes();
        rt.start_for(key);
        let start = e.start();
        assert!(matches!(&start, Err(BoardError::Refused(why)) if why.contains("could not be confirmed stopped")));
        assert!(e.call(BoardCall::ProjectResume).is_ok());
        // Another run's end, or an end of another pane, is not its own.
        rt.stop_guard_end(key, &pane.id, pane.run_gen - 1, true);
        rt.stop_guard_end(key, "another", pane.run_gen, true);
        e.passes();
        held(&ids);
        // Its own end, seen later by what watched its terminal.
        assert!(rt.end_leftovers(&pane.handle));
        assert_eq!(protected(&e), Some((pane.id.clone(), pane.run_gen, true)));
        e.passes();
        assert_eq!(e.launches(), [same_conversation(&e)]);
        let started = e.started(key);
        e.passes();
        rt.stop_guard_end(key, &pane.id, pane.run_gen, true);
        e.passes();
        assert_eq!(e.launches().len(), 1);
        started.assert_runs();
        assert_eq!(queued(&e), ids);
        assert!(e.slot(key, |s| s.start_error.is_none() && !s.change_at_rest));
        assert_kept(&Snapshot { unread: ids.clone(), ..before.clone() }, &Snapshot::of(rt, key));
    }

    /// Observed: a pause, the person's Stop or the host's close while its end is awaited. The
    /// end is recorded, and the change starts nothing then or on later passes; only the
    /// person's own Resume or Start starts it, once.
    #[tokio::test]
    async fn change_interrupted_during_its_stop_observed() {
        for reason in ["pause", "stop", "close"] {
            let e = Ends::new(MemberRole::Lead);
            let (pane, ids) = changed(&e);
            let (rt, key) = (&e.rt, e.key);
            during_change(&e, &pane, || match reason {
                "pause" => rt.set_paused(e.project.id, true),
                "stop" => {
                    e.stop();
                }
                _ => rt.closing(),
            });
            assert_eq!(protected(&e), Some((pane.id.clone(), pane.run_gen, true)), "{reason}");
            assert!(rt.start_blocked(key).is_none(), "{reason}");
            e.passes();
            assert!(e.launches().is_empty(), "{reason}");
            assert_eq!(queued(&e), ids, "{reason}");
            match reason {
                "pause" => assert!(e.call(BoardCall::ProjectResume).is_ok()),
                "stop" => assert_eq!(e.start().unwrap(), None),
                _ => {
                    rt.closed();
                    assert!(e.launches().is_empty());
                    continue;
                }
            }
            e.passes();
            assert_eq!(e.launches(), [same_conversation(&e)], "{reason}");
            e.started(key).assert_runs();
            assert_eq!(queued(&e), ids, "{reason}");
        }
    }

    /// Observed: its end confirmed, the start that follows fails. The launch's own reason is
    /// said, not the stop's, and the change tries nothing more.
    #[tokio::test]
    async fn change_start_failure_after_proof_observed() {
        let e = Ends::new(MemberRole::Lead);
        let pane = e.pane(e.key);
        change(&e, &["--fast"]);
        e.not_installed(true);
        e.passes();
        pane.assert_ended();
        assert_eq!(protected(&e), Some((pane.id.clone(), pane.run_gen, true)));
        assert_eq!(e.launches().len(), 1);
        let why = e.slot(e.key, |s| s.start_error.clone()).expect("the launch's reason");
        assert!(!why.contains("confirm"), "{why}");
        assert!(e.slot(e.key, |s| s.live.is_none() && !s.change_at_rest));
        e.passes();
        assert_eq!(e.launches().len(), 1);
    }

    /// Persist just the test board across runtime instances. Every process remains an Ends
    /// child with the fixture's own input, tree and cleanup.
    pub(super) fn file_ends(role: MemberRole, tmp: &Path) -> Ends {
        let mut e = Ends::new(role);
        e.rt = file_runtime(tmp).0;
        Arc::get_mut(&mut e.rt).unwrap().harnesses.insert("stand", e.stand.clone());
        e.project = project_of(&e.rt, tmp, "p");
        e.owner = member_on(&e.rt, &e.project, "chief", MemberRole::Chief, "stand", None, None).id;
        let live = dummy_live_pane("chief", "chief", Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
        e.rt.slots().entry(PaneKey::own(e.owner)).or_default().live = Some(live);
        let seat = member_on(&e.rt, &e.project, "seat", role, "stand", None, None);
        e.seat = seat.id;
        e.key = if seat.standing() { PaneKey::own(seat.id) } else { e.task() };
        e
    }

    /// Injected: the host closed while the change's end was not confirmed. The store keeps
    /// that run's protection, and after a reopen no Start, Resume or pass starts the seat.
    #[tokio::test]
    async fn change_reopened_with_protection_injected() {
        let tmp = tempfile::tempdir().unwrap();
        let e = file_ends(MemberRole::Lead, tmp.path());
        let (pane, ids) = changed(&e);
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        e.passes();
        pane.assert_ended();
        e.rt.closing();
        e.rt.closed();
        assert!(e.launches().is_empty());
        assert_eq!(protected(&e), Some((pane.id.clone(), pane.run_gen, false)));
        let (seat, project) = (e.seat, e.project.id);
        drop(e);
        let (rt, _) = file_runtime(tmp.path());
        rt.set_paused(project, false);
        let key = PaneKey::own(seat);
        assert!(rt.start_blocked(key).is_some());
        let start = rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "seat".into() });
        assert!(matches!(&start, Err(BoardError::Refused(why)) if why.contains("could not be confirmed stopped")));
        assert!(rt.handle(None, Some("p"), None, None, BoardCall::ProjectResume).is_ok());
        for _ in 0..4 {
            rt.deliver();
        }
        assert!(rt.slots().get(&key).is_none_or(|s| s.live.is_none()));
        let unread: Vec<i64> = rt.board.ledger().unread_for_member(seat).unwrap().iter().map(|m| m.id).collect();
        assert_eq!(unread, ids);
        assert!(rt.board.ledger().stop_unproven(seat, None).unwrap());
    }

    type Marker = Option<(u64, Option<i64>, i64)>;

    /// The Lead's real Inbox read before Working, its grace over with neither Working nor Done
    /// reported: read, and its turn not begun. The door's own grace is none here, so that it is
    /// over at once. Gives the message, the board's receipt of the read and the live link.
    fn read_early(e: &Ends, pane: &ControlledPane) -> (i64, Marker, LinkConn) {
        e.live(e.key, |live| {
            live.telling = Telling::new(Way::Command { enter_after_ms: 250, taken_within_ms: 0 }, 0, 0);
            live.telling.status(0, Some(ProgramState::Idle));
        });
        let first = e.queue(e.key, "first");
        let (scope, conn) = e.connect(pane);
        e.live(e.key, |live| {
            assert!(live.telling.thread_proved("ready", cf_engine::Proof::Call));
        });
        let read = e.rt.handle_member(&scope, Some(&pane.pass), None, None, Some("early"), BoardCall::Inbox).unwrap();
        assert!(
            matches!(&read, BoardReply::Inbox { again: false, messages, .. }
            if messages[0].id == cf_proto::board::message_label(first)),
            "{read:?}"
        );
        let ledger = e.rt.board.ledger();
        assert!(ledger.message(first).unwrap().unwrap().read_at_ms.is_some());
        let marker = ledger.turn_under_way(e.seat).unwrap();
        assert!(matches!(marker, Some((_, Some(read), by)) if read == first && by == text::CutBy::Host.code()));
        let early = e.live(e.key, |live| live.early_read.map(|early| (early.began.as_u64(), early.message_id)));
        assert_eq!(early, marker.map(|(began, _, _)| (began, first)));
        assert!(e.live(e.key, |live| live.is_at_rest(e.rt.uptime_ms())), "its grace is over");
        (first, marker, conn)
    }

    /// A read's answer: whether it was given again, the messages, and how many times the cut
    /// read of the message it was made for is named with it.
    type Read = (bool, Vec<String>, usize);

    /// The started terminal's real reads: its first; the same asked again in that turn, given
    /// again whole in case the first answer was lost; and, that turn done, the first read of
    /// its next turn, made for a message queued then. Gives that message too.
    fn reads_after(e: &Ends, started: &ControlledPane, first: i64) -> ([Read; 3], i64) {
        e.live(e.key, |live| live.telling.status(0, Some(ProgramState::Idle)));
        let (scope, _conn) = e.connect(started);
        let named = format!("before finishing its turn on {}", cf_proto::board::message_label(first));
        let read = |op| match e.rt.handle_member(&scope, Some(&started.pass), None, None, Some(op), BoardCall::Inbox) {
            Ok(BoardReply::Inbox { messages, standing, again, .. }) => {
                (again, messages.into_iter().map(|m| m.id).collect(), standing.map_or(0, |s| s.matches(&named).count()))
            }
            reply => panic!("{reply:?}"),
        };
        let (one, asked_again) = (read("first"), read("again"));
        assert!(e.rt.record_report(e.key, &started.id, Some((ProgramState::Done, None))).is_none());
        let next = e.queue(e.key, "next");
        ([one, asked_again, read("next")], next)
    }

    /// What [`reads_after`] is to give: `brought` in that turn, named `named` times there, then
    /// `next` alone with nothing named.
    fn reads(brought: i64, named: usize, next: i64) -> [Read; 3] {
        let label = cf_proto::board::message_label;
        [(false, vec![label(brought)], named), (true, vec![label(brought)], named), (false, vec![label(next)], 0)]
    }

    /// A Lead's real read came before Working, and neither Working nor Done by the end of its
    /// grace: then changed at rest. The change ends no turn of its own. The board's receipt of
    /// that read, with its time and message, stays through the protected wait. The one start
    /// after the run's proven end recovers it once, as a host's cut is: given again when nothing
    /// else waits, else named once with the first read while the later message keeps its place.
    /// A turn already done leaves nothing to recover.
    #[tokio::test]
    async fn change_keeps_an_unfinished_early_read_for_its_start_observed() {
        for case in ["alone", "with later", "done"] {
            let e = Ends::new(MemberRole::Lead);
            let (rt, key) = (&e.rt, e.key);
            let ledger = rt.board.ledger();
            let pane = e.pane(key);
            let (first, mut marker, _conn) = read_early(&e, &pane);
            let later = (case != "alone").then(|| e.queue(key, "later"));
            if case == "done" {
                // Done with no Working completes that read at once: nothing is settled later.
                assert!(rt.record_report(key, &pane.id, Some((ProgramState::Done, None))).is_none(), "{case}");
                assert_eq!(e.live(key, |live| live.early_read), None, "{case}");
                marker = None;
            }
            assert_eq!(ledger.turn_under_way(e.seat).unwrap(), marker, "{case}");
            let before = queued(&e);
            assert_eq!(before, Vec::from_iter(later), "{case}");
            change(&e, &["--fast"]);
            during_change(&e, &pane, || {
                assert_eq!(ledger.turn_under_way(e.seat).unwrap(), marker, "kept while its end waits, {case}");
                assert!(ledger.message(first).unwrap().unwrap().read_at_ms.is_some(), "{case}");
                assert_eq!(queued(&e), before, "{case}");
            });
            // Its proven end starts it at once, and that start alone uses the receipt.
            assert_eq!(protected(&e), Some((pane.id.clone(), pane.run_gen, true)), "{case}");
            assert_eq!(e.launches(), [same_conversation(&e)], "{case}");
            assert_eq!(ledger.turn_under_way(e.seat).unwrap(), None, "used once, {case}");
            let notice = e.live(key, |live| live.cut_turn_at_start.clone());
            // What the first read is made for, and how many times the cut read is named there.
            let (brought, named) = match case {
                "alone" => {
                    assert_eq!(notice, None);
                    assert_eq!(queued(&e), [first], "given again");
                    (first, 0)
                }
                "with later" => {
                    let label = cf_proto::board::message_label(first);
                    assert!(notice.is_some_and(|notice| notice.contains(&label)));
                    assert_eq!(queued(&e), before, "nothing pushed ahead of the later one");
                    (later.unwrap(), 1)
                }
                _ => {
                    assert_eq!(notice, None, "a done turn is not recovered");
                    assert_eq!(queued(&e), before);
                    (later.unwrap(), 0)
                }
            };
            e.passes();
            assert_eq!(e.launches().len(), 1, "{case}");
            let started = e.started(key);
            started.assert_runs();
            let (answers, next) = reads_after(&e, &started, first);
            assert_eq!(answers, reads(brought, named, next), "{case}");
            assert!(ledger.message(first).unwrap().unwrap().read_at_ms.is_some(), "{case}");
            assert!(queued(&e).is_empty(), "{case}");
            e.passes();
            assert_eq!(e.launches().len(), 1, "{case}");
        }
    }

    /// The same read, through a stop not confirmed. Nothing starts while that run's end is
    /// awaited, whoever asks, and its receipt stays. That run's own later proof lets it start
    /// once, and the read is given again once.
    #[tokio::test]
    async fn change_keeps_an_unfinished_early_read_through_an_unconfirmed_stop_injected() {
        let e = Ends::new(MemberRole::Lead);
        let (rt, key) = (&e.rt, e.key);
        let ledger = rt.board.ledger();
        let pane = e.pane(key);
        let (first, marker, _conn) = read_early(&e, &pane);
        change(&e, &["--fast"]);
        inject_unconfirmed(rt, &pane.id, pane.run_gen);
        e.passes();
        pane.assert_ended();
        let held = || {
            assert!(e.launches().is_empty());
            assert_eq!(protected(&e), Some((pane.id.clone(), pane.run_gen, false)));
            assert_eq!(Snapshot::of(rt, key).stop_guard, Some((pane.id.clone(), pane.run_gen, true)));
            assert_eq!(ledger.turn_under_way(e.seat).unwrap(), marker, "kept while its end waits");
            assert!(queued(&e).is_empty());
        };
        held();
        let start = e.start();
        assert!(matches!(&start, Err(BoardError::Refused(why)) if why.contains("could not be confirmed stopped")));
        assert!(e.call(BoardCall::ProjectResume).is_ok());
        rt.stop_guard_end(key, &pane.id, pane.run_gen - 1, true);
        rt.stop_guard_end(key, "another", pane.run_gen, true);
        e.passes();
        held();
        // Its own end, seen later by what watched its terminal.
        assert!(rt.end_leftovers(&pane.handle));
        assert_eq!(ledger.turn_under_way(e.seat).unwrap(), marker);
        e.passes();
        assert_eq!(e.launches(), [same_conversation(&e)]);
        assert_eq!(ledger.turn_under_way(e.seat).unwrap(), None, "used once");
        assert_eq!(queued(&e), [first], "given again");
        rt.stop_guard_end(key, &pane.id, pane.run_gen, true);
        e.passes();
        assert_eq!(e.launches().len(), 1);
        let started = e.started(key);
        started.assert_runs();
        let (answers, next) = reads_after(&e, &started, first);
        assert_eq!(answers, reads(first, 0, next));
        assert!(queued(&e).is_empty());
    }

    /// The Lead's real early read of `first`, on a door that is a file of its harness's own.
    /// Once that read's grace is over the board hands in the pointer for `later`. Its harness
    /// takes it, and it is told once more, but no turn and no read follow. The telling is then
    /// over and at rest, the receipt of `first` still outstanding, and only then is the seat
    /// changed. The change keeps that receipt as written. Its one start names `first` once with
    /// the first read, `later` first and in its place, and never again in a later turn. A Done
    /// before the change retires that receipt as it always does, and nothing is named.
    #[tokio::test]
    async fn change_keeps_an_early_read_past_an_unanswered_pointer_observed() {
        use cf_engine::telling::DOOR_GRACE_MS;
        let label = cf_proto::board::message_label;
        for case in ["unanswered", "done"] {
            let e = Ends::new(MemberRole::Lead);
            let (rt, key) = (&e.rt, e.key);
            let ledger = rt.board.ledger();
            let pane = e.pane(key);
            let path = rt.cfg.launches_root.with_file_name("door").join("line");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            e.live(key, |live| {
                live.door = DeliveryDoor::File { path: path.clone() };
                live.telling = Telling::new(Way::File, 0, 0);
                live.telling.status(0, Some(ProgramState::Idle));
            });
            let first = e.queue(key, "first");
            let (scope, _conn) = e.connect(&pane);
            let read = rt.handle_member(&scope, Some(&pane.pass), None, None, Some("early"), BoardCall::Inbox).unwrap();
            assert!(
                matches!(&read, BoardReply::Inbox { again: false, messages, .. } if messages[0].id == label(first)),
                "{read:?}"
            );
            let receipt = ledger.turn_under_way(e.seat).unwrap();
            assert!(matches!(receipt, Some((_, Some(read), by)) if read == first && by == text::CutBy::Host.code()));
            let at = e.live(key, |live| live.early_read.map(|early| early.deliver_at)).unwrap();
            let later = e.queue(key, "later");
            // That read's grace over, the board's step hands in the pointer for `later`.
            rt.step_at(key, || at);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text::pointer(true), "{case}");
            let early = || e.live(key, |live| (live.early_read.is_some(), live.submitted_after));
            assert_eq!(early(), (false, Some(first)), "{case}");
            assert_eq!(ledger.turn_under_way(e.seat).unwrap(), receipt, "{case}");
            assert!(ledger.message(later).unwrap().unwrap().read_at_ms.is_none(), "{case}");
            let marker = if case == "done" {
                // Done, with no Working: that turn is over, and so is its receipt.
                assert!(rt.record_report(key, &pane.id, Some((ProgramState::Done, None))).is_none());
                assert_eq!(early(), (false, None));
                assert_eq!(ledger.turn_under_way(e.seat).unwrap(), None, "retired as ever");
                None
            } else {
                receipt
            };
            // Its harness takes the pointer, and nothing answers it. Told again once.
            std::fs::remove_file(&path).unwrap();
            let again = at.saturating_add_ms(DOOR_GRACE_MS);
            rt.step_at(key, || again);
            assert!(path.exists(), "told again, {case}");
            std::fs::remove_file(&path).unwrap();
            rt.step_at(key, || again.saturating_add_ms(DOOR_GRACE_MS));
            assert!(!path.exists(), "{case}");
            // A later pass finds it at rest: telling over, unread, and no turn.
            e.passes();
            assert!(!path.exists(), "{case}");
            assert!(e.live(key, |live| live.is_at_rest(rt.uptime_ms())), "{case}");
            assert_eq!(early(), (false, marker.map(|_| first)), "{case}");
            assert_eq!(ledger.turn_under_way(e.seat).unwrap(), marker, "{case}");
            assert_eq!(queued(&e), [later], "{case}");
            assert!(e.launches().is_empty(), "{case}");
            change(&e, &["--fast"]);
            during_change(&e, &pane, || {
                assert_eq!(ledger.turn_under_way(e.seat).unwrap(), marker, "kept while its end waits, {case}");
                assert_eq!(queued(&e), [later], "{case}");
            });
            // Its proven end starts it at once, and that start alone uses the receipt.
            assert_eq!(protected(&e), Some((pane.id.clone(), pane.run_gen, true)), "{case}");
            assert_eq!(e.launches(), [same_conversation(&e)], "{case}");
            assert_eq!(ledger.turn_under_way(e.seat).unwrap(), None, "used once, {case}");
            assert_eq!(queued(&e), [later], "nothing pushed ahead of it, {case}");
            let notice = e.live(key, |live| live.cut_turn_at_start.clone());
            let named = match case {
                "unanswered" => {
                    assert!(notice.is_some_and(|notice| notice.contains(&label(first))));
                    1
                }
                _ => {
                    assert_eq!(notice, None, "a done turn is not recovered");
                    0
                }
            };
            e.passes();
            assert_eq!(e.launches().len(), 1, "{case}");
            let started = e.started(key);
            started.assert_runs();
            let (answers, next) = reads_after(&e, &started, first);
            assert_eq!(answers, reads(later, named, next), "{case}");
            assert!(ledger.message(first).unwrap().unwrap().read_at_ms.is_some(), "{case}");
            assert!(queued(&e).is_empty(), "{case}");
        }
    }
}

/// CID-08: the durable `reminders` row's four removals and six non-removals (plus refused Start
/// behind T-700's stop guard).
mod cid08_reminder_lifecycle {
    use super::*;
    use cf_engine::Hold;

    fn seed_reminder(ledger: &cf_ledger::Ledger, member_id: i64, task_id: Option<i64>) {
        assert_eq!(
            ledger
                .reminder_set(&cf_ledger::Reminder {
                    member_id,
                    task_id,
                    head: 1,
                    run_gen: 1,
                    thread: "thread-1".into(),
                    sent_at_ms: 100,
                })
                .unwrap(),
            cf_ledger::ReminderSet::Written
        );
    }

    #[tokio::test]
    async fn cid08_task_leaving_member_and_explicit_member_start_clear_reminder() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = disk_runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
        let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
        let ledger = rt.board.ledger();

        // 1. TaskAccept clears reminder for accepted task and leaves sibling task's reminder alone.
        let t_accept = routed_task_on(&rt, &p, &w1);
        let t_other = routed_task_on(&rt, &p, &w1);
        seed_reminder(ledger, w1.id, t_accept.task);
        seed_reminder(ledger, w1.id, t_other.task);
        let tid = t_accept.task.unwrap();
        rt.board.task_finish(&Caller::Member(w1.clone()), Some(tid), "done").unwrap();
        rt.board.accepted(tid).unwrap();
        assert_eq!(ledger.reminder_of(w1.id, t_accept.task).unwrap(), None);
        assert!(ledger.reminder_of(w1.id, t_other.task).unwrap().is_some());

        // 2. TaskCancel clears reminder for cancelled task.
        rt.board.task_cancel(&Caller::Person, &p, t_other.task.unwrap(), None).unwrap();
        assert_eq!(ledger.reminder_of(w1.id, t_other.task).unwrap(), None);

        // 3. TaskDelete clears reminder for deleted task.
        let t_del = routed_task_on(&rt, &p, &w1);
        seed_reminder(ledger, w1.id, t_del.task);
        ledger.task_delete(t_del.task.unwrap(), 200).unwrap();
        assert_eq!(ledger.reminder_of(w1.id, t_del.task).unwrap(), None);

        // 4. Moving a task from w1 to its backup clears w1's reminder.
        let _backup = ledger
            .member_add(
                &cf_ledger::NewMember {
                    project_id: p.id,
                    name: "w1-backup",
                    role: MemberRole::Worker,
                    roles: &[MemberRole::Worker],
                    tier: Some(Tier::Standard),
                    harness: "mock",
                    model: None,
                    model_name: None,
                    effort: None,
                    args: &[],
                    pass: "p-w1-backup",
                    backup_of: Some(w1.id),
                },
                1,
            )
            .unwrap();
        let t_move = routed_task_on(&rt, &p, &w1);
        seed_reminder(ledger, w1.id, t_move.task);
        assert!(rt
            .board
            .moved_to_backup(
                w1.id,
                t_move.task.unwrap(),
                &Cause::ProviderRefusal {
                    kind: RefusalCause::Usage,
                    detail: "limit reached",
                    said: None,
                    backup_why: None,
                },
            )
            .unwrap()
            .is_some());
        assert_eq!(ledger.reminder_of(w1.id, t_move.task).unwrap(), None);

        // 5. Explicit MemberStart (via start_by_the_person after guards pass) clears reminder
        //    and updates live.telling.reminder_unresolved(false).
        let ckey = PaneKey::own(chief.id);
        seed_reminder(ledger, chief.id, None);
        let mut telling = Telling::new(Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 }, 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        telling.reminder_unresolved(true);
        let mut live = dummy_live_pane("p-chief", "rg-chief", telling);
        live.door = DeliveryDoor::Command {
            program: "synthetic".into(),
            args: vec!["{session}".into(), "{line}".into()],
            enter_after_ms: 300,
            taken_within_ms: 30_000,
        };
        rt.slots().insert(ckey, TerminalSlot { live: Some(live), ..Default::default() });
        rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
        assert_eq!(ledger.reminder_of(chief.id, None).unwrap(), None);
        assert!(!rt.slots()[&ckey].live.as_ref().unwrap().telling.reminder());
    }

    #[tokio::test]
    async fn cid08_six_non_removals_and_refused_start_keep_reminder_standing() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = disk_runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
        let key = PaneKey::own(chief.id);
        let cmd_door = || DeliveryDoor::Command {
            program: "synthetic".into(),
            args: vec!["{session}".into(), "{line}".into()],
            enter_after_ms: 300,
            taken_within_ms: 30_000,
        };
        let install_live = |rt: &BoardRuntime, pane: &str, grant: &str| {
            let reminder = rt.board.ledger().reminder_of(chief.id, None).unwrap().is_some();
            let mut telling = Telling::new(way_of(&cmd_door()), 0, 0);
            telling.status(0, Some(ProgramState::Idle));
            telling.reminder_unresolved(reminder);
            let mut live = dummy_live_pane(pane, grant, telling);
            live.door = cmd_door();
            rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        };

        seed_reminder(rt.board.ledger(), chief.id, None);
        unread_in(&rt, &p, key);
        install_live(&rt, "p1", "rg-1");

        // Non-removal #1: Timers / advancing time + deliver() never removes it.
        rt.step_at(key, || UptimeMs(86_400_000));
        rt.deliver();
        assert!(rt.board.ledger().reminder_of(chief.id, None).unwrap().is_some());
        assert_eq!(
            rt.slots()[&key].live.as_ref().unwrap().telling.held(86_400_000, Some(1)),
            Some(Hold::ReminderUnresolved)
        );

        // Non-removal #2: ProjectResume never removes it.
        rt.set_paused(p.id, true);
        rt.handle(None, Some("p"), None, None, BoardCall::ProjectResume).unwrap();
        assert!(rt.board.ledger().reminder_of(chief.id, None).unwrap().is_some());

        // Non-removal #3: Model change at rest (MemberChange) never removes it.
        rt.handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::MemberChange {
                name: "chief".into(),
                new_name: None,
                harness: "mock".into(),
                model: Some("fast".into()),
                effort: None,
                read: None,
                args: Vec::new(),
            },
        )
        .unwrap();
        assert!(rt.board.ledger().reminder_of(chief.id, None).unwrap().is_some());

        // Non-removal #4: MemberSwitch never removes it.
        rt.handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::MemberSwitch {
                name: "chief".into(),
                harness: "mock".into(),
                model: Some("fast".into()),
                effort: None,
                read: None,
                now: true,
                skip_history: true,
            },
        )
        .unwrap();
        assert!(rt.board.ledger().reminder_of(chief.id, None).unwrap().is_some());

        // Non-removal #5: Refused MemberStart behind T-700 stop guard removes NOTHING.
        let stop_run = cf_ledger::StopRun {
            member_id: chief.id,
            task_id: None,
            pane_id: "p-old".into(),
            run_gen: 1,
            host_open: rt.board.ledger().host_open(),
        };
        rt.board.ledger().protect_stop(&stop_run).unwrap();
        let refused_start = rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "chief".into() });
        assert!(refused_start.is_err(), "stop guard must refuse MemberStart");
        assert!(
            rt.board.ledger().reminder_of(chief.id, None).unwrap().is_some(),
            "refused MemberStart must never remove reminder"
        );
        // Confirming the stop allows MemberStart later, and by itself never removes the reminder.
        assert!(rt.board.ledger().record_stop_proof(&stop_run, 200).unwrap());
        assert!(rt.board.ledger().reminder_of(chief.id, None).unwrap().is_some());

        // Non-removal #6: Host reopen on the same SQLite ledger keeps the row, and ProjectResume
        // keeps the row too; only an accepted explicit MemberStart clears it (CID-M15).
        let rt2 = reopen_after_cut(rt);
        assert!(rt2.board.ledger().reminder_of(chief.id, None).unwrap().is_some());
        rt2.handle(None, Some("p"), None, None, BoardCall::ProjectResume).unwrap();
        assert!(rt2.board.ledger().reminder_of(chief.id, None).unwrap().is_some());
        rt2.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
        assert_eq!(rt2.board.ledger().reminder_of(chief.id, None).unwrap(), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cid08_verified_inbox_clears_while_replay_and_unverified_and_lost_link_relaunch_keep_it() {
        use crate::board::member_link::fixture;

        let tmp = tempfile::tempdir().unwrap();
        let team = fixture::Team::new(tmp.path());
        let pane = team.spawn("chief", MemberRole::Chief);
        let door = DeliveryDoor::Command {
            program: "synthetic".into(),
            args: vec!["{session}".into(), "{line}".into()],
            enter_after_ms: 300,
            taken_within_ms: 30_000,
        };
        let (scope, _conn) = team.ready(&pane);
        seed_reminder(team.rt.board.ledger(), pane.key.member, pane.key.task);
        {
            let mut slots = team.rt.slots();
            let live = slots.get_mut(&pane.key).unwrap().live.as_mut().unwrap();
            live.door = door.clone();
            live.telling = Telling::new(way_of(&door), 0, 0);
            live.telling.status(0, Some(ProgramState::Idle));
            live.telling.reminder_unresolved(true);
            live.link.as_mut().unwrap().writes = Some(Default::default());
        }

        // Unbound (unverified) Inbox on an opted-in linked pane is refused and leaves row intact.
        assert!(team.rt.handle(Some(&pane.pass), None, None, Some("u1"), BoardCall::Inbox).is_err());
        assert!(team.rt.board.ledger().reminder_of(pane.key.member, pane.key.task).unwrap().is_some());

        // Fresh verified Inbox read commits and clears both the ledger row and live flag.
        let first = team.rt.handle_member(&scope, Some(&pane.pass), None, None, Some("v1"), BoardCall::Inbox).unwrap();
        assert!(matches!(first, BoardReply::Inbox { again: false, .. }));
        assert_eq!(team.rt.board.ledger().reminder_of(pane.key.member, pane.key.task).unwrap(), None);
        assert!(!team.rt.slots()[&pane.key].live.as_ref().unwrap().telling.reminder());

        // Re-seed reminder during the same turn and invoke a replay read (`again == true`):
        // replay must NOT clear the standing reminder row (`CID-I7`).
        seed_reminder(team.rt.board.ledger(), pane.key.member, pane.key.task);
        team.rt.slots().get_mut(&pane.key).unwrap().live.as_mut().unwrap().telling.reminder_unresolved(true);
        let replay = team.rt.handle_member(&scope, Some(&pane.pass), None, None, Some("v2"), BoardCall::Inbox).unwrap();
        assert!(matches!(replay, BoardReply::Inbox { again: true, .. }));
        assert!(
            team.rt.board.ledger().reminder_of(pane.key.member, pane.key.task).unwrap().is_some(),
            "replay Inbox must never clear a standing reminder"
        );

        // Non-removal (T-700 lost-link relaunch, CID-M14): relaunching a fresh pane while the
        // row stands keeps the row, types no first line, and holds as ReminderUnresolved.
        let restarted = team.restart(&pane);
        {
            let mut slots = team.rt.slots();
            let live = slots.get_mut(&restarted.key).unwrap().live.as_mut().unwrap();
            let standing =
                team.rt.board.ledger().reminder_of(restarted.key.member, restarted.key.task).unwrap().is_some();
            live.door = door.clone();
            live.telling = Telling::new(way_of(&door), 0, 0);
            live.telling.status(0, Some(ProgramState::Idle));
            live.telling.reminder_unresolved(standing);
            live.link.as_mut().unwrap().writes = Some(Default::default());
        }
        assert!(team.rt.board.ledger().reminder_of(restarted.key.member, restarted.key.task).unwrap().is_some());
        team.rt.step_at(restarted.key, || UptimeMs(1_000));
        let actions: Vec<_> = team.rt.slots()[&restarted.key]
            .live
            .as_ref()
            .unwrap()
            .link
            .as_ref()
            .unwrap()
            .writes
            .as_ref()
            .unwrap()
            .actions
            .clone();
        assert!(actions.is_empty(), "lost-link relaunch with standing row must type no first line");
        assert_eq!(
            team.rt.slots()[&restarted.key].live.as_ref().unwrap().telling.held(1_000, Some(1)),
            Some(Hold::ReminderUnresolved)
        );
    }

    /// What a run the board or the person starts again does with a reminder the last one left:
    /// real starts and ends, of children of the test's own.
    #[cfg(unix)]
    mod started_again {
        use super::super::super::teardown::{record_steps, steps_in, Ends, Stand};
        use super::*;

        const LATER: u64 = 1_000_000;
        const DAY: u64 = 86_400_000;

        /// Nothing is typed or run in `key`'s terminal, however long it waits: its reminder
        /// stands.
        #[track_caller]
        fn told_nothing(rt: &Arc<BoardRuntime>, key: PaneKey) {
            for at in [LATER, LATER + DAY] {
                rt.step_at(key, || UptimeMs(at));
                assert!(steps_in(rt, key).is_empty());
                let held = rt.slots()[&key].live.as_ref().unwrap().telling.held(at, rt.next_unread(key));
                assert_eq!(held, Some(Hold::ReminderUnresolved));
            }
            assert!(rt.board.ledger().reminder_of(key.member, key.task).unwrap().is_some());
        }

        /// CID-M14, by the host's own passes: its terminal is ended for its lost link and started
        /// again with the last run's reminder standing. The read ends that, and the next head is told
        /// of by the harness's command.
        #[tokio::test]
        async fn cid_m14_a_run_started_again_for_its_link_is_told_nothing_until_it_reads() {
            let e = Ends::new(MemberRole::Worker);
            let (rt, key) = (&e.rt, e.key);
            e.stand.hands_in_by_command();
            let (first, second) = (e.queue(key, "First."), e.queue(key, "Second."));
            let (lost, _) = e.lost(key);
            seed_reminder(rt.board.ledger(), key.member, key.task);
            e.live(key, |live| live.link.as_mut().unwrap().lost_at = Some(UptimeMs::from_raw(1)));
            rt.deliver();
            e.until(|e| e.slot(key, |slot| slot.link_start_owed)).await;
            lost.assert_ended();
            e.passes();
            let again = e.started(key);
            record_steps(rt, key);
            told_nothing(rt, key);

            let (scope, _conn) = e.connect(&again);
            told_nothing(rt, key);
            e.live(key, |live| live.telling.status(LATER + DAY, Some(ProgramState::Working)));
            let read = rt.handle_member(&scope, Some(&again.pass), None, None, Some("read"), BoardCall::Inbox).unwrap();
            let BoardReply::Inbox { messages, again: false, .. } = read else { panic!("{read:?}") };
            assert_eq!(messages[0].id, cf_proto::board::message_label(first));
            assert_eq!(rt.board.ledger().reminder_of(key.member, key.task).unwrap(), None);
            let selection = e.live(key, |live| {
                live.telling.status(LATER + DAY, Some(ProgramState::Done));
                assert!(live.telling.thread_proved("again", cf_engine::Proof::TurnEnd));
                live.telling.selection()
            });
            rt.step_at(key, || UptimeMs(LATER + 2 * DAY));
            assert_eq!(steps_in(rt, key), [Step::Run { session: "again".into(), upto: second, selection }]);
        }

        /// CID-M15: a reminder outlives its host. Resuming the project starts the terminal and tells
        /// it nothing; only the person's Stop and Start do away with it, and the run that begins then
        /// has its first line typed, once.
        #[tokio::test]
        async fn cid_m15_a_reopened_host_tells_nothing_until_the_persons_stop_and_start() {
            let tmp = tempfile::tempdir().unwrap();
            let stand = Arc::new(Stand::default());
            stand.hands_in_by_command();
            let open = || disk_runtime_with(tmp.path(), 10_000, stand.clone());
            let call = |rt: &Arc<BoardRuntime>, call| rt.handle(None, Some("p"), None, None, call).unwrap();
            let start = |rt: &Arc<BoardRuntime>| call(rt, BoardCall::MemberStart { name: "seat".into() });
            let end_all = |rt: &BoardRuntime| {
                for pane in rt.panes.list() {
                    assert_eq!(rt.panes.kill_and_wait(&pane.pane_id), Some(true));
                }
            };

            let rt = open();
            let p = project_of(&rt, tmp.path(), "p");
            let key = PaneKey::own(member_on(&rt, &p, "seat", MemberRole::Chief, "stand", None, None).id);
            unread_in(&rt, &p, key);
            let head = rt.next_unread(key).unwrap();
            start(&rt);
            seed_reminder(rt.board.ledger(), key.member, key.task);
            end_all(&rt);
            drop(rt);

            let rt = open();
            call(&rt, BoardCall::ProjectResume);
            record_steps(&rt, key);
            told_nothing(&rt, key);

            call(&rt, BoardCall::MemberStop { name: "seat".into() });
            start(&rt);
            assert_eq!(rt.board.ledger().reminder_of(key.member, key.task).unwrap(), None);
            record_steps(&rt, key);
            for at in [LATER, LATER + 300] {
                rt.step_at(key, || UptimeMs(at));
            }
            let first_line = [Step::TypeLine { upto: head }, Step::PressEnter];
            assert_eq!(steps_in(&rt, key), first_line);
            rt.slots()
                .get_mut(&key)
                .unwrap()
                .live
                .as_mut()
                .unwrap()
                .telling
                .status(LATER + 301, Some(ProgramState::Working));
            rt.step_at(key, || UptimeMs(LATER + DAY));
            assert_eq!(steps_in(&rt, key), first_line);
            end_all(&rt);
        }
    }

    #[tokio::test]
    async fn cid08_relaunch_held_clears_reminder_in_end_hold_transaction() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = disk_runtime(tmp.path());
        let p = project_with_chief(&rt, tmp.path(), "p");
        let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
        let key = routed_task_on(&rt, &p, &w1);
        let task_id = key.task.unwrap();
        let ledger = rt.board.ledger();
        // Put the task under a T-619 held refusal (with its old run confirmed stopped and no live
        // pane) and a standing command-door reminder.
        let stop_run = cf_ledger::StopRun {
            member_id: w1.id,
            task_id: Some(task_id),
            pane_id: "p-old".into(),
            run_gen: 1,
            host_open: ledger.host_open(),
        };
        ledger.protect_stop(&stop_run).unwrap();
        assert!(ledger.record_stop_proof(&stop_run, 150).unwrap());
        rt.slots().remove(&key);
        let refusal = cf_ledger::Refusal {
            member_id: w1.id,
            task_id: Some(task_id),
            kind: cf_ledger::RefusalKind::Usage,
            heading: "limit".into(),
            at_ms: 100,
            provider_reset_ms: None,
            coverage: cf_ledger::RefusalCoverage::Held(cf_ledger::HeldWhy::NoBackup),
            to_member_id: None,
            told: false,
            stage_id: None,
        };
        ledger.refusal_record(&refusal).unwrap();
        seed_reminder(ledger, w1.id, Some(task_id));
        let hold = rt.held_restart(key, crate::board::held_recovery::Relaunch::Start).expect("expected held restart");
        let err = rt.relaunch_held(&w1, key, lifecycle::ConvCheck::Unchecked, &hold).unwrap();
        assert_eq!(err, None, "relaunch_held should succeed");
        assert_eq!(
            ledger.reminder_of(w1.id, Some(task_id)).unwrap(),
            None,
            "end_hold transaction must clear the standing reminder"
        );
        assert!(
            !rt.slots()[&key].live.as_ref().unwrap().telling.reminder(),
            "live pane must have reminder_unresolved(false) after end_hold"
        );
    }

    /// `start_by_the_person` keeps the durable `reminders` row intact when the live pane currently
    /// has a command-door dispatch running (`live.command_running()`), and clears it once idle.
    #[tokio::test]
    async fn cid08_member_start_while_command_running_keeps_reminder_row() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = disk_runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
        let key = PaneKey::own(chief.id);
        let ledger = rt.board.ledger();
        seed_reminder(ledger, chief.id, None);
        let mut telling = Telling::new(Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 }, 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        let token = telling.command_started(1);
        telling.reminder_unresolved(true);
        let mut live = dummy_live_pane("p-running", "rg-running", telling);
        live.door = DeliveryDoor::Command {
            program: "synthetic".into(),
            args: vec!["{session}".into(), "{line}".into()],
            enter_after_ms: 300,
            taken_within_ms: 30_000,
        };
        live.dispatch = Some(Dispatch { token, pane_id: "p-running".into(), run_gen: None, selection: 0 });
        assert!(live.command_running());
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });

        rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
        assert!(
            ledger.reminder_of(chief.id, None).unwrap().is_some(),
            "MemberStart must not clear reminder while command is running"
        );
        assert!(rt.slots()[&key].live.as_ref().unwrap().telling.reminder());

        // Once the command completes (no longer running), explicit MemberStart clears the row.
        rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap().dispatch = None;
        rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
        assert_eq!(ledger.reminder_of(chief.id, None).unwrap(), None);
        assert!(!rt.slots()[&key].live.as_ref().unwrap().telling.reminder());
    }
}

/// What outlives its terminal and is left alone, on the lines of real terminals the board starts
/// and ends: said once while it runs, with the task it is left of, whatever task or host comes
/// next. None of it is ever signalled.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod left_alone {
    use super::super::teardown::Ends;
    use super::change_stop::file_ends;
    use super::*;
    use cf_ledger::{Closed, SeenProcess};
    use cf_process::identity::{self, Identity};
    use cf_proto::board::task_label;

    /// A real process apart from every terminal, ended with the test.
    struct Survivor(Identity);

    impl Survivor {
        /// A script that waits for input that never comes, or for its starter to go.
        fn running(script: &Path) -> (Self, std::process::Child) {
            std::fs::write(script, "read -r line\n").unwrap();
            let child = cf_process::Program::new("/bin/sh").arg(script).spawn_piped().unwrap();
            (Self(identity::of(child.id()).unwrap()), child)
        }

        fn runs(&self) -> bool {
            identity::of(self.0.pid).is_some_and(|now| now.unique == self.0.unique)
        }

        fn said(&self) -> String {
            cf_process::tree::program_label_of(self.0.pid).unwrap()
        }
    }

    impl Drop for Survivor {
        fn drop(&mut self) {
            identity::end_now(&self.0);
        }
    }

    /// Starts `key`'s terminal and gives its line.
    fn line_of(e: &Ends, key: PaneKey) -> Option<String> {
        e.queue(key, "Go on.");
        e.rt.start_for(key);
        e.live(key, |live| live.left.clone())
    }

    /// The unique id of the program of `key`'s terminal, written down with the terminal's task.
    fn terminal_of(e: &Ends, key: PaneKey) -> u64 {
        let pane = e.live(key, |live| live.pane_id.clone());
        let terminal = e.rt.programs().known.iter().find(|p| p.pane_id == pane).unwrap().identity.unwrap().unique;
        let rows = e.rt.board.ledger().member_processes(e.seat).unwrap();
        assert_eq!(rows.iter().find(|row| row.unique == terminal).unwrap().task_id, key.task);
        terminal
    }

    fn written_down(e: &Ends, its: &Identity, terminal: u64, task_id: Option<i64>) {
        let row = SeenProcess {
            boot: e.rt.identities.as_ref().unwrap().boot.clone(),
            pid: its.pid,
            unique: its.unique,
            version: its.version,
            closed: Closed::No,
            terminal,
            task_id,
            left_alone_said: false,
        };
        e.rt.board.ledger().member_process_seen(e.seat, &row).unwrap();
    }

    /// `key`'s terminal ends by itself before it got as far as idle.
    fn ends_early(e: &Ends, key: PaneKey) {
        let pane = e.live(key, |live| {
            assert!(!live.telling.idle_seen());
            live.pane_id.clone()
        });
        e.rt.panes.kill(&pane);
        e.rt.pane_ended(key, &pane);
        assert!(e.slot(key, |slot| slot.live.is_none()));
    }

    /// The host ends as the person ends it, and another opens the same store.
    fn another_host(e: &mut Ends, store: &Path) {
        e.rt.closing();
        e.rt.closed();
        e.rt = file_runtime(store).0;
        Arc::get_mut(&mut e.rt).unwrap().harnesses.insert("stand", e.stand.clone());
        e.rt.set_paused(e.project.id, false);
    }

    #[tokio::test]
    async fn one_is_said_once_with_its_task_across_tasks_and_a_host_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let mut e = file_ends(MemberRole::Worker, tmp.path());
        let [first, second, third, fourth] = [e.key, e.task(), e.task(), e.task()];
        let (watcher, _watching) = Survivor::running(&tmp.path().join("watch.sh"));
        let (server, _serving) = Survivor::running(&tmp.path().join("serve.sh"));
        assert!(watcher.said().starts_with("watch.sh ("), "{}", watcher.said());

        // T-1's terminal leaves the watcher as the host ends that terminal.
        assert_eq!(line_of(&e, first), None);
        written_down(&e, &watcher.0, terminal_of(&e, first), first.task);
        assert!(e.rt.end_pane(first));
        // Said on the next task's line, as left of T-1, and on no line after that.
        let of_first = format!("{} from {}", watcher.said(), task_label(first.task.unwrap()));
        assert_eq!(line_of(&e, second), Some(format!("leftover left alone, still running: {of_first}")));
        assert!(e.rt.end_pane(second));
        assert_eq!(line_of(&e, third), None);

        // Another that T-3's terminal leaves is said by the host that comes next, alone.
        written_down(&e, &server.0, terminal_of(&e, third), third.task);
        assert!(e.rt.end_pane(third));
        another_host(&mut e, tmp.path());
        let of_third = format!("{} from {}", server.said(), task_label(third.task.unwrap()));
        assert_eq!(line_of(&e, fourth), Some(format!("leftover left alone, still running: {of_third}")));
        assert!(e.rt.end_pane(fourth));
        another_host(&mut e, tmp.path());
        assert_eq!(line_of(&e, first), None);
        assert!(watcher.runs() && server.runs(), "what is left alone was ended");
    }

    /// What its line said is said again, by this host and by one that comes after it.
    #[tokio::test]
    async fn one_said_by_a_terminal_that_ended_before_idle_is_said_again() {
        let tmp = tempfile::tempdir().unwrap();
        let mut e = file_ends(MemberRole::Worker, tmp.path());
        let [first, second] = [e.key, e.task()];
        let (watcher, _watching) = Survivor::running(&tmp.path().join("watch.sh"));
        assert_eq!(line_of(&e, first), None);
        written_down(&e, &watcher.0, terminal_of(&e, first), first.task);
        assert!(e.rt.end_pane(first));

        let of_first = format!("{} from {}", watcher.said(), task_label(first.task.unwrap()));
        let said = Some(format!("leftover left alone, still running: {of_first}"));
        for _ in 0..2 {
            assert_eq!(line_of(&e, second), said);
            ends_early(&e, second);
        }
        another_host(&mut e, tmp.path());
        assert_eq!(line_of(&e, second), said);
        assert!(watcher.runs(), "what is left alone was ended");
    }

    /// Where the system keeps who started a process after that one is gone.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn one_not_seen_while_its_terminal_lived_is_said_once_as_a_possible_leftover() {
        let tmp = tempfile::tempdir().unwrap();
        let mut e = file_ends(MemberRole::Worker, tmp.path());
        let [first, second, third] = [e.key, e.task(), e.task()];
        let started = cf_process::Program::new("/bin/sh")
            .args(["-c", "sleep 90 </dev/null >/dev/null 2>&1 & sleep 0.3; echo $!"])
            .output()
            .unwrap();
        let pid = String::from_utf8_lossy(&started.stdout).trim().parse().unwrap();
        let job = Survivor(identity::of(pid).unwrap());
        // Only whoever started it was written down, for T-1's terminal, which the host ended.
        assert_eq!(line_of(&e, first), None);
        let starter = Identity { unique: job.0.starter, version: job.0.forker_version, ..job.0 };
        written_down(&e, &starter, terminal_of(&e, first), first.task);
        assert!(e.rt.end_pane(first));

        let of_first = format!("sleep (pid {pid}) from {}", task_label(first.task.unwrap()));
        // As a possible one again after a terminal that ended too early: whose it is is not
        // known by its having been said.
        let said = Some(format!("possible leftover left alone, still running: {of_first}"));
        assert_eq!(line_of(&e, second), said);
        ends_early(&e, second);
        assert_eq!(line_of(&e, second), said);
        // Not again, beside a terminal that runs, nor by another host, with one or with none.
        assert_eq!(line_of(&e, third), None);
        assert!(e.rt.end_pane(second) && e.rt.end_pane(third));
        another_host(&mut e, tmp.path());
        assert_eq!(line_of(&e, second), None);
        assert_eq!(line_of(&e, third), None);
        assert!(job.runs(), "what is left alone was ended");
    }

    #[tokio::test]
    async fn what_a_terminal_starts_is_written_down_with_its_task() {
        for role in [MemberRole::Worker, MemberRole::Lead] {
            let e = Ends::new(role);
            let (pane, child) = e.tree(e.key).await;
            let leader = identity::of(pane.handle.program().unwrap().pid).unwrap();
            e.rt.programs().known.iter_mut().find(|p| p.pane_id == pane.id).unwrap().identity = Some(leader);
            written_down(&e, &leader, leader.unique, e.key.task);
            e.rt.write_down_processes(&[e.seat]);
            let rows = e.rt.board.ledger().member_processes(e.seat).unwrap();
            let row = rows.iter().find(|row| row.pid == child.pid).expect("the child is written down");
            assert_eq!((row.terminal, row.task_id), (leader.unique, e.key.task), "{role:?}");
        }
    }
}
