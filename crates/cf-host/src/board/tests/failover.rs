//! Rests and failover: a refused model's or a spent quota's rest, which members share it, and
//! work moved onto a backup.

use super::*;

/// `ARCH-03` (T-987): the board's own move of a worker's running task, for a reason other than
/// quota, takes its terminal under the stop guard and moves the task once on that run's proven
/// end: its pass revoked, no stage left, the task the backup's. Observed: a real terminal's real
/// stop.
#[cfg(unix)]
#[tokio::test]
async fn stop_confirmed_failover_moves_task_to_backup_and_revokes_old_grant() {
    let e = teardown::Ends::new(MemberRole::Worker);
    let b = member_on(&e.rt, &e.project, "reserve", MemberRole::Worker, "stand", None, Some(e.seat));
    let pane = e.pane(e.key);
    let grant = e.live(e.key, |live| live.grant.clone());
    let (task, ledger) = (e.key.task.unwrap(), e.rt.board.ledger());
    assert_eq!(e.rt.moved_to_backup(e.key, &Cause::SignIn), FailoverOutcome::Moved);
    pane.assert_ended();
    assert!(ledger.run_grant_lookup(&grant).unwrap().unwrap().revoked_at_ms.is_some());
    assert!(ledger.pending_handoff_get(task).unwrap().is_none());
    assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(b.id));
    let stop = ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap();
    assert!(stop.proven_at_ms.is_some() && stop.run.pane_id == pane.id && stop.run.run_gen == pane.run_gen);
}

#[tokio::test]
async fn unavailable_model_refusal_records_cooldown_shown_in_member_view_and_cleared_on_start() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));

    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let refusal = cf_harness::record::Refusal {
        refused: cf_harness::record::Refused::ModelUnavailable,
        said: "404 model_not_found: gpt-retired".to_owned(),
        at_ms: Some(10_000),
        resets_at_ms: None,
    };
    let refused = Refused::of(&refusal, EpochMs::from_raw(10_000), QuotaScope::Bucket);
    assert!(refused.reason.contains("unavailable or moved"), "{}", refused.reason);
    let until = Refused::cooldown_until(&refusal, EpochMs::from_raw(10_000)).unwrap().as_u64();
    assert_eq!(until, 10_000 + MODEL_UNAVAILABLE_HOLD_MS);
    rt.board.record_cooldown(w1.id, until, &refused.reason).unwrap();

    // BoardView exposes cooldown_reason and cooldown_until_ms on MemberView.
    let BoardReply::Board { board } = rt.handle(None, Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap()
    else {
        panic!("expected Board");
    };
    let view = board.members.iter().find(|m| m.name == "w1").unwrap();
    assert_eq!(view.cooldown_reason.as_deref(), Some("model unavailable or moved"));
    assert_eq!(view.cooldown_until_ms, Some(until));

    // "Try again now" (MemberStart) clears the cooldown immediately.
    rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "w1".to_owned() }).unwrap();
    let BoardReply::Board { board } = rt.handle(None, Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap()
    else {
        panic!("expected Board");
    };
    let view = board.members.iter().find(|m| m.name == "w1").unwrap();
    assert_eq!(view.cooldown_reason, None);
    assert_eq!(view.cooldown_until_ms, None);
}

fn rest_of(rt: &BoardRuntime, member: &cf_ledger::Member) -> Option<(u64, String)> {
    rt.board.active_cooldown(member.id).unwrap().map(|c| (c.until_ms, c.reason))
}

/// A spent quota with its record's reset `resets_at_ms`, refused at `now`. Only the Unix-only
/// suites below use it.
#[cfg(unix)]
fn quota_at(now: u64, resets_at_ms: Option<u64>) -> cf_harness::record::Refusal {
    cf_harness::record::Refusal { at_ms: Some(now), resets_at_ms, ..refusal(cf_harness::record::Refused::Usage) }
}

/// An unavailable model rests its member alone; the person's `use-backup` rests no one.
#[tokio::test]
async fn an_unavailable_model_rests_its_member_alone_and_the_persons_use_backup_rests_no_one() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = named_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let source = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let backup = member_on(&rt, &p, "w1-b", MemberRole::Worker, "shared", None, Some(source.id));
    let sibling = member_on(&rt, &p, "w2", MemberRole::Worker, "shared", None, None);

    let gone = Refused::of(&refusal(cf_harness::record::Refused::ModelUnavailable), NOW_EPOCH, QuotaScope::Bucket);
    rt.rest_member(source.id, gone.cooldown().unwrap());
    assert_eq!(rest_of(&rt, &source).map(|(until, _)| until), Some(NOW + MODEL_UNAVAILABLE_HOLD_MS));
    assert_eq!(rest_of(&rt, &sibling), None);
    assert_eq!(rest_of(&rt, &backup), None);
    rt.board.clear_cooldown(source.id).unwrap();

    // The person's `use-backup` is never a rest (QM-05, m-1822). With nothing under way it
    // changes nothing at all: no rest of the primary, and its backup's own rest is kept.
    rt.board.record_cooldown(backup.id, NOW + 5_000, "spent").unwrap();
    let reply =
        rt.handle(None, Some("p"), None, None, BoardCall::MemberToBackup { name: "w1".to_owned(), now: true }).unwrap();
    assert!(matches!(reply, BoardReply::MemberSwitched { moves, .. } if moves.is_empty()));
    assert_eq!(rest_of(&rt, &source), None);
    assert_eq!(rest_of(&rt, &backup), Some((NOW + 5_000, "spent".to_owned())));
    assert_eq!(rest_of(&rt, &sibling), None);
}

/// A Lead exchanged onto its backup for an unavailable model passes on a longer operative hold
/// it already had, and never a history row of an earlier board's (`QM-11`, the extender's read).
#[tokio::test]
async fn a_lead_exchanged_onto_its_backup_passes_on_a_longer_operative_hold_and_never_history() {
    for (existing, carried) in [("weekly limit", true), ("quota reached", false)] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = named_runtime(tmp.path());
        let p = project_with_chief(&rt, tmp.path(), "p");
        let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "shared", None, None);
        let backup = member_on(&rt, &p, "lead1-b", MemberRole::Lead, "other", None, Some(lead.id));
        let long = NOW + 7 * MODEL_UNAVAILABLE_HOLD_MS;
        rt.board.record_cooldown(lead.id, long, existing).unwrap();
        let gone = Refused::of(&refusal(cf_harness::record::Refused::ModelUnavailable), NOW_EPOCH, QuotaScope::Member);
        let hold = gone.cooldown().unwrap();
        let outcome = rt.moved_to_backup_for(PaneKey::own(lead.id), &gone.as_cause(), None, Some(hold));
        assert_eq!(outcome, FailoverOutcome::Moved, "{existing}");
        // The backup row holds the unavailable runs now, and the longer operative hold with them.
        assert_eq!(rt.board.ledger().member(backup.id).unwrap().unwrap().harness, "shared");
        let until = if carried { long } else { hold.until_ms.as_u64() };
        assert_eq!(rest_of(&rt, &backup).map(|(until, _)| until), Some(until), "{existing}");
        assert_eq!(rest_of(&rt, &lead), None, "{existing}");
    }
}

/// A real `/bin/cat` in `key`'s terminal, under a grant issued for that run, in a turn or at
/// rest: a run a manual move binds to, and ends for real. Ended by the board, or by the test.
/// Only the Unix-only test below uses it.
#[cfg(unix)]
fn cat_in(rt: &BoardRuntime, project: &cf_ledger::Project, key: PaneKey, busy: bool) -> (String, i64, Arc<PaneHandle>) {
    let mut config = PaneConfig::new("/bin/cat", project.dir.clone()).with_env(rt.env());
    config.inherit = Some(Vec::new());
    let id = rt.panes.spawn(config).unwrap();
    let handle = rt.panes.get(&id).unwrap();
    let program = handle.program().unwrap();
    rt.programs().known.push(MemberProgram { member_id: key.member, pane_id: id.clone(), program, identity: None });
    let run_gen = rt.run_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let pass = format!("{GRANT_PREFIX}{}", Uuid::new_v4());
    rt.board.ledger().run_grant_issue(&pass, key.member, key.task, run_gen, 1).unwrap();
    let mut live = dummy_live_pane(&id, &pass, Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
    live.telling.status(0, Some(ProgramState::Idle));
    live.set_command_running(busy);
    rt.slots().entry(key).or_default().live = Some(live);
    (id, run_gen, handle)
}

/// A coordinator's own `use-backup --now`, or its default one made in the call, is answered by
/// its reply: the move's note is not echoed back to its inbox. The owner is told all the same of
/// a task another coordinator owns, of the person's `use-backup`, of a move made once at rest,
/// and of an automatic failover.
#[cfg(unix)]
#[tokio::test]
async fn a_coordinators_immediate_use_backup_is_not_echoed_back_to_it() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "mock", None, None);
    // w1..w5, each with a backup and a task under way given by `giver`.
    let mut keys = Vec::new();
    for (n, giver) in [&chief, &lead, &chief, &chief, &chief].into_iter().enumerate() {
        let worker = member_on(&rt, &p, &format!("w{}", n + 1), MemberRole::Worker, "mock", None, None);
        member_on(&rt, &p, &format!("w{}-b", n + 1), MemberRole::Worker, "mock", None, Some(worker.id));
        let key = routed_task_on(&rt, &p, &worker);
        rt.board.ledger().task_set_given_by(key.task.unwrap(), Some(giver.id)).unwrap();
        keys.push(key);
    }
    let moved_notes = |m: &cf_ledger::Member| -> Vec<Option<i64>> {
        let unread = rt.board.ledger().unread_for_member(m.id).unwrap();
        unread
            .into_iter()
            .filter(|n| n.from == Party::Board && n.body.contains(" is moved to @"))
            .map(|n| n.task_id)
            .collect()
    };
    let held_by = |key: PaneKey| rt.board.ledger().task(key.task.unwrap()).unwrap().unwrap().assignee;
    let by_chief = Caller::Member(chief.clone());

    // The Chief moves its own task at once: moved, and no note of it back to the Chief.
    rt.member_to_backup_call(&by_chief, &p, "w1", true, &mut None, &mut None).unwrap();
    assert_ne!(held_by(keys[0]), Some(keys[0].member));
    assert!(moved_notes(&chief).is_empty());
    // The Chief's own default request, its task with no terminal running: made in the call, its
    // reply says so, and no note of it back to the Chief either.
    let w6 = member_on(&rt, &p, "w6", MemberRole::Worker, "mock", None, None);
    let w6_b = member_on(&rt, &p, "w6-b", MemberRole::Worker, "mock", None, Some(w6.id));
    let idle = routed_task_on(&rt, &p, &w6);
    rt.board.ledger().task_set_given_by(idle.task.unwrap(), Some(chief.id)).unwrap();
    let made = rt.member_to_backup_call(&by_chief, &p, "w6", false, &mut None, &mut None).unwrap();
    let BoardReply::MemberSwitched { moves, .. } = made else { panic!("{made:?}") };
    let moves: Vec<_> =
        moves.iter().map(|m| (m.to.as_str(), m.assignee.as_str(), m.outcome, m.why.as_deref())).collect();
    assert_eq!(moves, [("w6-b", "w6-b", cf_proto::MoveOutcome::Moved, None)]);
    assert_eq!(held_by(idle), Some(w6_b.id));
    assert!(moved_notes(&chief).is_empty());
    // The Chief moves a lead's task at once: the lead is told.
    rt.member_to_backup_call(&by_chief, &p, "w2", true, &mut None, &mut None).unwrap();
    assert_eq!(moved_notes(&lead), [keys[1].task]);
    // The person's `use-backup`: the Chief is told.
    rt.member_to_backup_call(&Caller::Person, &p, "w3", true, &mut None, &mut None).unwrap();
    assert_eq!(moved_notes(&chief), [keys[2].task]);
    // Moved after the Chief's own request waited for the turn: while it waits, which is no
    // success, the Chief is told nothing; once it is made, one line. Observed: a real run under
    // its own grant, stopped for real at rest, its end proven before the move.
    let (pane, run_gen, handle) = cat_in(&rt, &p, keys[3], true);
    let waits = rt.member_to_backup_call(&by_chief, &p, "w4", false, &mut None, &mut None).unwrap();
    let after_turn = cf_proto::MoveOutcome::AfterTurn;
    assert!(
        matches!(waits, BoardReply::MemberSwitched { moves, .. } if moves.len() == 1 && moves[0].outcome == after_turn)
    );
    rt.after_turn_moves();
    assert!(handle.snapshot().alive);
    assert_eq!(held_by(keys[3]), Some(keys[3].member));
    assert_eq!(moved_notes(&chief), [keys[2].task]);
    rt.slots().get_mut(&keys[3]).unwrap().live.as_mut().unwrap().set_command_running(false);
    rt.after_turn_moves();
    assert!(!handle.snapshot().alive);
    let proof = rt.board.ledger().latest_stop(keys[3].member, keys[3].task).unwrap().unwrap();
    assert_eq!((proof.run.pane_id.as_str(), proof.run.run_gen), (pane.as_str(), run_gen));
    assert!(proof.proven_at_ms.is_some());
    assert_ne!(held_by(keys[3]), Some(keys[3].member));
    assert_eq!(moved_notes(&chief), [keys[2].task, keys[3].task]);
    rt.after_turn_moves();
    assert_eq!(moved_notes(&chief), [keys[2].task, keys[3].task]);
    // An automatic failover: the Chief is told.
    assert_eq!(
        rt.moved_to_backup(
            keys[4],
            &Cause::ProviderRefusal {
                kind: RefusalCause::Usage,
                detail: "quota ran out",
                said: None,
                backup_why: None
            },
        ),
        FailoverOutcome::Moved
    );
    assert_eq!(moved_notes(&chief), [keys[2].task, keys[3].task, keys[4].task]);
    // The person is told of none of them.
    let person = rt.board.ledger().unread_for_person(p.id).unwrap();
    assert!(person.iter().all(|n| !n.body.contains(" is moved to @")), "{person:?}");
}

#[cfg(unix)]
mod qm04 {
    use super::*;
    use cf_ledger::{HeldWhy, RefusalCoverage};
    use teardown::{ControlledPane, Ends};

    fn reserve(e: &Ends) -> Member {
        member_on(&e.rt, &e.project, "reserve", MemberRole::Lead, "stand", Some("reserve-model"), Some(e.seat))
    }

    /// `m-4326`: a Lead's own terminal taken for the board's exchange onto its backup is said to
    /// be gone at once, while its end is still awaited, not only once the backup runs.
    #[tokio::test]
    async fn a_lead_taken_for_its_exchange_is_announced_before_its_end_observed() {
        let e = Ends::new(MemberRole::Lead);
        let backup = reserve(&e);
        let pane = e.pane(e.key);
        let mut announced = e.rt.subscribe();
        let (ready, waiting) = std::sync::mpsc::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let outcome = std::thread::scope(|scope| {
            let moved = scope.spawn(|| {
                let mut outcome = None;
                teardown::with_delayed_result(ready, resume, || {
                    outcome = Some(e.rt.moved_to_backup_for(e.key, &Cause::SignIn, Some(&pane.id), None));
                });
                outcome
            });
            waiting.recv_timeout(teardown::PATIENCE).unwrap();
            assert!(e.slot(e.key, |slot| slot.live.is_none()));
            assert!(announced.try_recv().is_ok(), "its terminal taken is announced while its end is awaited");
            release.send(()).unwrap();
            moved.join().unwrap()
        });
        assert_eq!(outcome, Some(FailoverOutcome::Moved));
        pane.assert_ended();
        assert_eq!(e.member().model, backup.model);
    }

    fn queued(e: &Ends) -> Vec<i64> {
        e.rt.board
            .ledger()
            .unread_for_member(e.seat)
            .unwrap()
            .iter()
            .filter(|m| m.kind != cf_proto::MessageKind::Handover)
            .map(|m| m.id)
            .collect()
    }

    fn manual(e: &Ends, now: bool) -> Result<BoardReply, BoardError> {
        e.call(BoardCall::MemberToBackup { name: "seat".to_owned(), now })
    }

    #[tokio::test]
    async fn qm_a12_standing_attention_observed() {
        for role in [MemberRole::Chief, MemberRole::Counsel, MemberRole::Lead] {
            let e = Ends::new(role);
            let ledger = e.rt.board.ledger();
            let pane = e.pane(e.key);
            let before = [e.queue(e.key, "one"), e.queue(e.key, "two")];
            fail(&e, &pane);
            let fact = ledger.refusal(e.seat, None).unwrap().unwrap();
            assert!(fact.told);
            assert_eq!(fact.coverage, RefusalCoverage::Held(HeldWhy::NoBackup));
            assert_eq!(fact.heading, "quota reached");
            assert!(rest_of(&e.rt, &e.member()).is_none());
            // QM-11: no row at all, not even one read as history.
            assert_eq!(ledger.member_cooldown_raw(e.seat).unwrap(), None);
            e.passes();
            pane.assert_runs();
            assert_eq!(queued(&e), before);
            assert!(e.rt.quota_recoveries_due().is_empty());
            assert!(e.live(e.key, |live| !live.quota_recover_now));
            let notes = if role == MemberRole::Lead {
                ledger.unread_for_member(ledger.chief(e.project.id).unwrap().unwrap().id).unwrap()
            } else {
                ledger.unread_for_person(e.project.id).unwrap()
            };
            assert_eq!(notes.len(), 1);
            let cause = Cause::ProviderRefusal {
                kind: RefusalCause::Usage,
                detail: "quota reached; resets in about 0 h 1 min",
                said: Some("limit"),
                backup_why: None,
            };
            let reader = if role == MemberRole::Lead { text::Reader::Chief } else { text::Reader::Person };
            assert_eq!(notes[0].body, text::coordinator_attention_body(role, "seat", &cause, false, reader));
            // Person ALWAYS gets exactly 1 diagnostic note: directly for Chief/Counsel, or as the
            // single technical diagnostic note for Lead (`m-4431`).
            assert_eq!(ledger.unread_for_person(e.project.id).unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn qm_a13_a29_lead_swap_and_second_refusal_observed() {
        let e = Ends::new(MemberRole::Lead);
        let b = reserve(&e);
        let ledger = e.rt.board.ledger();
        ledger.member_cooldown_set(b.id, NOW + 100_000, "quota reached").unwrap();
        let pane = e.pane(e.key);
        let before = [e.queue(e.key, "one"), e.queue(e.key, "two")];
        e.live(e.key, |live| {
            live.telling.status(1, Some(ProgramState::Working));
        });
        let end = e.rt.record_report(e.key, &pane.id, Some((ProgramState::Done, None))).unwrap();
        let mut credit = refusal(cf_harness::record::Refused::Credits);
        credit.said = "private".into();
        e.rt.turn_ended_as_known(end, Some(credit), None, None);
        let fact = ledger.refusal(e.seat, None).unwrap().unwrap();
        assert_eq!(fact.coverage, RefusalCoverage::Swapped);
        assert_eq!(fact.heading, "account out of credit");
        assert_eq!(fact.to_member_id, Some(b.id));
        assert!(!fact.told);
        pane.assert_ended();
        assert!(ledger.latest_stop(e.seat, None).unwrap().unwrap().proven_at_ms.is_some());
        assert_eq!(e.member().model, b.model);
        assert_eq!(ledger.member(b.id).unwrap().unwrap().model, None);
        assert_eq!(queued(&e), before);
        assert_eq!(ledger.earlier_conversations(e.seat).unwrap().len(), 1);
        assert!(rest_of(&e.rt, &e.member()).is_none() && rest_of(&e.rt, &b).is_none());
        // QM-11: the swap writes no row for the seat, and carries no history row to it.
        assert_eq!(ledger.member_cooldown_raw(e.seat).unwrap(), None);
        let chief = ledger.chief(e.project.id).unwrap().unwrap();
        assert!(ledger.unread_for_member(chief.id).unwrap().is_empty());
        assert!(ledger.unread_for_person(e.project.id).unwrap().is_empty());
        let next = e.pane(e.key);
        // A handover turn on the backup says nothing about the original route.
        e.rt.record_report(e.key, &next.id, Some((ProgramState::Working, None)));
        let end = e.rt.record_report(e.key, &next.id, Some((ProgramState::Done, None))).unwrap();
        e.rt.turn_ended_as_known(end, None, None, None);
        assert_eq!(ledger.refusal(e.seat, None).unwrap().unwrap(), fact);
        fail(&e, &next);
        let held = ledger.refusal(e.seat, None).unwrap().unwrap();
        assert_eq!(held.coverage, RefusalCoverage::Held(HeldWhy::AlreadySwapped));
        assert_eq!(held.to_member_id, Some(b.id));
        assert!(held.told);
        assert_eq!(ledger.member_cooldown_raw(e.seat).unwrap(), None);
        next.assert_runs();
        assert_eq!(ledger.unread_for_member(chief.id).unwrap().len(), 1);
        let note = &ledger.unread_for_member(chief.id).unwrap()[0].body;
        assert!(note.contains("Blocked") && note.contains("one message") && !note.contains("quota"), "{note}");
        assert_eq!(e.member().model, b.model);
        manual(&e, true).unwrap();
        next.assert_ended();
        assert_eq!(e.member().model, None);
        // An explicit owner override after both routes were tried is still available.
        assert!(ledger.refusal(e.seat, None).unwrap().is_none());
    }

    #[tokio::test]
    async fn qm_lead_three_paths_injected() {
        for now in [None, Some(true), Some(false)] {
            let e = Ends::new(MemberRole::Lead);
            let b = reserve(&e);
            let ledger = e.rt.board.ledger();
            let pane = e.pane(e.key);
            let before = [e.queue(e.key, "one"), e.queue(e.key, "two")];
            teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
            match now {
                None => fail(&e, &pane),
                Some(true) => assert!(manual(&e, true).is_err()),
                Some(false) => {
                    manual(&e, false).unwrap();
                    e.rt.switch_when_at_rest(e.seat);
                }
            }
            assert!(e.rt.start_blocked(e.key).is_some());
            pane.assert_ended();
            assert_eq!(e.member().model, None);
            assert_eq!(ledger.member(b.id).unwrap().unwrap(), b);
            let request = ledger.switch_of(e.seat).unwrap().unwrap();
            if now.is_none() {
                assert_eq!(ledger.refusal(e.seat, None).unwrap().unwrap().coverage, RefusalCoverage::Blocked);
            } else {
                assert_eq!(e.slot(e.key, |s| s.swap_by), Some(Party::Person));
            }
            assert!(manual(&e, true).is_err());
            e.rt.seen_ended(&pane.id);
            e.rt.stop_guard_end(e.key, &pane.id, pane.run_gen + 1, true);
            e.passes();
            assert!(e.start().is_err());
            assert_eq!(ledger.switch_of(e.seat).unwrap().unwrap(), request);
            assert_eq!(
                e.slot(e.key, |s| s.start_error.clone()).as_deref(),
                Some("its terminal did not confirm its stop")
            );
            let notes = ledger.unread_for_person(e.project.id).unwrap();
            assert_eq!(notes.len(), usize::from(now.is_none()));
            if now.is_none() {
                assert!(ledger.refusal(e.seat, None).unwrap().unwrap().told);
                assert!(
                    notes[0].body.contains("@seat has not switched to its backup (quota reached")
                        && notes[0].body.contains("because its terminal did not confirm its stop.")
                        && notes[0].body.contains("> limit"),
                    "{}",
                    notes[0].body
                );
            }
            assert_eq!(queued(&e), before);
            assert!(e.launches().is_empty());
            assert!(e.rt.end_leftovers(&pane.handle));
            e.passes();
            assert_eq!(ledger.earlier_conversations(e.seat).unwrap().len(), 1);
            assert_eq!(e.member().model, b.model);
            assert_eq!(queued(&e), before);
            assert!(ledger.switch_of(e.seat).unwrap().is_none());
            assert_eq!(e.launches().len(), 1);
            assert_eq!(
                ledger.refusal(e.seat, None).unwrap().map(|r| r.coverage),
                now.is_none().then_some(RefusalCoverage::Swapped)
            );
        }
    }

    #[tokio::test]
    async fn qm_a12_only_fresh_messages_retry_observed() {
        let e = Ends::new(MemberRole::Counsel);
        let ledger = e.rt.board.ledger();
        let pane = e.pane(e.key);
        let mut ids = vec![e.queue(e.key, "one"), e.queue(e.key, "two")];
        fail(&e, &pane);
        let incident = ledger.refusal(e.seat, None).unwrap().unwrap();
        e.passes();
        assert_eq!(queued(&e), ids);
        ids.push(e.queue(e.key, "again"));
        e.passes();
        // Off this thread, its launch is asked for before its terminal is in its slot.
        e.until(|e| {
            e.slot(e.key, |s| s.start_error.is_some() || s.live.as_ref().is_some_and(|live| live.pane_id != pane.id))
        })
        .await;
        assert_eq!(e.slot(e.key, |s| s.start_error.clone()), None);
        e.passes();
        pane.assert_ended();
        assert_eq!(e.launches().len(), 1);
        assert_eq!(ledger.refusal(e.seat, None).unwrap().unwrap(), incident);
        assert_eq!(queued(&e), ids);
        let next = e.started(e.key);
        fail(&e, &next);
        assert_eq!(ledger.unread_for_person(e.project.id).unwrap().len(), 1);
        assert_eq!(ledger.refusal(e.seat, None).unwrap().unwrap(), incident);
        e.passes();
        assert_eq!(e.launches().len(), 1);
        assert_eq!(e.start().unwrap(), None);
        next.assert_ended();
        assert_eq!(e.launches().len(), 2);
        assert_eq!(ledger.refusal(e.seat, None).unwrap().unwrap(), incident);
        assert_eq!(queued(&e), ids);
    }

    #[tokio::test]
    async fn qm_a28_no_effect_and_stale_done_observed() {
        for why in ["stopped", "paused", "closing", "new turn"] {
            let e = Ends::new(MemberRole::Lead);
            reserve(&e);
            let ledger = e.rt.board.ledger();
            let pane = e.pane(e.key);
            let before = [e.queue(e.key, "one"), e.queue(e.key, "two")];
            match why {
                "stopped" => ledger.member_set_stopped(e.seat, true).unwrap(),
                "paused" => e.rt.set_paused(e.project.id, true),
                "closing" => e.rt.closing.store(true, std::sync::atomic::Ordering::SeqCst),
                _ => {}
            }
            if why == "new turn" {
                e.live(e.key, |l| {
                    l.telling.status(1, Some(ProgramState::Working));
                });
                let end = e.rt.record_report(e.key, &pane.id, Some((ProgramState::Done, None))).unwrap();
                e.rt.record_report(e.key, &pane.id, Some((ProgramState::Working, None)));
                e.rt.turn_ended_as_known(end, Some(quota_at(NOW, None)), None, None);
            } else {
                fail(&e, &pane);
            }
            pane.assert_runs();
            assert!(ledger.refusal(e.seat, None).unwrap().is_none());
            assert!(ledger.switch_of(e.seat).unwrap().is_none());
            assert!(ledger.latest_stop(e.seat, None).unwrap().is_none());
            assert!(ledger.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_none());
            assert_eq!(queued(&e), before);
            assert!(ledger.unread_for_person(e.project.id).unwrap().is_empty());
            assert!(ledger.unread_for_member(ledger.chief(e.project.id).unwrap().unwrap().id).unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn qm_lead_recheck_before_commit_observed() {
        for why in ["paused", "stopped", "backup", "superseded", "closing"] {
            let e = Ends::new(MemberRole::Lead);
            let b = reserve(&e);
            let ledger = e.rt.board.ledger();
            let pane = e.pane(e.key);
            let before = [e.queue(e.key, "one"), e.queue(e.key, "two")];
            during_stop(&e, &pane, || {
                assert!(e.rt.input_owner.gate(&pane.id).try_lock().is_ok());
                assert_eq!(ledger.refusal(e.seat, None).unwrap().unwrap().coverage, RefusalCoverage::Blocked);
                assert!(ledger.earlier_conversations(e.seat).unwrap().is_empty());
                assert_eq!(queued(&e), before);
                assert!(manual(&e, true).is_err());
                match why {
                    "paused" => {
                        e.rt.set_paused(e.project.id, true);
                        e.rt.set_paused(e.project.id, false);
                    }
                    "stopped" => {
                        e.stop();
                    }
                    "backup" => ledger.member_set_stopped(b.id, true).unwrap(),
                    "superseded" => {
                        let mut other = ledger.switch_of(e.seat).unwrap().unwrap();
                        other.asked_at_ms += 1;
                        ledger.switch_set(e.seat, &other).unwrap();
                    }
                    _ => e.rt.closing.store(true, std::sync::atomic::Ordering::SeqCst),
                }
            });
            assert!(ledger.latest_stop(e.seat, None).unwrap().unwrap().proven_at_ms.is_some());
            e.passes();
            assert!(e.launches().is_empty());
            assert!(ledger.earlier_conversations(e.seat).unwrap().is_empty());
            assert_eq!(e.member().model, None);
            assert_eq!(ledger.member(b.id).unwrap().unwrap().model, b.model);
            assert_eq!(queued(&e), before);
            if why == "stopped" {
                assert!(e.member().stopped);
            }
            if why == "superseded" {
                assert_eq!(ledger.switch_of(e.seat).unwrap().unwrap().asked_at_ms, NOW + 1);
            }
        }
    }

    #[tokio::test]
    async fn qm_lead_unproven_reopen_without_pane() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, _) = file_runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "p");
        let seat = member_on(&rt, &p, "lead", MemberRole::Lead, "mock", None, None);
        let b = member_on(&rt, &p, "reserve", MemberRole::Lead, "mock", Some("new"), Some(seat.id));
        let ledger = rt.board.ledger();
        let run = cf_ledger::StopRun {
            member_id: seat.id,
            task_id: None,
            pane_id: "fixture".into(),
            run_gen: 4,
            host_open: ledger.host_open(),
        };
        ledger.protect_stop(&run).unwrap();
        let request = rt.exchange_request(&b, Some("quota reached".into()));
        ledger.switch_set(seat.id, &request).unwrap();
        ledger
            .refusal_record(&cf_ledger::Refusal {
                member_id: seat.id,
                task_id: None,
                kind: cf_ledger::RefusalKind::Usage,
                heading: "quota reached".into(),
                at_ms: NOW,
                provider_reset_ms: None,
                coverage: RefusalCoverage::Blocked,
                to_member_id: Some(b.id),
                told: false,
                stage_id: None,
            })
            .unwrap();
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
        for body in ["one", "two"] {
            ledger
                .message_add(
                    &cf_ledger::NewMessage {
                        project_id: p.id,
                        to: Party::Member(seat.id),
                        from: Party::Member(chief.id),
                        task_id: None,
                        kind: cf_proto::MessageKind::Note,
                        body,
                        reply_to: None,
                        subject_member_id: None,
                    },
                    NOW,
                )
                .unwrap();
        }
        let before = ledger.unread_for_member(seat.id).unwrap();
        drop(rt);
        let (rt, _) = file_runtime(tmp.path());
        let ledger = rt.board.ledger();
        rt.set_paused(p.id, false);
        assert!(rt.start_blocked(PaneKey::own(seat.id)).is_some());
        for now in [false, true] {
            let call = BoardCall::MemberToBackup { name: "lead".to_owned(), now };
            assert!(rt.handle(None, Some("p"), None, None, call).is_err());
            rt.switch_when_at_rest(seat.id);
        }
        assert_eq!(ledger.switch_of(seat.id).unwrap(), Some(request));
        assert_eq!(ledger.member(seat.id).unwrap(), Some(seat));
        assert_eq!(ledger.member(b.id).unwrap(), Some(b));
        assert_eq!(ledger.unread_for_member(run.member_id).unwrap(), before);
        assert!(ledger.stop_unproven(run.member_id, None).unwrap());
    }

    #[tokio::test]
    async fn qm_lead_rate_and_operative_hold_observed() {
        for rate in [true, false] {
            let e = Ends::new(MemberRole::Lead);
            let ledger = e.rt.board.ledger();
            let b = reserve(&e);
            let pane = e.pane(e.key);
            let chief = ledger.chief(e.project.id).unwrap().unwrap().id;
            if rate {
                let seq = e.live(e.key, |l| {
                    l.telling.status(1, Some(ProgramState::Error));
                    l.error_seq
                });
                e.rt.error_stood(e.key, &pane.id, seq, None, (Some(refusal(cf_harness::record::Refused::Rate)), None));
                assert!(ledger.refusal(e.seat, None).unwrap().is_none());
                assert_eq!(e.rt.error_streaks.count(e.seat), 0);
            } else {
                ledger.member_cooldown_set(b.id, NOW + 99_999, "repeated harness errors").unwrap();
                fail(&e, &pane);
                assert_eq!(
                    ledger.refusal(e.seat, None).unwrap().unwrap().coverage,
                    RefusalCoverage::Held(HeldWhy::BackupHeld(cf_ledger::BackupHold::Errors))
                );
                assert!(rest_of(&e.rt, &b).is_some());
            }
            pane.assert_runs();
            assert_eq!(ledger.unread_for_member(chief).unwrap().len(), 1);
            assert_eq!(
                ledger.unread_for_person(e.project.id).unwrap().len(),
                usize::from(!rate),
                "rate sends 0 diagnostic notes to Person; held Lead sends 1"
            );
            assert!(ledger.switch_of(e.seat).unwrap().is_none());
            assert!(rest_of(&e.rt, &e.member()).is_none());
        }
    }

    #[tokio::test]
    async fn qm_a12_held_reopen_and_clean_turn() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, _) = file_runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "p");
        let seat = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
        let key = PaneKey::own(seat.id);
        let report = |rt: &Arc<BoardRuntime>, pane: &str| {
            rt.board.ledger().run_grant_issue(pane, seat.id, None, 1, NOW).unwrap();
            let mut live = dummy_live_pane(pane, pane, Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
            live.telling.status(1, Some(ProgramState::Error));
            rt.slots().entry(key).or_default().live = Some(live);
            rt.error_stood(key, pane, 0, None, (Some(quota_at(NOW, None)), None));
        };
        for body in ["old one", "old two"] {
            rt.board.say_about(&Caller::Person, &p, "chief", body, None).unwrap();
        }
        report(&rt, "first");
        let ledger = rt.board.ledger();
        let fact = ledger.refusal(seat.id, None).unwrap().unwrap();
        let unread = ledger.unread_for_member(seat.id).unwrap();
        assert_eq!(unread.len(), 2);
        let notes = ledger.unread_for_person(p.id).unwrap();
        assert_eq!(notes.len(), 1);
        drop(rt);
        let (rt, _) = file_runtime(tmp.path());
        let ledger = rt.board.ledger();
        assert!(!rt.fresh_for_seat(key));
        rt.set_paused(p.id, false);
        assert!(rt
            .start_by_the_person(&seat, key, lifecycle::ConvCheck::Unchecked, lifecycle::StartRequest::ProjectResume)
            .unwrap()
            .is_some());
        assert_eq!(ledger.unread_for_member(seat.id).unwrap(), unread);
        rt.board.say_about(&Caller::Person, &p, "chief", "new", None).unwrap();
        assert!(rt.fresh_for_seat(key));
        report(&rt, "second");
        assert_eq!(ledger.refusal(seat.id, None).unwrap().unwrap(), fact);
        assert_eq!(ledger.unread_for_person(p.id).unwrap(), notes);
        rt.record_report(key, "second", Some((ProgramState::Working, None)));
        let end = rt.record_report(key, "second", Some((ProgramState::Done, None))).unwrap();
        rt.turn_ended_as_known(end, None, None, None);
        assert!(ledger.refusal(seat.id, None).unwrap().is_none());
    }

    #[tokio::test]
    async fn qm_lead_pending_credit_eof_observed() {
        let e = Ends::new(MemberRole::Lead);
        let b = reserve(&e);
        let before = [e.queue(e.key, "one"), e.queue(e.key, "two")];
        let pane = credit_at_exit(&e);
        let ledger = e.rt.board.ledger();
        e.until(|_| ledger.refusal(e.seat, None).unwrap().is_some_and(|f| f.coverage == RefusalCoverage::Swapped))
            .await;
        assert_eq!(queued(&e), before);
        assert_eq!(e.member().model, b.model);
        let proof = ledger.latest_stop(e.seat, None).unwrap().unwrap();
        assert_eq!((proof.run.pane_id, proof.run.run_gen), (pane.id, pane.run_gen));
        assert!(proof.proven_at_ms.is_some());
        assert!(ledger.unread_for_person(e.project.id).unwrap().is_empty());
    }

    // Persist just the test board across runtime instances. Every process
    // remains an Ends child with the fixture's own input, tree and cleanup.
    fn file_lead(tmp: &Path) -> Ends {
        let mut e = Ends::new(MemberRole::Lead);
        e.rt = file_runtime(tmp).0;
        Arc::get_mut(&mut e.rt).unwrap().harnesses.insert("stand", e.stand.clone());
        e.project = project_of(&e.rt, tmp, "p");
        e.owner = member_on(&e.rt, &e.project, "chief", MemberRole::Chief, "stand", None, None).id;
        let live = dummy_live_pane("chief", "chief", Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
        e.rt.slots().entry(PaneKey::own(e.owner)).or_default().live = Some(live);
        e.seat = member_on(&e.rt, &e.project, "seat", MemberRole::Lead, "stand", None, None).id;
        e.key = PaneKey::own(e.seat);
        e
    }

    fn assert_interrupted(rt: &BoardRuntime, seat: i64, target: &Member) {
        let ledger = rt.board.ledger();
        let fact = ledger.refusal(seat, None).unwrap().unwrap();
        assert_eq!(fact.coverage, RefusalCoverage::Held(HeldWhy::MoveNotCommitted));
        assert_eq!(fact.to_member_id, Some(target.id));
        assert!(!fact.told);
        assert!(ledger.switch_of(seat).unwrap().is_none());
        let member = ledger.member(seat).unwrap().unwrap();
        let shown = rt.board.member_limit(&member, None, true).unwrap().unwrap();
        assert_eq!(
            shown.coverage,
            Some(cf_proto::Coverage::Held {
                why: cf_proto::board::HeldWhy::MoveNotCommitted { to: target.name.clone() },
            })
        );
        let chief = ledger.chief(target.project_id).unwrap().unwrap();
        assert!(ledger.unread_for_member(chief.id).unwrap().is_empty());
        assert!(ledger.unread_for_person(target.project_id).unwrap().is_empty());
    }

    #[tokio::test]
    async fn qm_exchange_interruption_keeps_target_observed() {
        for reason in ["pause", "stop", "close"] {
            let tmp = tempfile::tempdir().unwrap();
            let e = file_lead(tmp.path());
            let backup = reserve(&e);
            let pane = e.pane(e.key);
            let ids = [e.queue(e.key, "old one"), e.queue(e.key, "old two")];
            during_stop(&e, &pane, || match reason {
                "pause" => e.rt.set_paused(e.project.id, true),
                "stop" => {
                    e.stop();
                }
                _ => e.rt.closing(),
            });
            assert_interrupted(&e.rt, e.seat, &backup);
            e.rt.set_paused(e.project.id, false);
            e.passes();
            assert!(e.launches().is_empty());
            assert_eq!(queued(&e), ids);
            let seat = e.seat;
            drop(e);
            let (rt, _) = file_runtime(tmp.path());
            rt.set_paused(backup.project_id, false);
            rt.switch_when_at_rest(seat);
            assert_interrupted(&rt, seat, &backup);
            assert!(!rt.fresh_for_seat(PaneKey::own(seat)));
        }
    }

    #[tokio::test]
    async fn qm_exchange_close_records_proof_before_waiter_observed() {
        let tmp = tempfile::tempdir().unwrap();
        let e = file_lead(tmp.path());
        let b = reserve(&e);
        let pane = e.pane(e.key);
        let before = [e.queue(e.key, "first"), e.queue(e.key, "second")];
        let run = taken_for_refusal(&e, &b, &pane);
        e.rt.closing();
        e.rt.closed();
        pane.assert_ended();
        assert!(e.rt.board.ledger().stop_protection(&run).unwrap().unwrap().proven_at_ms.is_some());
        assert_eq!(queued(&e), before);
        // No waiter's finish_exchange before reopen.
        let seat = e.seat;
        drop(e);
        let (rt, _) = file_runtime(tmp.path());
        rt.set_paused(b.project_id, false);
        rt.switch_when_at_rest(seat);
        assert_interrupted(&rt, seat, &b);
        assert_eq!(rt.board.ledger().member(seat).unwrap().unwrap().model, None);
        assert_eq!(rt.board.ledger().member(b.id).unwrap().unwrap(), b);
    }

    /// The Lead's terminal taken for its exchange onto `b`, as a quota refusal takes it
    /// (`refuse_seat`), under its input gate and the turn: the run it waits for.
    fn taken_for_refusal(e: &Ends, b: &Member, pane: &ControlledPane) -> cf_ledger::StopRun {
        let gate = e.rt.input_owner.gate(&pane.id);
        let _held = gate.lock().unwrap();
        let _turn = e.rt.turn.lock().unwrap();
        let request = e.rt.exchange_request(b, Some("quota reached".into()));
        let fact = cf_ledger::Refusal {
            member_id: e.seat,
            task_id: None,
            kind: cf_ledger::RefusalKind::Usage,
            heading: "quota reached".into(),
            at_ms: request.asked_at_ms,
            provider_reset_ms: None,
            coverage: RefusalCoverage::Blocked,
            to_member_id: Some(b.id),
            told: false,
            stage_id: None,
        };
        e.rt.take_exchange(
            &e.member(),
            b.clone(),
            request,
            &pane.id,
            AutoExchange { fact: Some(fact), ..Default::default() },
        )
        .unwrap()
    }

    /// `QM-04`, `QM-05` (T-987): [`taken_for_refusal`]'s exchange has let the turn go; before
    /// its owner's first look at that run's end, the pane's own watcher proves it, lifts its guard
    /// and lets the pane go, so nothing of that run is left to wait for. That run's own proof is
    /// its end: the exchange is made once, on that run, nobody is told it is held, and the swapped
    /// seat starts once. Observed: the real stop, its result and the watcher's look. Seeded: the
    /// ordering, by holding the taken run until after the watcher's look, as `on_refusal` does
    /// off the turn.
    #[tokio::test]
    async fn qm_exchange_proven_by_its_watcher_before_its_owner_looks_is_made_once_observed() {
        let e = Ends::new(MemberRole::Lead);
        let b = reserve(&e);
        let pane = e.pane(e.key);
        let l = e.rt.board.ledger();
        let before = [e.queue(e.key, "first"), e.queue(e.key, "second")];
        let run = taken_for_refusal(&e, &b, &pane);
        assert!(e.rt.end_leftovers(&pane.handle));
        pane.assert_ended();
        let proof = l.latest_stop(e.seat, None).unwrap().unwrap();
        assert!(proof.proven_at_ms.is_some() && proof.run == run && e.rt.panes.get(&pane.id).is_none());
        assert!(e.slot(e.key, |s| s.stop_guard.is_none() && s.live.is_none()));
        assert_eq!(e.rt.wait_exchange(&run), FailoverOutcome::Moved);
        assert_eq!(l.refusal(e.seat, None).unwrap().unwrap().coverage, RefusalCoverage::Swapped);
        assert_eq!(e.member().model, b.model);
        assert!(l.switch_of(e.seat).unwrap().is_none());
        assert_eq!(e.slot(e.key, |s| s.start_error.clone()), None);
        assert_eq!(l.unread_for_person(e.project.id).unwrap().len(), 0);
        assert_eq!(queued(&e), before);
        e.passes();
        e.passes();
        assert_eq!(e.launches().len(), 1);
        assert_eq!(l.latest_stop(e.seat, None).unwrap().map(|p| p.id), Some(proof.id));
    }

    fn assign_feature(e: &Ends) -> i64 {
        let chief = e.rt.board.ledger().chief(e.project.id).unwrap().unwrap();
        let task =
            e.rt.board
                .task_new_given(&Caller::Member(chief), &e.project, "New feature", "Implement it.", "seat")
                .unwrap();
        assert_eq!(task.assignee, Some(e.seat));
        task.id
    }

    fn assignment_during_exchange(delayed: bool) {
        let e = Ends::new(MemberRole::Lead);
        let b = reserve(&e);
        let pane = e.pane(e.key);
        let l = e.rt.board.ledger();
        let mut before = vec![e.queue(e.key, "old one"), e.queue(e.key, "old two")];
        let mut assignment = None;
        let mut assign = || {
            let request = l.switch_of(e.seat).unwrap().unwrap();
            let task = assign_feature(&e);
            let notice = l.unread_for_member(e.seat).unwrap().into_iter().find(|m| m.task_id == Some(task)).unwrap();
            before.push(notice.id);
            assert_eq!(queued(&e), before);
            assert_eq!(l.switch_of(e.seat).unwrap(), Some(request));
            let proof = l.latest_stop(e.seat, None).unwrap().unwrap();
            assert!(proof.proven_at_ms.is_none());
            assert_eq!(proof.run.pane_id, pane.id);
            assert_eq!(proof.run.run_gen, pane.run_gen);
            assignment = Some((task, proof.run));
        };
        if delayed {
            teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
            fail(&e, &pane);
            pane.assert_ended();
            assign();
            e.passes();
            assert!(e.launches().is_empty());
            assert!(e.rt.end_leftovers(&pane.handle));
        } else {
            during_stop(&e, &pane, assign);
        }
        e.passes();
        let (task, run) = assignment.unwrap();
        let proof = l.latest_stop(e.seat, None).unwrap().unwrap();
        assert_eq!(proof.run, run);
        assert!(proof.proven_at_ms.is_some());
        assert_eq!(l.task(task).unwrap().unwrap().assignee, Some(e.seat));
        assert_eq!(queued(&e), before);
        assert_eq!(l.refusal(e.seat, None).unwrap().unwrap().coverage, RefusalCoverage::Swapped);
        assert_eq!(e.member().model, b.model);
        assert_eq!(e.launches().len(), 1);
        assert_eq!(l.earlier_conversations(e.seat).unwrap().len(), 1);
        assert!(l.switch_of(e.seat).unwrap().is_none());
        assert_eq!(l.unread_for_person(e.project.id).unwrap().len(), usize::from(delayed));
    }

    #[tokio::test]
    async fn qm_exchange_assignment_during_stop_observed() {
        assignment_during_exchange(false);
    }

    #[tokio::test]
    async fn qm_exchange_assignment_while_blocked_injected() {
        assignment_during_exchange(true);
    }

    fn lost_reserve(delayed: bool) {
        let tmp = tempfile::tempdir().unwrap();
        let e = file_lead(tmp.path());
        let b = reserve(&e);
        let pane = e.pane(e.key);
        let l = e.rt.board.ledger();
        let before = [e.queue(e.key, "old one"), e.queue(e.key, "old two")];
        if delayed {
            teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
            fail(&e, &pane);
            pane.assert_ended();
            let blocked = l.refusal(e.seat, None).unwrap().unwrap();
            assert!(blocked.told);
            assert_eq!(blocked.coverage, RefusalCoverage::Blocked);
            assert_eq!(l.unread_for_person(e.project.id).unwrap().len(), 1);
            assert!(l.unread_for_member(e.owner).unwrap().is_empty());
            l.member_set_stopped(b.id, true).unwrap();
            e.passes();
            assert!(l.stop_unproven(e.seat, None).unwrap());
            assert!(e.rt.end_leftovers(&pane.handle));
        } else {
            during_stop(&e, &pane, || l.member_set_stopped(b.id, true).unwrap());
        }
        e.passes();
        let (seat, project, key) = (e.seat, e.project.id, e.key);
        let check = |rt: &BoardRuntime| {
            let l = rt.board.ledger();
            let f = l.refusal(seat, None).unwrap().unwrap();
            assert_eq!(f.coverage, RefusalCoverage::Held(HeldWhy::BackupStopped));
            assert_eq!(f.to_member_id, Some(b.id));
            assert!(f.told);
            assert!(l.switch_of(seat).unwrap().is_none());
            let chief = l.chief(project).unwrap().unwrap();
            let notes = l.unread_for_member(chief.id).unwrap();
            assert_eq!(notes.len(), 1);
            assert!(notes[0].body.contains("@seat cannot continue now"));
            assert!(!notes[0].body.contains("quota reached") && !notes[0].body.contains("backup stopped"));
            let person = l.unread_for_person(project).unwrap();
            assert_eq!(person.len(), 1, "Person diagnostic note must be deduplicated across late proof: {person:?}");
            assert!(
                person[0].body.contains("quota reached") && person[0].body.contains("> limit"),
                "{}",
                person[0].body
            );
            if delayed {
                assert!(person[0].body.contains("did not confirm its stop"), "{}", person[0].body);
            } else {
                assert!(person[0].body.contains("backup stopped"), "{}", person[0].body);
            }
        };
        check(&e.rt);
        assert_eq!(queued(&e), before);
        assert!(e.launches().is_empty());
        assert_eq!(e.member().model, None);
        assert!(rest_of(&e.rt, &b).is_none());
        assert!(rest_of(&e.rt, &e.member()).is_none());
        drop(e);
        let (rt, _) = file_runtime(tmp.path());
        rt.set_paused(project, false);
        rt.switch_when_at_rest(seat);
        check(&rt);
        assert!(!rt.fresh_for_seat(key));
    }

    #[tokio::test]
    async fn qm_exchange_backup_stopped_observed() {
        lost_reserve(false);
    }

    #[tokio::test]
    async fn qm_exchange_backup_stopped_after_block_injected() {
        lost_reserve(true);
    }

    #[tokio::test]
    async fn qm_exchange_replaced_backup_observed() {
        let e = Ends::new(MemberRole::Lead);
        let b = reserve(&e);
        let l = e.rt.board.ledger();
        let pane = e.pane(e.key);
        during_stop(&e, &pane, || {
            l.member_leave(b.id, NOW).unwrap();
            member_on(&e.rt, &e.project, "other", MemberRole::Lead, "stand", Some("new"), Some(e.seat));
        });
        e.passes();
        let f = l.refusal(e.seat, None).unwrap().unwrap();
        assert_eq!(f.coverage, RefusalCoverage::Held(HeldWhy::BackupLeft));
        assert_eq!(f.to_member_id, Some(b.id));
        assert!(f.told);
        assert!(l.switch_of(e.seat).unwrap().is_none());
        assert_eq!(e.member().model, None);
        assert_eq!(l.backup_of(e.seat).unwrap().unwrap().model.as_deref(), Some("new"));
        assert!(e.launches().is_empty());
        let chief = l.chief(e.project.id).unwrap().unwrap();
        assert_eq!(l.unread_for_member(chief.id).unwrap().len(), 1);
        assert_eq!(l.unread_for_person(e.project.id).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn qm_exchange_model_reasons_observed() {
        use cf_ledger::BackupHold::{Model, Other};
        for (reason, hold) in [
            ("model unavailable or moved", Model),
            ("its model is unavailable or has been moved", Model),
            ("its model is unavailable or has been moved!", Other),
        ] {
            let e = Ends::new(MemberRole::Lead);
            let b = reserve(&e);
            let l = e.rt.board.ledger();
            let pane = e.pane(e.key);
            during_stop(&e, &pane, || l.member_cooldown_set(b.id, NOW + 99_999, reason).unwrap());
            let why = HeldWhy::BackupHeld(hold);
            assert_eq!(e.rt.board.refusal_reserve(&e.member()).unwrap(), Err(why));
            let f = l.refusal(e.seat, None).unwrap().unwrap();
            assert_eq!(f.coverage, RefusalCoverage::Held(why));
            assert_eq!(f.to_member_id, Some(b.id));
            assert!(f.told);
            assert_eq!(rest_of(&e.rt, &b).unwrap().1, reason);
            let chief = l.chief(e.project.id).unwrap().unwrap();
            let notes = l.unread_for_member(chief.id).unwrap();
            assert_eq!(notes.len(), 1);
            assert!(notes[0].body.contains("@seat cannot continue now"));
            assert!(!notes[0].body.contains("model unavailable") && !notes[0].body.contains(reason));
            assert!(e.launches().is_empty());
            assert!(l.switch_of(e.seat).unwrap().is_none());
            let person = l.unread_for_person(e.project.id).unwrap();
            assert_eq!(person.len(), 1);
            assert!(person[0].body.contains(if hold == Model { "model unavailable" } else { "on hold" }));
            assert!(!person[0].body.contains(reason));
        }
    }

    #[tokio::test]
    async fn qm_exchange_clear_after_proof_injected() {
        let e = Ends::new(MemberRole::Lead);
        let b = reserve(&e);
        let l = e.rt.board.ledger();
        l.member_change(e.seat, "stand", Some("old"), None, None, &[]).unwrap();
        let pane = e.pane(e.key);
        teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        fail(&e, &pane);
        pane.assert_ended();
        assert!(e.rt.end_leftovers(&pane.handle));
        e.rt.set_paused(e.project.id, true);
        e.call(BoardCall::MemberChange {
            name: "seat".into(),
            new_name: None,
            harness: "stand".into(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
        })
        .unwrap();
        assert!(l.switch_of(e.seat).unwrap().is_none());
        assert!(l.refusal(e.seat, None).unwrap().is_none());
        assert!(e.slot(e.key, |s| s.exchange.is_none()));
        manual(&e, true).unwrap();
        assert_eq!(e.member().model, b.model);
        assert!(e.launches().is_empty());
    }

    #[tokio::test]
    async fn qm_exchange_superseded_keeps_new_actor_observed() {
        let e = Ends::new(MemberRole::Lead);
        let b = reserve(&e);
        let pane = e.pane(e.key);
        let l = e.rt.board.ledger();
        let successor = e.rt.exchange_request(&b, None);
        let chief = l.chief(e.project.id).unwrap().unwrap();
        during_stop(&e, &pane, || {
            l.switch_set(e.seat, &successor).unwrap();
            e.slot(e.key, |s| s.swap_by = Some(Party::Member(chief.id)));
        });
        assert!(e.slot(e.key, |s| s.exchange.is_none()));
        assert_eq!(l.switch_of(e.seat).unwrap(), Some(successor));
        assert_eq!(e.slot(e.key, |s| s.swap_by), Some(Party::Member(chief.id)));
        assert_eq!(e.member().model, None);
        assert!(e.launches().is_empty());
    }

    /// N1: a blocked automatic exchange whose original stop is proven later, while paused or
    /// before a pass, then a change of just the effort or the arguments, which clears the
    /// request and keeps the fact. That incident is retired as not committed, its target kept,
    /// with no further notice; old unread messages wake and swap nothing, and a fresh message
    /// starts the seat once, as any standing seat's does.
    #[tokio::test]
    async fn qm_exchange_effort_or_args_clear_after_proof_injected() {
        for (paused, effort) in [(true, true), (false, true), (true, false), (false, false)] {
            let case = format!("paused {paused}, effort {effort}");
            let e = Ends::new(MemberRole::Lead);
            let b = reserve(&e);
            let l = e.rt.board.ledger();
            l.member_change(e.seat, "stand", Some("old"), None, None, &[]).unwrap();
            let pane = e.pane(e.key);
            let old = vec![e.queue(e.key, "old one"), e.queue(e.key, "old two")];
            teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
            fail(&e, &pane);
            pane.assert_ended();
            let blocked = l.refusal(e.seat, None).unwrap().unwrap();
            assert_eq!(blocked.coverage, RefusalCoverage::Blocked);
            let chief = l.chief(e.project.id).unwrap().unwrap();
            let notes =
                || (l.unread_for_person(e.project.id).unwrap().len(), l.unread_for_member(chief.id).unwrap().len());
            let told = notes();
            assert!(e.rt.end_leftovers(&pane.handle));
            assert!(l.latest_stop(e.seat, None).unwrap().unwrap().proven_at_ms.is_some());
            if paused {
                e.rt.set_paused(e.project.id, true);
            }
            e.call(BoardCall::MemberChange {
                name: "seat".into(),
                new_name: None,
                harness: "stand".into(),
                model: Some("old".into()),
                effort: effort.then(|| "high".into()),
                read: None,
                args: if effort { Vec::new() } else { vec!["--fast".into()] },
            })
            .unwrap();
            assert_eq!(e.member().model.as_deref(), Some("old"), "{case}");
            assert!(l.switch_of(e.seat).unwrap().is_none(), "{case}");
            let f = l.refusal(e.seat, None).unwrap().unwrap();
            assert_eq!(f.coverage, RefusalCoverage::Held(HeldWhy::MoveNotCommitted), "{case}");
            assert_eq!((f.to_member_id, f.told, &f.heading), (Some(b.id), blocked.told, &blocked.heading), "{case}");
            assert!(e.slot(e.key, |s| s.exchange.is_none()), "{case}");
            assert_eq!(e.slot(e.key, |s| s.refused_through), l.newest_unread(e.seat).unwrap(), "{case}");
            assert_eq!(notes(), told, "{case}");
            e.rt.set_paused(e.project.id, false);
            e.passes();
            assert!(e.launches().is_empty(), "{case}");
            assert_eq!(e.member().model.as_deref(), Some("old"), "{case}");
            assert_eq!(l.member(b.id).unwrap().unwrap(), b, "{case}");
            assert_eq!(queued(&e), old, "{case}");
            assert_eq!(notes(), told, "{case}");
            let fresh = e.queue(e.key, "fresh");
            e.passes();
            assert_eq!(e.launches().len(), 1, "{case}");
            e.started(e.key).assert_runs();
            assert_eq!(queued(&e), [old.as_slice(), &[fresh]].concat(), "{case}");
            assert_eq!(e.member().model.as_deref(), Some("old"), "{case}");
        }
    }

    fn backup(e: &Ends) -> Member {
        member_on(&e.rt, &e.project, "reserve", MemberRole::Worker, "stand", None, Some(e.seat))
    }

    fn fail(e: &Ends, pane: &ControlledPane) {
        let seq = e.live(pane.key, |live| {
            live.telling.status(1, Some(ProgramState::Error));
            live.error_seq
        });
        e.rt.error_stood(pane.key, &pane.id, seq, None, (Some(quota_at(NOW, Some(NOW + 1_000))), None));
    }

    #[tokio::test]
    async fn named_continuation_observed() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let prev = ledger.task_add(e.project.id, "before", "prior", 1).unwrap();
        ledger.task_set_route(task, None).unwrap();
        ledger.task_set_continue_from(task, Some(prev.id)).unwrap();
        let pane = e.pane(e.key);
        fail(&e, &pane);
        let moved = ledger.task(task).unwrap().unwrap();
        assert_eq!(moved.assignee, Some(b.id));
        pane.assert_ended();
        assert_eq!(moved.continue_from_task_id, Some(prev.id));
        let fact = ledger.task_refusal(task).unwrap().unwrap();
        assert_eq!(fact.coverage, RefusalCoverage::Moved(Party::Board));
        assert_eq!(fact.provider_reset_ms, Some(NOW + 1_000));
        assert_eq!(fact.at_ms, NOW);
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        assert!(ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
        assert_eq!(ledger.unread_for_member(e.owner).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn held_without_backup_observed() {
        let clock = Arc::new(ManualClock::at(NOW));
        let e = Ends::by_clock(MemberRole::Worker, clock.clone());
        let pane = e.pane(e.key);
        let task = e.key.task.unwrap();
        let ledger = e.rt.board.ledger();
        e.queue(e.key, "keep this unread");
        fail(&e, &pane);
        assert!(ledger.task_held(task).unwrap());
        pane.assert_ended();
        assert_eq!(ledger.task_refusal(task).unwrap().unwrap().coverage, RefusalCoverage::Held(HeldWhy::NoBackup));
        assert!(ledger.task(task).unwrap().unwrap().told);
        clock.advance(2 * HOUR_MS);
        e.passes();
        assert!(ledger.task(task).unwrap().unwrap().told);
        assert!(e.launches().is_empty());
        assert_eq!(ledger.unread_for_member(e.owner).unwrap().len(), 1);
        assert_eq!(ledger.unread_for_member(e.seat).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn t1506_blind_provider_refusal_with_resume_backup_holds_without_moving() {
        for mid_stop in [false, true] {
            let mut e = Ends::new(MemberRole::Worker);
            let ledger = e.rt.board.ledger();
            let initial = e.key.task.unwrap();
            e.rt.board.task_cancel(&Caller::Person, &e.project, initial, None).unwrap();
            // Clear any messages from the cancelled initial setup task before testing.
            let owner_caller = Caller::Member(ledger.member(e.owner).unwrap().unwrap());
            let blind =
                e.rt.board
                    .task_new_given_with_options(
                        &owner_caller,
                        &e.project,
                        "Blind audit",
                        "Review module independently.",
                        "seat",
                        None,
                        cf_engine::TaskNewOptions { blind: true, ..Default::default() },
                    )
                    .unwrap();
            assert_eq!(blind.assignee, Some(e.seat));
            assert_eq!(blind.blind, Some(true));
            e.key = PaneKey { member: e.seat, task: Some(blind.id) };

            let b = backup(&e);
            if !mid_stop {
                // Preconfigure backup with a conversation/resume argument (`Stand` recognizes `"pick-up"`).
                ledger.member_change(b.id, "stand", None, None, None, &["pick-up".to_owned()]).unwrap();
            }
            let owner_unread_before = ledger.unread_for_member(e.owner).unwrap().len();
            let pane = e.pane(e.key);
            if mid_stop {
                // Backup gains a resume flag mid-stop before `move_refused_task_with_said` commits.
                during_stop(&e, &pane, || {
                    ledger.member_change(b.id, "stand", None, None, None, &["pick-up".to_owned()]).unwrap();
                });
            } else {
                fail(&e, &pane);
                pane.assert_ended();
            }

            let after = ledger.task(blind.id).unwrap().unwrap();
            assert_eq!(after.assignee, Some(e.seat), "mid_stop={mid_stop}: assignee must stay on primary");
            assert!(after.told, "mid_stop={mid_stop}: coordinator must be notified once");
            assert!(ledger.task_held(blind.id).unwrap(), "mid_stop={mid_stop}: task must be held");
            let fact = ledger.task_refusal(blind.id).unwrap().unwrap();
            assert_eq!(
                fact.coverage,
                RefusalCoverage::Held(HeldWhy::BackupHeld(cf_ledger::BackupHold::Other)),
                "mid_stop={mid_stop}: refusal must be Held, never Moved"
            );
            assert!(
                ledger.pending_handoff_get(blind.id).unwrap().is_none(),
                "mid_stop={mid_stop}: no pending handoff stage may remain"
            );
            assert!(
                ledger.latest_stop(e.seat, Some(blind.id)).unwrap().unwrap().proven_at_ms.is_some(),
                "mid_stop={mid_stop}: primary stop must be proven"
            );
            assert_eq!(
                ledger.unread_for_member(e.owner).unwrap().len(),
                owner_unread_before + 1,
                "mid_stop={mid_stop}: coordinator must receive exactly one refusal notice"
            );
            assert!(
                ledger.unread_for_member(b.id).unwrap().is_empty(),
                "mid_stop={mid_stop}: backup must receive ZERO messages"
            );
            assert!(ledger.open_task_of(b.id).unwrap().is_none(), "mid_stop={mid_stop}: backup must hold no open task");
            assert!(e.launches().is_empty(), "mid_stop={mid_stop}: backup must never be launched");
        }
    }

    /// `ARCH-03` (T-987): the board gave up on a worker's terminal, which runs no more, and its
    /// automatic move ends what the member's earlier terminals left: one of them, unnamed, is not
    /// confirmed gone. The move is held and its owner told once. While that end is not confirmed,
    /// nothing moves or starts the task: not a pass, the rearm and Start of the person's (which
    /// tries that end again), a fresh message, nor the board's move asked again. Once it is seen
    /// gone, the next Start starts the task's terminal once, its worker's still. Injected: the
    /// given-up slot, and the unnamed leftover in the board's record of the member's programs.
    /// Observed: the calls, the passes and the one real launch.
    #[tokio::test]
    async fn a_move_whose_leftovers_are_not_confirmed_gone_starts_nothing_until_they_are_injected() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let (task, ledger) = (e.key.task.unwrap(), e.rt.board.ledger());
        e.queue(e.key, "work");
        let told = || ledger.unread_for_member(e.owner).unwrap().len();
        let before = told();
        e.rt.programs().unknown.push((e.seat, "unnamed".to_owned()));
        e.slot(e.key, |slot| {
            (slot.failed_starts, slot.moving) = (START_TRIES, true);
            slot.start_error = Some("harness exited during startup 3 times in a row".to_owned());
        });
        assert_eq!(e.rt.moved_to_backup(e.key, &Cause::TerminalFailure { why: "gave up" }), FailoverOutcome::Blocked);
        assert_eq!(told(), before + 1);
        e.passes();
        for again in 0..2 {
            let why = e.start().unwrap();
            assert!(why.as_deref().is_some_and(|why| why.contains("task awaits recovery")), "{again}: {why:?}");
            e.queue(e.key, "more");
            e.passes();
            assert_eq!(
                e.rt.moved_to_backup(e.key, &Cause::TerminalFailure { why: "gave up" }),
                FailoverOutcome::NotEligible,
                "{again}"
            );
            assert!(e.launches().is_empty(), "{again}");
            assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat), "{again}");
            assert!(ledger.open_task_of(b.id).unwrap().is_none(), "{again}");
        }
        assert_eq!(told(), before + 1, "told once");
        // Seen gone, as the end of a program the board can name is.
        e.rt.forget_program("unnamed");
        assert_eq!(e.start().unwrap(), None);
        assert_eq!(e.launches().len(), 1);
        e.started(e.key).assert_runs();
        e.passes();
        assert_eq!(e.launches().len(), 1);
        assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat));
        assert_eq!(told(), before + 1);
    }

    #[tokio::test]
    async fn credit_on_critical_done_moves_once_and_backup_refusal_stays_observed() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let ledger = e.rt.board.ledger();
        ledger.member_set_tier(e.seat, Tier::Critical).unwrap();
        ledger.member_cooldown_set(b.id, NOW + 100_000, "quota reached").unwrap();
        let key = e.key;
        let task = key.task.unwrap();
        ledger
            .task_set_route(
                task,
                Some(cf_ledger::Route { role: MemberRole::Worker, tier: Some(Tier::Critical), asked: None }),
            )
            .unwrap();
        let pane = e.pane(key);
        let sibling = e.pane(e.task());
        e.live(key, |live| {
            live.telling.status(1, Some(ProgramState::Working));
        });
        let end = e.rt.record_report(key, &pane.id, Some((ProgramState::Done, None))).unwrap();
        let credit = cf_harness::record::Refusal {
            refused: cf_harness::record::Refused::Credits,
            said: "private".into(),
            at_ms: Some(NOW - 1),
            resets_at_ms: None,
        };
        e.rt.turn_ended_as_known(end, Some(credit), None, None);
        pane.assert_ended();
        sibling.assert_runs();
        let moved = ledger.task_refusal(task).unwrap().unwrap();
        assert_eq!(moved.kind, cf_ledger::RefusalKind::Credit);
        assert_eq!(moved.heading, "account out of credit");
        assert_eq!(moved.provider_reset_ms, None);
        assert_eq!(moved.coverage, RefusalCoverage::Moved(Party::Board));
        assert_eq!(moved.to_member_id, Some(b.id));
        assert_eq!(ledger.unread_for_member(e.owner).unwrap().len(), 1);
        assert!(ledger.unread_for_member(b.id).unwrap()[0].body.starts_with("Moved to you from @seat"));
        let other = e.pane(PaneKey { member: b.id, task: Some(task) });
        fail(&e, &other);
        other.assert_ended();
        sibling.assert_runs();
        e.rt.error_stood(key, &pane.id, 0, None, (Some(quota_at(NOW, None)), None));
        assert_eq!(ledger.refusal(e.seat, Some(task)).unwrap(), Some(moved));
        assert_eq!(ledger.task_refusal(task).unwrap().unwrap().coverage, RefusalCoverage::Held(HeldWhy::AlreadyMoved));
        assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(b.id));
        assert_eq!(ledger.unread_for_member(e.owner).unwrap().len(), 2);
    }

    #[tokio::test]
    async fn backup_eligibility_and_safe_note_observed() {
        use cf_ledger::BackupHold;
        for (why, reason, words) in [
            (HeldWhy::BackupHeld(BackupHold::Model), "model unavailable or moved", "model"),
            (HeldWhy::BackupHeld(BackupHold::Errors), REPEATED_ERRORS, "errors"),
            (HeldWhy::BackupHeld(BackupHold::Other), "sensitive details", "unrecognised"),
            (HeldWhy::BackupBusy(0), "", "busy"),
            (HeldWhy::BackupStopped, "", "stopped"),
            (HeldWhy::BackupLeft, "", "left"),
        ] {
            let e = Ends::new(MemberRole::Worker);
            let b = backup(&e);
            let ledger = e.rt.board.ledger();
            let why = match why {
                HeldWhy::BackupBusy(_) => HeldWhy::BackupBusy(routed_task_on(&e.rt, &e.project, &b).task.unwrap()),
                HeldWhy::BackupStopped => {
                    ledger.member_set_stopped(b.id, true).unwrap();
                    why
                }
                HeldWhy::BackupLeft => {
                    ledger.member_leave(b.id, NOW).unwrap();
                    why
                }
                _ => {
                    ledger.member_cooldown_set(b.id, NOW + 10, reason).unwrap();
                    why
                }
            };
            let pane = e.pane(e.key);
            fail(&e, &pane);
            pane.assert_ended();
            assert_eq!(ledger.refusal(e.seat, e.key.task).unwrap().unwrap().coverage, RefusalCoverage::Held(why));
            let notes = ledger.unread_for_member(e.owner).unwrap();
            assert_eq!(notes.len(), 1);
            let owner_expected = match why {
                HeldWhy::BackupHeld(_) => "its backup cannot take it now",
                _ => words,
            };
            assert!(
                notes[0].body.contains(owner_expected) && !notes[0].body.contains("sensitive details"),
                "{}",
                notes[0].body
            );
            if matches!(why, HeldWhy::BackupHeld(_)) {
                assert!(!notes[0].body.contains("model") && !notes[0].body.contains("errors"), "{}", notes[0].body);
            }
            let person = ledger.unread_for_person(e.project.id).unwrap();
            assert_eq!(person.len(), 1);
            assert!(
                person[0].body.contains(words) && !person[0].body.contains("sensitive details"),
                "{}",
                person[0].body
            );
            if !reason.is_empty() {
                assert_eq!(ledger.member_cooldown_active(b.id, NOW).unwrap().unwrap().reason, reason);
            }
        }
    }

    #[tokio::test]
    async fn stale_paused_or_stopped_does_nothing() {
        for paused in [true, false] {
            let e = Ends::new(MemberRole::Worker);
            backup(&e);
            let pane = e.pane(e.key);
            let ledger = e.rt.board.ledger();
            e.rt.error_stood(e.key, &pane.id, 99, None, (Some(quota_at(NOW, None)), None));
            if paused {
                e.rt.set_paused(e.project.id, true);
            } else {
                ledger.member_set_stopped(e.seat, true).unwrap();
            }
            fail(&e, &pane);
            pane.assert_runs();
            assert_eq!(ledger.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms, None);
            assert!(ledger.member_refusals(e.seat).unwrap().is_empty());
            assert!(ledger.latest_stop(e.seat, e.key.task).unwrap().is_none());
            assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
            assert!(rest_of(&e.rt, &e.member()).is_none());
        }
    }

    fn during_stop(e: &Ends, pane: &ControlledPane, inspect: impl FnOnce()) {
        let (ready, waiting) = std::sync::mpsc::channel();
        let (release, resume) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || teardown::with_delayed_result(ready, resume, || fail(e, pane)));
            waiting.recv_timeout(teardown::PATIENCE).unwrap();
            assert!(e.rt.turn.try_lock().is_ok());
            let ledger = e.rt.board.ledger();
            assert!(ledger.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_some());
            assert!(ledger.stop_unproven(e.seat, e.key.task).unwrap());
            assert!(e.rt.start_blocked(e.key).is_some());
            assert!(e.slot(e.key, |s| s.live.is_none() && s.link_stop_since.is_none() && !s.link_start_owed));
            inspect();
            release.send(()).unwrap();
        });
        pane.assert_ended();
    }

    #[tokio::test]
    async fn hold_visible_during_stop_cancel_retains_original_protection_observed() {
        let e = Ends::new(MemberRole::Worker);
        let pane = e.pane(e.key);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        during_stop(&e, &pane, || {
            assert!(ledger.task_held(task).unwrap());
            assert_eq!(ledger.unread_for_member(e.owner).unwrap().len(), 1);
            e.rt.board.task_cancel(&Caller::Person, &e.project, task, None).unwrap();
            e.rt.forget_slot(e.key);
            assert!(ledger.task_refusal(task).unwrap().is_none());
            assert!(e.rt.start_blocked(e.key).is_some());
            let other = e.task();
            assert!(e.rt.start_blocked(other).is_none());
        });
        assert!(e.rt.start_blocked(e.key).is_none());
        assert!(ledger.latest_stop(e.seat, e.key.task).unwrap().unwrap().proven_at_ms.is_some());
    }

    #[tokio::test]
    async fn interrupted_proven_move_waits_for_explicit_recovery_observed() {
        for interruption in ["pause", "pause and resume", "stop", "close"] {
            let e = Ends::new(MemberRole::Worker);
            backup(&e);
            let pane = e.pane(e.key);
            let ledger = e.rt.board.ledger();
            let task = e.key.task.unwrap();
            e.queue(e.key, "pending");
            during_stop(&e, &pane, || {
                assert_eq!(ledger.task_refusal(task).unwrap().unwrap().coverage, RefusalCoverage::Moving);
                assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
                match interruption {
                    "pause" => e.rt.set_paused(e.project.id, true),
                    "pause and resume" => {
                        e.rt.set_paused(e.project.id, true);
                        e.rt.set_paused(e.project.id, false);
                    }
                    "stop" => assert!(!e.stop()),
                    _ => e.rt.closing(),
                }
            });
            assert!(ledger.pending_handoff_get(task).unwrap().is_none());
            assert_eq!(
                ledger.task_refusal(task).unwrap().unwrap().coverage,
                RefusalCoverage::Held(HeldWhy::MoveNotCommitted)
            );
            assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat));
            if interruption == "pause" {
                e.call(BoardCall::ProjectResume).unwrap();
            }
            e.passes();
            assert!(e.launches().is_empty());
            assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn unconfirmed_move_keeps_stage_until_explicit_recovery_injected() {
        for pause in [false, true] {
            let e = Ends::new(MemberRole::Worker);
            backup(&e);
            let pane = e.pane(e.key);
            let ledger = e.rt.board.ledger();
            let task = e.key.task.unwrap();
            e.queue(e.key, "pending");
            teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
            during_stop(&e, &pane, || e.rt.set_paused(e.project.id, pause));
            let stage = ledger.pending_handoff_get(task).unwrap().unwrap();
            assert!(stage.blocked);
            assert_eq!(ledger.task_refusal(task).unwrap().unwrap().coverage, RefusalCoverage::Blocked);
            assert_eq!(ledger.unread_for_member(e.owner).unwrap().len(), usize::from(!pause));
            e.rt.set_paused(e.project.id, false);
            e.rt.seen_ended(&pane.id);
            assert!(e.rt.start_blocked(e.key).is_some());
            assert!(e.start().is_err());
            assert!(e.rt.end_leftovers(&pane.handle));
            assert!(e.rt.start_blocked(e.key).is_none());
            assert!(ledger.latest_stop(e.seat, e.key.task).unwrap().unwrap().proven_at_ms.is_some());
            e.passes();
            assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), stage);
            assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat));
            assert!(e.launches().is_empty());
        }
    }

    #[tokio::test]
    async fn same_target_replacement_keeps_its_stage_observed() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let pane = e.pane(e.key);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let mut replacement = 0;
        during_stop(&e, &pane, || {
            let stop = ledger.latest_stop(e.seat, e.key.task).unwrap().unwrap();
            replacement = ledger
                .pending_handoff_stage(
                    cf_ledger::HandoffRequest {
                        task_id: task,
                        from_member: e.seat,
                        to_member: b.id,
                        why: "replacement",
                        asked_by: Party::Person,
                        run: cf_ledger::HandoffRun::Join(&stop.run),
                        reservation: None,
                    },
                    stop.stage_id,
                    None,
                    NOW,
                )
                .unwrap();
        });
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap().stage_id, replacement);
        assert_eq!(ledger.task_refusal(task).unwrap().unwrap().stage_id, Some(replacement));
        assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat));
        assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_named_move_of_a_task_the_person_gave_has_history_and_no_person_notice_observed() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        ledger.task_set_given_by(task, None).unwrap();
        ledger.task_set_route(task, None).unwrap();
        ledger.task_set_result(task, "prior progress", NOW).unwrap();
        let pane = e.pane(e.key);
        e.live(e.key, |live| live.link = None);
        fail(&e, &pane);
        pane.assert_ended();
        assert!(ledger.messages_for_person(e.project.id).unwrap().is_empty());
        assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
        let chief = ledger.chief(e.project.id).unwrap().unwrap();
        let told = ledger.unread_for_member(chief.id).unwrap();
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!((told[0].from, told[0].task_id), (Party::Board, Some(task)));
        assert!(told[0].body.contains(&format!("is moved to @{}", b.name)), "{}", told[0].body);
        let record = ledger.task(task).unwrap().unwrap();
        assert_eq!((record.first_given_to, record.assignee, record.given_by), (Some(e.seat), Some(b.id), None));
        assert_eq!(record.result.as_deref(), Some("prior progress"));
        assert_eq!(ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap().run.run_gen, pane.run_gen);
    }

    #[tokio::test]
    async fn rate_is_one_note_and_exit_is_not_a_second_failure_observed() {
        let e = Ends::new(MemberRole::Worker);
        backup(&e);
        let pane = e.pane(e.key);
        let ledger = e.rt.board.ledger();
        e.slot(e.key, |slot| slot.failed_starts = START_TRIES - 1);
        let seq = e.live(e.key, |live| {
            live.telling.status(1, Some(ProgramState::Error));
            live.error_seq
        });
        let rate = refusal(cf_harness::record::Refused::Rate);
        e.rt.error_stood(e.key, &pane.id, seq, None, (Some(rate), None));
        assert!(e.slot(e.key, |slot| slot.rate_limited));
        e.rt.error_stood(e.key, &pane.id, seq, None, (None, None));
        pane.assert_runs();
        assert!(e.rt.end_leftovers(&pane.handle));
        pane.assert_ended();
        e.rt.pane_ended(e.key, &pane.id);
        assert!(ledger.member_refusals(e.seat).unwrap().is_empty());
        assert_eq!(ledger.task(e.key.task.unwrap()).unwrap().unwrap().assignee, Some(e.seat));
        assert_eq!(ledger.unread_for_member(e.owner).unwrap().len(), 1);
        assert!(rest_of(&e.rt, &e.member()).is_none());
        assert_eq!(e.rt.error_streaks.count(e.seat), 0);
    }

    #[tokio::test]
    async fn missing_handle_is_neither_proof_nor_a_generic_move_observed() {
        let e = Ends::new(MemberRole::Worker);
        backup(&e);
        let pane = e.pane(e.key);
        let ledger = e.rt.board.ledger();
        e.slot(e.key, |slot| slot.failed_starts = START_TRIES - 1);
        assert_eq!(e.rt.panes.kill_and_wait(&pane.id), Some(true));
        pane.assert_ended();
        fail(&e, &pane);
        e.rt.pane_ended(e.key, &pane.id);
        assert!(ledger.latest_stop(e.seat, e.key.task).unwrap().is_none());
        assert!(ledger.member_refusals(e.seat).unwrap().is_empty());
        assert_eq!(ledger.task(e.key.task.unwrap()).unwrap().unwrap().assignee, Some(e.seat));
        assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
        assert!(rest_of(&e.rt, &e.member()).is_none());
    }

    #[tokio::test]
    async fn reopened_unproven_key_blocks_even_when_retired_but_not_a_fresh_key() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, _) = file_runtime(tmp.path());
        let p = project_with_chief(&rt, tmp.path(), "p");
        let member = member_on(&rt, &p, "seat", MemberRole::Worker, "mock", None, None);
        let key = routed_task_on(&rt, &p, &member);
        let ledger = rt.board.ledger();
        let run = cf_ledger::StopRun {
            member_id: member.id,
            task_id: key.task,
            pane_id: "fixture".into(),
            run_gen: 1,
            host_open: ledger.host_open(),
        };
        ledger.protect_stop(&run).unwrap();
        let task = key.task.unwrap();
        ledger
            .refusal_record(&cf_ledger::Refusal {
                member_id: member.id,
                task_id: key.task,
                kind: cf_ledger::RefusalKind::Usage,
                heading: "quota reached".into(),
                at_ms: NOW,
                provider_reset_ms: None,
                coverage: RefusalCoverage::Held(HeldWhy::NoBackup),
                to_member_id: None,
                told: false,
                stage_id: None,
            })
            .unwrap();
        rt.board.say_about(&Caller::Person, &p, "seat", "unread", key.task).unwrap();
        drop(rt);
        let (rt, _) = file_runtime(tmp.path());
        rt.set_paused(p.id, false);
        assert!(rt.start_blocked(key).is_some());
        assert!(rt.member_start_blocked(&member).is_some());
        assert!(!rt.board.ledger().record_stop_proof(&run, NOW).unwrap());
        rt.deliver();
        assert!(rt.panes.list().is_empty());
        assert!(rt.next_unread(key).is_some());
        rt.board.task_cancel(&Caller::Person, &p, task, None).unwrap();
        assert!(rt.start_blocked(key).is_some());
        let other = routed_task_on(&rt, &p, &member);
        assert!(rt.start_blocked(other).is_none());
        assert!(!rt.task_awaits_recovery(other));
    }

    #[tokio::test]
    async fn protected_rollback_and_orderly_close_observed() {
        let e = Ends::new(MemberRole::Worker);
        let pane = e.pane(e.key);
        let ledger = e.rt.board.ledger();
        let gate = e.rt.input_owner.gate(&pane.id);
        let run = {
            let _held = gate.lock().unwrap();
            let _turn = e.rt.turn.lock().unwrap();
            let failed = e.rt.detach_protected(e.key, &pane.id, |run| {
                ledger.protect_stop(run)?;
                Err::<(), _>(refused("fixture rollback"))
            });
            assert!(failed.is_err());
            assert!(ledger.latest_stop(e.seat, e.key.task).unwrap().is_none());
            assert_eq!(ledger.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms, None);
            assert!(e.rt.start_blocked(e.key).is_none());
            pane.assert_runs();
            e.rt.detach_protected(e.key, &pane.id, |run| Ok(ledger.protect_stop(run)?)).unwrap().0
        };
        e.rt.closing();
        e.rt.closed();
        pane.assert_ended();
        assert!(ledger.stop_protection(&run).unwrap().unwrap().proven_at_ms.is_some());
        assert!(e.rt.start_blocked(e.key).is_none());
        assert!(e.launches().is_empty());
    }

    #[tokio::test]
    async fn qmfix_reviewed_eof_counts_unread_start_observed() {
        for done in [false, true] {
            let e = Ends::new(MemberRole::Worker);
            let key = e.key;
            let pane = e.pane(key);
            e.queue(key, "keep");
            e.slot(key, |slot| slot.failed_starts = START_TRIES - 1);
            let end = if done {
                e.live(key, |live| {
                    live.telling.status(1, Some(ProgramState::Working));
                });
                Some(e.rt.record_report(key, &pane.id, Some((ProgramState::Done, None))).unwrap())
            } else {
                e.live(key, |live| {
                    live.telling.status(1, Some(ProgramState::Error));
                    live.error_check = true;
                });
                None
            };
            assert_eq!(e.rt.panes.kill_and_wait(&pane.id), Some(true));
            pane.assert_ended();
            e.rt.pane_ended(key, &pane.id);
            e.passes();
            assert!(e.launches().is_empty(), "replayed during review (done={done})");
            if let Some(end) = end {
                e.rt.turn_ended_as_known(end, None, None, None);
            } else {
                e.rt.error_stood(key, &pane.id, 0, None, (None, None));
            }
            e.passes();
            assert_eq!(e.slot(key, |slot| slot.failed_starts), START_TRIES);
            assert!(e.launches().is_empty());
            assert_eq!(e.rt.board.ledger().unread_for_member(e.owner).unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn qmfix_reviewed_eof_after_read_tells_once_observed() {
        let e = Ends::new(MemberRole::Worker);
        let pane = e.pane(e.key);
        e.live(e.key, |live| {
            live.telling.status(1, Some(ProgramState::Error));
            live.has_read = true;
            live.error_check = true;
        });
        assert_eq!(e.rt.panes.kill_and_wait(&pane.id), Some(true));
        pane.assert_ended();
        e.rt.pane_ended(e.key, &pane.id);
        e.rt.error_stood(e.key, &pane.id, 0, None, (None, None));
        e.rt.pane_ended(e.key, &pane.id);
        let notes = e.rt.board.ledger().unread_for_member(e.owner).unwrap();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].body.contains("terminal ended"));
    }

    #[tokio::test]
    async fn qmfix_pending_error_preserves_failed_link_restart_observed() {
        let e = Ends::new(MemberRole::Worker);
        let key = e.key;
        e.queue(key, "keep");
        let (pane, at) = e.lost(key);
        assert!(e.recover(&pane, at));
        pane.assert_ended();
        e.passes();
        let again = e.started(key);
        let _link = e.connect(&again);
        e.live(key, |live| {
            live.telling.status(1, Some(ProgramState::Error));
            live.error_check = true;
        });
        again.handle.write_input(b"\x04").unwrap();
        e.until(|e| e.slot(key, |slot| slot.live.is_none())).await;
        again.assert_ended();
        assert_eq!(
            e.shown(key),
            Some((cf_proto::BoardLinkState::RestartFailed, cf_proto::BoardLinkAction::PersonInspect))
        );
        assert_eq!(e.slot(key, |s| s.link_incident.unwrap().restart_failed), Some(lifecycle::RESTART_ENDED_UNREAD));
    }

    #[tokio::test]
    async fn qmfix_verified_inbox_is_free_after_usage_observed() {
        let clock = Arc::new(ManualClock::at(NOW));
        let e = Ends::by_clock(MemberRole::Worker, clock.clone());
        let sibling = e.task();
        let one = e.pane(e.key);
        let two = e.pane(sibling);
        let (a, _first) = e.connect(&one);
        let (b, _second) = e.connect(&two);
        let ledger = e.rt.board.ledger();
        let first = e.queue(e.key, "first");
        e.rt.handle_member(&a, Some(&one.pass), None, None, Some("first"), BoardCall::Inbox).unwrap();
        e.rt.record_report(e.key, &one.id, Some((ProgramState::Working, None)));
        assert!(ledger.message(first).unwrap().unwrap().read_at_ms.is_some());
        let pending = e.queue(e.key, "unread");
        fail(&e, &one);
        one.assert_ended();
        clock.advance(2 * HOUR_MS);
        let other = e.queue(sibling, "other");
        e.rt.handle_member(&b, Some(&two.pass), None, None, Some("next"), BoardCall::Inbox).unwrap();
        assert_eq!(ledger.turn_under_way(e.seat).unwrap().unwrap().1, Some(other));
        assert!(ledger.message(other).unwrap().unwrap().read_at_ms.is_some());
        assert_eq!(ledger.message(pending).unwrap().unwrap().read_at_ms, None);
        two.assert_runs();
    }

    #[tokio::test]
    async fn qmfix_sibling_ordinary_move_is_independent_injected() {
        let e = Ends::new(MemberRole::Worker);
        let a = e.pane(e.key);
        let key = e.task();
        let b = e.pane(key);
        let ledger = e.rt.board.ledger();
        let read = e.queue(key, "sibling");
        ledger.turn_cut(e.seat, NOW, Some(read), text::CutBy::Host.code()).unwrap();
        teardown::inject_unconfirmed(&e.rt, &a.id, a.run_gen);
        fail(&e, &a);
        a.assert_ended();
        assert_eq!(ledger.turn_under_way(e.seat).unwrap().unwrap().1, Some(read));
        let spare = backup(&e);
        e.live(key, |live| {
            live.telling.status(1, Some(ProgramState::Error));
        });
        e.rt.error_stood(key, &b.id, 0, Some("ordinary".into()), (None, None));
        b.assert_ended();
        assert_eq!(ledger.task(key.task.unwrap()).unwrap().unwrap().assignee, Some(spare.id));
        assert!(ledger.pending_handoff_get(key.task.unwrap()).unwrap().is_none());
        assert!(ledger.stop_unproven(e.seat, e.key.task).unwrap());
        assert!(!e.stop());
    }

    /// An upgraded store's legacy stage, its terminal ended: no pass retries it; only the
    /// person's Start does, which clears it and starts the terminal once.
    #[tokio::test]
    async fn qmfix_legacy_stage_explicit_start_observed() {
        let e = Ends::new(MemberRole::Worker);
        let spare = backup(&e);
        let task = e.key.task.unwrap();
        let ledger = e.rt.board.ledger();
        e.queue(e.key, "pending");
        let pane = e.pane(e.key);
        assert!(e.rt.end_pane(e.key));
        pane.assert_ended();
        ledger.pending_handoff_seed_legacy(task, e.seat, spare.id, "ordinary failover", NOW).unwrap();
        e.passes();
        assert!(e.launches().is_empty());
        assert_eq!(e.start().unwrap(), None);
        assert_eq!(e.launches().len(), 1);
        e.started(e.key).assert_runs();
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
    }

    #[tokio::test]
    async fn qmfix_stopping_only_backup_holds_with_one_note_observed() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let pane = e.pane(e.key);
        let task = e.key.task.unwrap();
        let ledger = e.rt.board.ledger();
        e.queue(e.key, "pending");
        during_stop(&e, &pane, || {
            e.call(BoardCall::MemberStop { name: b.name.clone() }).unwrap();
        });
        e.passes();
        let held = ledger.task_refusal(task).unwrap().unwrap();
        assert_eq!(held.coverage, RefusalCoverage::Held(HeldWhy::BackupStopped));
        assert_eq!(held.member_id, e.seat);
        assert!(ledger.task(task).unwrap().unwrap().told);
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        assert!(e.launches().is_empty());
        let notes = ledger.unread_for_member(e.owner).unwrap();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].body.contains("backup is stopped"));
    }

    #[tokio::test]
    async fn qmfix_invalid_grant_cannot_become_ordinary_exit_observed() {
        for missing in [true, false] {
            let e = Ends::new(MemberRole::Worker);
            let pane = e.pane(e.key);
            backup(&e);
            let ledger = e.rt.board.ledger();
            if missing {
                e.live(e.key, |l| l.grant = "never issued".into());
            } else {
                ledger.run_grant_revoke_token(&pane.pass, NOW).unwrap();
            }
            e.slot(e.key, |s| s.failed_starts = START_TRIES - 1);
            fail(&e, &pane);
            pane.assert_runs();
            assert_eq!(e.rt.panes.kill_and_wait(&pane.id), Some(true));
            pane.assert_ended();
            e.rt.pane_ended(e.key, &pane.id);
            assert!(ledger.latest_stop(e.seat, e.key.task).unwrap().is_none());
            assert!(ledger.task_refusal(e.key.task.unwrap()).unwrap().is_none());
            assert_eq!(ledger.task(e.key.task.unwrap()).unwrap().unwrap().assignee, Some(e.seat));
            assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn qmfix_new_error_retires_pending_done_observed() {
        let e = Ends::new(MemberRole::Worker);
        let pane = e.pane(e.key);
        let rt = &e.rt;
        rt.record_report(e.key, &pane.id, Some((ProgramState::Working, None)));
        let old = rt.record_report(e.key, &pane.id, Some((ProgramState::Done, None))).unwrap();
        rt.record_report(e.key, &pane.id, Some((ProgramState::Error, None)));
        rt.turn_ended_as_known(old, Some(quota_at(NOW, None)), None, None);
        pane.assert_runs();
        assert!(e.live(e.key, |l| l.error_check && !l.refusal_check));
        let ledger = rt.board.ledger();
        assert!(ledger.task_refusal(e.key.task.unwrap()).unwrap().is_none());
        assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
        fail(&e, &pane);
        pane.assert_ended();
        assert_eq!(ledger.unread_for_member(e.owner).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn qmfix_explicit_operations_preserve_after_turn_stage_observed() {
        let e = Ends::new(MemberRole::Worker);
        let spare = backup(&e);
        let task = e.key.task.unwrap();
        let ledger = e.rt.board.ledger();
        let pane = e.pane(e.key);
        assert!(e.rt.end_pane(e.key));
        pane.assert_ended();
        let stage = ledger
            .pending_handoff_stage(
                cf_ledger::HandoffRequest {
                    task_id: task,
                    from_member: e.seat,
                    to_member: spare.id,
                    why: "later",
                    asked_by: Party::Person,
                    run: cf_ledger::HandoffRun::AfterTurn,
                    reservation: None,
                },
                None,
                None,
                NOW,
            )
            .unwrap();
        // The person's Start neither starts the terminal nor takes the request.
        assert!(e.start().unwrap().is_some());
        let waiting = ledger.pending_handoff_get(task).unwrap().unwrap();
        assert_eq!(waiting.stage_id, stage);
        assert!(e.launches().is_empty());
        // A request bound to no run can never be proven ended (QM-05): a new request "Now" does
        // not take its place, and nothing moves on the absence of its terminal. Nothing starts.
        let reply = e.rt.member_to_backup_call(&Caller::Person, &e.project, "seat", true, &mut None, &mut None);
        let blocked = cf_proto::MoveOutcome::Blocked;
        assert!(
            matches!(reply, Ok(BoardReply::MemberSwitched { moves, .. }) if moves.len() == 1 && moves[0].outcome == blocked)
        );
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), waiting);
        assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat));
        // A pass freezes it, blocked; nothing starts, and it moves no more on a pass than before.
        e.passes();
        let frozen = ledger.pending_handoff_get(task).unwrap().unwrap();
        assert!(frozen.blocked && !frozen.after_turn && frozen.stage_id == stage);
        assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat));
        assert!(e.launches().is_empty());
    }

    // Keep the deferred reader on this current-thread runtime until after
    // both EOF callbacks. Only the fixture child runs in the meantime.
    async fn reported_usage_at_exit(done: bool) {
        let mut e = Ends::new(MemberRole::Worker);
        let key = e.key;
        if done {
            Arc::get_mut(&mut e.rt).unwrap().harnesses.insert("pi", Arc::new(cf_harness::Pi));
        }
        let rt = &e.rt;
        let ledger = rt.board.ledger();
        let task = key.task.unwrap();
        let pane = e.pane(key);
        let unread = e.queue(key, "keep this unread");
        let unread_ids = || teardown::Snapshot::of(rt, key).unread;
        let before = unread_ids();
        assert_eq!(before, [unread]);
        let grant = ledger.run_grant_lookup(&pane.pass).unwrap().unwrap();
        assert_eq!(
            (grant.member_id, grant.task_id, grant.run_gen, grant.revoked_at_ms),
            (e.seat, key.task, pane.run_gen, None)
        );
        rt.reported(key, &pane.id, Some((ProgramState::Working, None)));
        let said = "429 Usage limit reached";
        if done {
            ledger.conversation_set(e.seat, key.task, "pi", "fixture", NOW).unwrap();
            rt.reported(key, &pane.id, Some((ProgramState::Done, None)));
        } else {
            rt.reported(key, &pane.id, Some((ProgramState::Error, Some(said.into()))));
        }
        assert!(e.live(key, |live| if done { live.refusal_check } else { live.error_check }));
        pane.handle.write_input(b"\x04").unwrap();
        pane.wait_reaped();
        rt.pane_ended(key, &pane.id);
        assert!(rt.end_leftovers(&pane.handle));
        pane.assert_ended();
        let revoked = ledger.run_grant_lookup(&pane.pass).unwrap().unwrap();
        assert!(revoked.revoked_at_ms.is_some());
        e.passes();
        assert_eq!(unread_ids(), before);
        assert!(e.launches().is_empty());
        assert!(ledger.task_refusal(task).unwrap().is_none());
        // Only the deferred reader can see this record. There was no
        // status text or transcript at report time or during cleanup.
        if done {
            let dir = Path::new(rt.cfg.env.os("HOME").unwrap()).join(".pi/agent/sessions/test");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("test_fixture.jsonl"),
                include_str!("../../../../cf-harness/tests/fixtures/records/quota/pi.jsonl"),
            )
            .unwrap();
        }
        e.until(|e| e.slot(key, |s| s.live.is_none() && s.stop_guard.is_none())).await;
        assert_eq!(unread_ids(), before);
        e.passes();
        assert_eq!(unread_ids(), before);
        assert_eq!(ledger.run_grant_lookup(&pane.pass).unwrap(), Some(revoked));
        let facts = ledger.member_refusals(e.seat).unwrap();
        let notes = ledger.unread_for_member(e.owner).unwrap();
        assert_eq!((facts.len(), notes.len(), e.launches().len()), (1, 1, 0));
        assert_eq!(facts[0].task_id, key.task);
        assert_eq!(facts[0].kind, cf_ledger::RefusalKind::Usage);
        assert_eq!(facts[0].coverage, RefusalCoverage::Held(HeldWhy::NoBackup));
        assert!(ledger.task(task).unwrap().unwrap().told);
        assert!(notes[0].body.contains("is on hold with @seat") && !notes[0].body.contains("quota reached"));
        let person = ledger.unread_for_person(e.project.id).unwrap();
        assert_eq!(person.len(), 1);
        assert!(person[0].body.contains("quota reached"));
        assert!(ledger.message(unread).unwrap().unwrap().read_at_ms.is_none());
        let proof = ledger.latest_stop(e.seat, key.task).unwrap().unwrap();
        assert_eq!((proof.run.pane_id, proof.run.run_gen), (pane.id, pane.run_gen));
        assert!(proof.proven_at_ms.is_some());
    }

    #[tokio::test]
    async fn eof_after_reported_error_holds_usage_observed() {
        reported_usage_at_exit(false).await;
    }

    #[tokio::test]
    async fn eof_after_reported_done_holds_pi_usage_observed() {
        reported_usage_at_exit(true).await;
    }

    fn credit_at_exit(e: &Ends) -> ControlledPane {
        let pane = e.pane(e.key);
        let rt = &e.rt;
        rt.reported(e.key, &pane.id, Some((ProgramState::Working, None)));
        rt.reported(e.key, &pane.id, Some((ProgramState::Error, Some("credit balance is too low".into()))));
        pane.handle.write_input(b"\x04").unwrap();
        pane.wait_reaped();
        rt.pane_ended(e.key, &pane.id);
        assert!(rt.end_leftovers(&pane.handle));
        pane.assert_ended();
        // Keep only the original pinned handle, even for the stop proof.
        assert!(rt.panes.kill(&pane.id));
        pane
    }

    #[tokio::test]
    async fn eof_credit_moves_after_original_tree_proof_observed() {
        let e = Ends::new(MemberRole::Worker);
        let spare = backup(&e);
        let pane = credit_at_exit(&e);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        e.until(|_| ledger.task(task).unwrap().unwrap().assignee == Some(spare.id)).await;
        let fact = ledger.task_refusal(task).unwrap().unwrap();
        assert_eq!(fact.kind, cf_ledger::RefusalKind::Credit);
        assert_eq!(fact.coverage, RefusalCoverage::Moved(Party::Board));
        let proof = ledger.latest_stop(e.seat, e.key.task).unwrap().unwrap();
        assert_eq!(proof.run.pane_id, pane.id);
        assert!(proof.proven_at_ms.is_some());
        assert_eq!(ledger.unread_for_member(e.owner).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn eof_credit_unconfirmed_remains_blocked_injected() {
        let e = Ends::new(MemberRole::Worker);
        backup(&e);
        let pane = credit_at_exit(&e);
        teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        e.until(|_| ledger.pending_handoff_get(task).unwrap().is_some_and(|h| h.blocked)).await;
        assert!(ledger.stop_unproven(e.seat, e.key.task).unwrap());
        assert_eq!(ledger.task_refusal(task).unwrap().unwrap().coverage, RefusalCoverage::Blocked);
        assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat));
        assert!(e.start().is_err());
        assert!(e.launches().is_empty());
    }

    #[tokio::test]
    async fn eof_cannot_authorize_dead_or_revoked_report_observed() {
        for already_dead in [false, true] {
            let e = Ends::new(MemberRole::Worker);
            let rt = &e.rt;
            let ledger = rt.board.ledger();
            let pane = e.pane(e.key);
            rt.reported(e.key, &pane.id, Some((ProgramState::Working, None)));
            let exit = || {
                pane.handle.write_input(b"\x04").unwrap();
                pane.wait_reaped();
            };
            if already_dead {
                exit();
            }
            rt.reported(e.key, &pane.id, Some((ProgramState::Error, Some("429 Usage limit reached".into()))));
            if !already_dead {
                ledger.run_grant_revoke_token(&pane.pass, NOW).unwrap();
                exit();
            }
            rt.pane_ended(e.key, &pane.id);
            assert!(rt.end_leftovers(&pane.handle));
            pane.assert_ended();
            e.until(|e| e.slot(e.key, |s| s.live.is_none())).await;
            assert!(ledger.latest_stop(e.seat, e.key.task).unwrap().is_none());
            assert!(ledger.member_refusals(e.seat).unwrap().is_empty());
            assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
        }
    }

    /// `QM-12`, rows `QM-A08`, `QM-A14` and `QM-A18`: a worker's task goes to its backup, by the
    /// board's move after a usage refusal or by the person's "Now", and the backup finishes it.
    /// Once it is accepted nothing of it stays on the worker: no fact, hold, limit or Try again.
    /// The slot's next fresh task tries the worker first and starts once, with no turn of the
    /// board's own before it. Refused again, that is a new incident: one move to the free backup,
    /// or, with the backup busy, a hold; each with one new note. Observed: the real stops of the
    /// worker's terminals, and the board's launches. Seeded: the backup's busy task.
    #[tokio::test]
    async fn qm12_a08_a14_a18_the_next_task_tries_the_worker_and_a_new_refusal_is_a_new_incident_observed() {
        for (by_refusal, backup_busy) in [(true, false), (true, true), (false, false)] {
            let case = format!("by refusal {by_refusal}, backup busy {backup_busy}");
            let e = Ends::new(MemberRole::Worker);
            let b = backup(&e);
            let ledger = e.rt.board.ledger();
            let task = e.key.task.unwrap();
            let pane = e.pane(e.key);
            if by_refusal {
                fail(&e, &pane);
            } else {
                let call = BoardCall::MemberToBackup { name: "seat".to_owned(), now: true };
                assert!(matches!(e.call(call).unwrap(), BoardReply::MemberSwitched { .. }), "{case}");
                assert_eq!(ledger.refusal(e.seat, Some(task)).unwrap().map(|f| f.kind), None, "{case}");
            }
            pane.assert_ended();
            assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(b.id), "{case}");
            e.passes();
            assert_eq!(e.launches().len(), 1, "{case}");
            e.started(PaneKey { member: b.id, task: Some(task) }).assert_runs();
            e.rt.board.task_finish(&Caller::Member(b.clone()), Some(task), "built").unwrap();
            e.call(BoardCall::TaskAccept { task_id: cf_proto::board::task_label(task), outcome: None }).unwrap();
            assert!(ledger.member_refusals(e.seat).unwrap().is_empty(), "{case}");
            assert!(ledger.member_refusals(b.id).unwrap().is_empty(), "{case}");
            for member in [e.seat, b.id] {
                assert!(ledger.member_cooldown_raw(member).unwrap().is_none(), "{case}");
            }
            assert_eq!(e.rt.board.member_limit(&e.member(), None, false).unwrap(), None, "{case}");
            assert_eq!(e.rt.board.next_try(&e.member()).unwrap(), cf_proto::board::NextTry::TriesFirst, "{case}");
            let next = e
                .rt
                .board
                .task_new_routed(&Caller::Person, &e.project, "Next", "Take this.", MemberRole::Worker, Tier::Standard)
                .unwrap();
            assert_eq!(next.assignee, Some(e.seat), "{case}");
            // Given by its owner, as the first was (`Ends::task`), so that a note is the owner's.
            ledger.task_set_given_by(next.id, Some(e.owner)).unwrap();
            e.passes();
            let launches = e.launches();
            assert_eq!(launches.len(), 2, "{case}");
            assert_eq!(launches[1].task, Some(next.id.to_string()), "{case}");
            let fresh = e.started(PaneKey { member: e.seat, task: Some(next.id) });
            fresh.assert_runs();
            assert!(fresh.run_gen > pane.run_gen, "{case}");
            let busy = backup_busy.then(|| routed_task_on(&e.rt, &e.project, &b).task.unwrap());
            let told = ledger.unread_for_member(e.owner).unwrap().len();
            fail(&e, &fresh);
            fresh.assert_ended();
            let fact = ledger.task_refusal(next.id).unwrap().unwrap();
            assert_eq!(ledger.member_refusals(e.seat).unwrap(), std::slice::from_ref(&fact), "{case}");
            assert_eq!(ledger.task_refusal(task).unwrap(), None, "{case}");
            assert_eq!(ledger.unread_for_member(e.owner).unwrap().len(), told + 1, "{case}");
            assert_eq!(ledger.unread_for_person(e.project.id).unwrap().len(), usize::from(backup_busy), "{case}");
            match busy {
                Some(busy) => {
                    assert_eq!(fact.coverage, RefusalCoverage::Held(HeldWhy::BackupBusy(busy)), "{case}");
                    assert_eq!(ledger.task(next.id).unwrap().unwrap().assignee, Some(e.seat), "{case}");
                    e.passes();
                    assert_eq!(e.launches().len(), 2, "{case}");
                }
                None => {
                    assert_eq!((fact.coverage, fact.to_member_id), (RefusalCoverage::Moved(Party::Board), Some(b.id)));
                    assert_eq!(ledger.task(next.id).unwrap().unwrap().assignee, Some(b.id), "{case}");
                    e.passes();
                    assert_eq!(e.launches().len(), 3, "{case}");
                    assert_eq!(e.launches()[2].task, Some(next.id.to_string()), "{case}");
                }
            }
            assert_eq!(ledger.unread_for_member(e.owner).unwrap().len(), told + 1, "{case}");
            assert!(ledger.member_cooldown_raw(e.seat).unwrap().is_none(), "{case}");
        }
    }

    /// `QM-12`, rows `QM-A28` and `QM-A33`: an automatic move whose stop is not confirmed, plain
    /// and, separately, with the person's Stop of the member between its staging and that result.
    /// The stage stays blocked and the task its member's. Neither passes nor "Move to backup" asked
    /// meanwhile move or start anything, and nobody is told more. Once that run's end is confirmed,
    /// "Move to backup" makes the move once and the backup starts the task once; asked again, it
    /// has nothing to move. A member the person stopped stays stopped. Injected: the one
    /// unconfirmed result, after the real child was ended and reaped. Observed: the later
    /// confirmation of that end, and the backup's one launch.
    #[tokio::test]
    async fn qm12_a28_a33_a_blocked_automatic_move_is_made_once_on_request_after_its_end_is_confirmed_injected() {
        let moves = |reply: BoardReply| match reply {
            BoardReply::MemberSwitched { moves, .. } => {
                moves.into_iter().map(|m| (m.assignee, m.outcome)).collect::<Vec<_>>()
            }
            other => panic!("{other:?}"),
        };
        for stop in [false, true] {
            let e = Ends::new(MemberRole::Worker);
            let b = backup(&e);
            let pane = e.pane(e.key);
            let ledger = e.rt.board.ledger();
            let task = e.key.task.unwrap();
            let unread = e.queue(e.key, "pending");
            teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
            during_stop(&e, &pane, || {
                if stop {
                    assert!(!e.stop());
                }
            });
            let stage = ledger.pending_handoff_get(task).unwrap().unwrap();
            assert!(stage.blocked && stage.to_member == b.id, "{stop}");
            assert_eq!(ledger.task_refusal(task).unwrap().unwrap().coverage, RefusalCoverage::Blocked, "{stop}");
            assert_eq!(e.member().stopped, stop);
            let told = || {
                let person = ledger.unread_for_person(e.project.id).unwrap().len();
                (ledger.unread_for_member(e.owner).unwrap().len(), person)
            };
            let before = told();
            let use_backup = || e.call(BoardCall::MemberToBackup { name: "seat".to_owned(), now: true }).unwrap();
            assert_eq!(moves(use_backup()), [("seat".to_owned(), cf_proto::MoveOutcome::Blocked)], "{stop}");
            e.passes();
            assert!(e.rt.start_blocked(e.key).is_some(), "{stop}");
            assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat), "{stop}");
            assert!(e.launches().is_empty(), "{stop}");
            assert_eq!(told(), before, "{stop}");
            assert!(e.rt.end_leftovers(&pane.handle), "{stop}");
            assert!(e.rt.start_blocked(e.key).is_none(), "{stop}");
            e.passes();
            assert!(e.launches().is_empty(), "{stop}");
            assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat), "{stop}");
            assert_eq!(moves(use_backup()), [("reserve".to_owned(), cf_proto::MoveOutcome::Moved)], "{stop}");
            assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(b.id), "{stop}");
            assert!(ledger.pending_handoff_get(task).unwrap().is_none(), "{stop}");
            // What the worker had unread of the task is handed to the backup with it.
            assert_eq!(ledger.message(unread).unwrap().unwrap().task_id, Some(task), "{stop}");
            let handed = ledger.unread_for_member(b.id).unwrap();
            assert!(handed.iter().any(|m| m.task_id == Some(task) && m.body.contains("pending")), "{stop}");
            e.passes();
            let launches = e.launches();
            assert_eq!(launches.len(), 1, "{stop}");
            assert_eq!(launches[0].task, Some(task.to_string()), "{stop}");
            e.started(PaneKey { member: b.id, task: Some(task) }).assert_runs();
            assert!(moves(use_backup()).is_empty(), "{stop}");
            e.passes();
            assert_eq!(e.launches().len(), 1, "{stop}");
            assert_eq!(e.member().stopped, stop);
        }
    }
}

/// `QM-05`, `QM-A15`, `QM-A16`, `QM-A18`: a taking worker's manual move to its backup. Each test
/// says what it observes (`observed`: real stops of real children, results as they came) and
/// what it injects (`injected`); a `seeded` fixture writes the ledger's rows itself, where the
/// rest is real.
#[cfg(unix)]
mod qm05 {
    use super::*;
    use cf_ledger::{HeldWhy, PendingHandoff, RefusalCoverage, StopProtection};
    use cf_proto::MoveOutcome::{AfterTurn, Blocked, Moved, NotEligible};
    use teardown::{ControlledPane, Ends, Stand, PATIENCE};

    const NOT_CONFIRMED: &str = "its terminal could not be confirmed stopped";

    fn backup(e: &Ends) -> Member {
        member_on(&e.rt, &e.project, "reserve", MemberRole::Worker, "stand", None, Some(e.seat))
    }

    fn use_backup(now: bool) -> BoardCall {
        BoardCall::MemberToBackup { name: "seat".to_owned(), now }
    }

    /// Each move's outcome and why, as the reply says it.
    fn outcomes(reply: Result<BoardReply, BoardError>) -> Vec<(String, cf_proto::MoveOutcome, Option<String>)> {
        match reply {
            Ok(BoardReply::MemberSwitched { moves, .. }) => {
                moves.into_iter().map(|m| (m.assignee, m.outcome, m.why)).collect()
            }
            other => panic!("{other:?}"),
        }
    }

    fn blocked_reply() -> (String, cf_proto::MoveOutcome, Option<String>) {
        ("seat".to_owned(), Blocked, Some(NOT_CONFIRMED.to_owned()))
    }

    fn busy(e: &Ends, pane: &ControlledPane, busy: bool) {
        e.live(pane.key, |live| live.set_command_running(busy));
    }

    fn assignee(e: &Ends) -> Option<i64> {
        e.rt.board.ledger().task(e.key.task.unwrap()).unwrap().unwrap().assignee
    }

    /// The owner's notes that a task of its moved.
    fn moved_notes(e: &Ends) -> usize {
        let unread = e.rt.board.ledger().unread_for_member(e.owner).unwrap();
        unread.iter().filter(|m| m.task_id == e.key.task && m.body.contains(" is moved to @reserve")).count()
    }

    /// The owner's notes that a move of its task's is held for an end not confirmed.
    fn blocked_notes(e: &Ends) -> usize {
        let unread = e.rt.board.ledger().unread_for_member(e.owner).unwrap();
        unread.iter().filter(|m| m.task_id == e.key.task && m.body.contains(" was not moved to @reserve:")).count()
    }

    fn moving_to(e: &Ends) -> Option<String> {
        let view = e.rt.member_view(&e.member(), Viewer::Person).unwrap();
        let task = e.key.task.map(cf_proto::board::task_label);
        view.terminals.into_iter().find(|t| t.task == task).and_then(|t| t.moving_to)
    }

    /// The request that waits for `pane`'s turn, and the stop protection it is bound to: that
    /// run's, in this host, unproven. Nothing of it holds the run back.
    fn bound(e: &Ends, pane: &ControlledPane) -> (PendingHandoff, StopProtection) {
        let ledger = e.rt.board.ledger();
        let waiting = ledger.pending_handoff_get(e.key.task.unwrap()).unwrap().unwrap();
        assert!(waiting.after_turn && !waiting.blocked, "{waiting:?}");
        let protection = ledger.latest_stop(e.seat, e.key.task).unwrap().unwrap();
        assert_eq!(waiting.protection_id, Some(protection.id));
        assert_eq!((protection.run.pane_id.as_str(), protection.run.run_gen), (pane.id.as_str(), pane.run_gen));
        assert_eq!(protection.run.host_open, ledger.host_open());
        assert!(protection.proven_at_ms.is_none());
        assert!(!ledger.stop_unproven(e.seat, e.key.task).unwrap());
        assert!(e.rt.start_blocked(e.key).is_none());
        (waiting, protection)
    }

    /// The person's "After turn" request for a run in its turn, bound to it.
    fn waiting_for(e: &Ends, pane: &ControlledPane) -> (PendingHandoff, StopProtection) {
        busy(e, pane, true);
        assert_eq!(outcomes(e.call(use_backup(false))), [("seat".to_owned(), AfterTurn, None)]);
        bound(e, pane)
    }

    /// The host's own orderly close: as the server does it.
    fn close_host(rt: &BoardRuntime) {
        rt.closing();
        rt.panes.kill_all();
        rt.closed();
    }

    /// A worker on a board kept in a file, so that a host may open it again. Every program is an
    /// [`Ends`] child, with that fixture's own checks.
    fn file_worker(tmp: &Path) -> Ends {
        let mut e = Ends::new(MemberRole::Worker);
        e.rt = file_runtime(tmp).0;
        Arc::get_mut(&mut e.rt).unwrap().harnesses.insert("stand", e.stand.clone());
        e.project = project_of(&e.rt, tmp, "p");
        let [_, owner] = [("chief", MemberRole::Chief), ("owner", MemberRole::Lead)].map(|(name, role)| {
            let id = member_on(&e.rt, &e.project, name, role, "stand", None, None).id;
            let live = dummy_live_pane(name, name, Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
            e.rt.slots().entry(PaneKey::own(id)).or_default().live = Some(live);
            id
        });
        e.owner = owner;
        e.seat = member_on(&e.rt, &e.project, "seat", MemberRole::Worker, "stand", None, None).id;
        e.key = e.task();
        e
    }

    /// The next host on the same board, its programs those of the stand in; its Chief and lead
    /// running, as far as it knows, as in [`file_worker`], so that what it starts is the task's.
    fn reopened(tmp: &Path, coordinators: [i64; 2]) -> (Arc<BoardRuntime>, Arc<Stand>) {
        let (mut rt, _) = file_runtime(tmp);
        let stand = Arc::new(Stand::default());
        Arc::get_mut(&mut rt).unwrap().harnesses.insert("stand", stand.clone());
        for id in coordinators {
            let live =
                dummy_live_pane("coordinator", "coordinator", Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
            rt.slots().entry(PaneKey::own(id)).or_default().live = Some(live);
        }
        (rt, stand)
    }

    fn coordinators(e: &Ends) -> [i64; 2] {
        [e.rt.board.ledger().chief(e.project.id).unwrap().unwrap().id, e.owner]
    }

    /// `QM-A15`: a worker with nothing under way is not rested, its backup's own rest is kept,
    /// its errors in a row are kept, and nobody is told anything. The reply has no moves. Real.
    #[tokio::test]
    async fn an_idle_workers_use_backup_changes_nothing_observed() {
        for now in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
            let p = project_of(&rt, tmp.path(), "p");
            let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
            let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
            let backup = member_on(&rt, &p, "w1-b", MemberRole::Worker, "mock", None, Some(worker.id));
            rt.board.record_cooldown(backup.id, NOW + 5_000, "spent").unwrap();
            for _ in 0..2 {
                rt.error_streaks.record(worker.id, 99);
            }
            let ledger = rt.board.ledger();
            let call = BoardCall::MemberToBackup { name: "w1".to_owned(), now };
            assert!(outcomes(rt.handle(None, Some("p"), None, None, call)).is_empty(), "{now}");
            assert_eq!(rest_of(&rt, &worker), None);
            assert_eq!(rest_of(&rt, &backup), Some((NOW + 5_000, "spent".to_owned())));
            assert_eq!(rt.error_streaks.count(worker.id), 2);
            assert!(ledger.messages_for_person(p.id).unwrap().is_empty());
            assert!(ledger.unread_for_member(chief.id).unwrap().is_empty());
            assert!(ledger.manual_moves_unsettled().unwrap().is_empty());
            assert!(ledger.member_refusals(worker.id).unwrap().is_empty());
            assert!(rt.slots().is_empty(), "{now}");
        }
    }

    /// `QM-A16`: a lead moves only the tasks it is responsible for, and one responsible for none
    /// of the worker's is refused with nothing changed; nor may a worker move another. Real,
    /// with no terminal running: each eligible task moves at once and the lead is not told of
    /// its own move.
    #[tokio::test]
    async fn a_lead_moves_only_its_own_tasks_and_others_are_refused_observed() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
        let p = project_with_chief(&rt, tmp.path(), "p");
        let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "mock", None, None);
        let other = member_on(&rt, &p, "lead2", MemberRole::Lead, "mock", None, None);
        let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
        let backup = member_on(&rt, &p, "w1-b", MemberRole::Worker, "mock", None, Some(worker.id));
        let mine = routed_task_on(&rt, &p, &worker).task.unwrap();
        let chiefs = routed_task_on(&rt, &p, &worker).task.unwrap();
        let ledger = rt.board.ledger();
        ledger.task_set_given_by(mine, Some(lead.id)).unwrap();
        let assignees = || [mine, chiefs].map(|t| ledger.task(t).unwrap().unwrap().assignee);
        let call = |caller: &Caller| rt.member_to_backup_call(caller, &p, "w1", true, &mut None, &mut None);
        for refused in [Caller::Member(other.clone()), Caller::Member(backup.clone())] {
            assert!(call(&refused).is_err());
            assert_eq!(assignees(), [Some(worker.id); 2]);
        }
        let moves = outcomes(call(&Caller::Member(lead.clone())));
        assert_eq!(moves, [("w1-b".to_owned(), Moved, None)]);
        assert_eq!(assignees(), [Some(backup.id), Some(worker.id)]);
        assert!(ledger.unread_for_member(lead.id).unwrap().iter().all(|m| m.task_id != Some(mine)));
        assert!(ledger.manual_moves_unsettled().unwrap().is_empty());
    }

    /// `QM-05`, `QM-A18`: "After turn" is the ledger's request, bound from the start to the run
    /// in its turn, and shown as the terminal's `moving_to`; that terminal runs on, held back by
    /// nothing, and nothing is said or moved. At rest, one pass stops that run under T-700's
    /// guard, proves it on the request's own protection and moves the task once: the backup
    /// asked for holds it, the owner is told once, and the worker never runs it again; a fresh
    /// request "Now" then has nothing to move. Observed: a real child, stopped for real.
    #[tokio::test]
    async fn an_after_turn_move_waits_in_the_ledger_and_is_made_once_at_rest_observed() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pane = e.pane(e.key);
        let (waiting, protection) = waiting_for(&e, &pane);
        assert_eq!((waiting.task_id, waiting.to_member, waiting.asked_by), (task, b.id, Party::Person));
        assert_eq!(moving_to(&e).as_deref(), Some("reserve"));
        e.passes();
        pane.assert_runs();
        assert_eq!(bound(&e, &pane), (waiting.clone(), protection.clone()));
        assert_eq!((assignee(&e), moved_notes(&e)), (Some(e.seat), 0));
        busy(&e, &pane, false);
        e.passes();
        pane.assert_ended();
        assert_eq!(assignee(&e), Some(b.id));
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        let stop = ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap();
        assert_eq!((stop.id, stop.run), (protection.id, protection.run));
        assert!(stop.proven_at_ms.is_some());
        assert_eq!(moved_notes(&e), 1);
        assert!(e.slot(e.key, |slot| slot.live.is_none() && slot.move_to_backup_at_rest.is_none()));
        e.passes();
        assert!(outcomes(e.call(use_backup(true))).is_empty());
        assert_eq!((assignee(&e), moved_notes(&e)), (Some(b.id), 1));
        // The backup's own start of the task it now holds, at most; the worker's terminal none.
        let launches = e.launches();
        assert!(launches.len() <= 1 && launches.iter().all(|l| l.task == Some(task.to_string())), "{launches:?}");
        let backups = PaneKey { member: b.id, task: Some(task) };
        assert_eq!(e.rt.slots().get(&backups).is_some_and(|slot| slot.live.is_some()), launches.len() == 1);
        assert!(e.rt.slots().get(&e.key).is_none_or(|slot| slot.live.is_none()));
    }

    /// `QM-05`: a waiting request replaced by a new one keeps one request, the newer, bound to
    /// the same run's one protection; one asked "Now" takes its place: one stop, proven on that
    /// protection, one move. One whose target is no longer the configured backup when the turn
    /// ends is withdrawn with its binding: its terminal is not stopped, nothing of it holds any
    /// start back, and the task stays. Observed.
    #[tokio::test]
    async fn a_replaced_or_stale_after_turn_move_is_made_once_or_not_at_all_observed() {
        for stale in [false, true] {
            let e = Ends::new(MemberRole::Worker);
            let b = backup(&e);
            let ledger = e.rt.board.ledger();
            let task = e.key.task.unwrap();
            let pane = e.pane(e.key);
            let (first, protection) = waiting_for(&e, &pane);
            let (second, again) = waiting_for(&e, &pane);
            assert_ne!(first.stage_id, second.stage_id);
            assert_eq!(again, protection);
            assert_eq!(ledger.manual_moves_unsettled().unwrap(), [second]);
            if stale {
                // The backup is no longer this worker's: the request's target is not eligible.
                ledger.member_leave(b.id, NOW).unwrap();
                busy(&e, &pane, false);
                e.passes();
                pane.assert_runs();
                assert_eq!(assignee(&e), Some(e.seat));
                assert!(ledger.pending_handoff_get(task).unwrap().is_none());
                assert!(ledger.latest_stop(e.seat, Some(task)).unwrap().is_none());
                assert!(e.rt.start_blocked(e.key).is_none());
                assert_eq!(moved_notes(&e), 0);
                assert!(e.slot(e.key, |slot| slot.move_to_backup_at_rest.is_none()));
                continue;
            }
            assert_eq!(outcomes(e.call(use_backup(true))), [("reserve".to_owned(), Moved, None)]);
            pane.assert_ended();
            assert!(ledger.pending_handoff_get(task).unwrap().is_none());
            let stop = ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap();
            assert_eq!(stop.id, protection.id);
            assert!(stop.proven_at_ms.is_some());
            e.passes();
            assert_eq!(assignee(&e), Some(b.id));
            assert_eq!(moved_notes(&e), 1);
        }
    }

    /// `QM-05`: the person's Stop of a worker whose move waits begins that move's stop on its own
    /// protection: the run is pinned before its grant is revoked, ended alone off the turn, its
    /// whole tree's end proven, and the move made once. A pause starts nothing: the terminal at
    /// rest is stopped for the move and the backup is not started. The project's Close, as the
    /// Stop, begins that move's stop on its protection, and the move is made before the project
    /// runs again, nothing started. Each way, one move, the answer that everything is gone, and
    /// no start of the worker. Observed.
    #[tokio::test]
    async fn a_stop_or_pause_while_an_after_turn_move_waits_observed() {
        for (stop, close) in [(true, false), (false, false), (false, true)] {
            let e = Ends::new(MemberRole::Worker);
            let b = backup(&e);
            let ledger = e.rt.board.ledger();
            let task = e.key.task.unwrap();
            let pane = e.pane(e.key);
            let (_, protection) = waiting_for(&e, &pane);
            if stop {
                assert!(e.stop());
                pane.assert_ended();
                assert_eq!(assignee(&e), Some(b.id));
            } else if close {
                match e.call(BoardCall::ProjectClose).unwrap() {
                    BoardReply::ProjectClosed { all_ended, .. } => assert!(all_ended),
                    reply => panic!("{reply:?}"),
                }
                pane.assert_ended();
                assert_eq!(assignee(&e), Some(b.id));
                assert!(e.rt.is_paused(e.project.id));
            } else {
                e.rt.set_paused(e.project.id, true);
                busy(&e, &pane, false);
            }
            e.passes();
            pane.assert_ended();
            assert_eq!(assignee(&e), Some(b.id), "{stop}");
            assert!(ledger.pending_handoff_get(task).unwrap().is_none());
            assert!(!ledger.stop_unproven(e.seat, e.key.task).unwrap() && e.rt.start_blocked(e.key).is_none());
            let proof = ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap();
            assert_eq!((proof.id, proof.run.run_gen), (protection.id, pane.run_gen));
            assert!(proof.proven_at_ms.is_some());
            assert_eq!(moved_notes(&e), 1);
            let launches = e.launches();
            assert!(launches.len() <= usize::from(stop), "{stop}: {launches:?}");
            assert!(launches.iter().all(|l| l.task == Some(task.to_string())));
            assert!(e.rt.slots().get(&e.key).is_none_or(|slot| slot.live.is_none()));
        }
    }

    /// `QM-05`, `SPEC` A19: the person's Stop of a worker whose move waits, its run's end not
    /// confirmed: the move is blocked, not made, and stays so across passes, a new request at
    /// once and the proof that comes later. Only the person's explicit request after that proof
    /// moves it, once. Injected: the Stop's real stop ran in full, its child reaped, and that one
    /// result was then reported as not confirmed.
    #[tokio::test]
    async fn an_unconfirmed_stop_while_an_after_turn_move_waits_blocks_it_injected() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pane = e.pane(e.key);
        let (waiting, protection) = waiting_for(&e, &pane);
        teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        assert!(!e.stop());
        assert!(e.rt.unconfirmed_ends.lock().unwrap().is_empty(), "the injection was used");
        pane.assert_ended();
        let frozen = ledger.pending_handoff_get(task).unwrap().unwrap();
        assert_eq!((frozen.stage_id, frozen.protection_id), (waiting.stage_id, Some(protection.id)));
        assert!(frozen.blocked && !frozen.after_turn);
        assert!(ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_none());
        assert!(ledger.stop_unproven(e.seat, e.key.task).unwrap() && e.rt.start_blocked(e.key).is_some());
        assert_eq!((assignee(&e), moved_notes(&e), blocked_notes(&e)), (Some(e.seat), 0, 1));
        e.passes();
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), frozen);
        assert_eq!(outcomes(e.call(use_backup(true))), [blocked_reply()]);
        assert_eq!(outcomes(e.call(use_backup(false))), [blocked_reply()]);
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), frozen);
        // A later look proves that run's end: the move is still not made on that alone.
        e.rt.seen_ended(&pane.id);
        assert!(e.rt.end_leftovers(&pane.handle));
        assert!(ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
        e.passes();
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), frozen);
        assert_eq!((assignee(&e), moved_notes(&e), blocked_notes(&e)), (Some(e.seat), 0, 1));
        assert!(e.launches().is_empty());
        assert_eq!(outcomes(e.call(use_backup(true))), [("reserve".to_owned(), Moved, None)]);
        assert_eq!(assignee(&e), Some(b.id));
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        assert!(outcomes(e.call(use_backup(true))).is_empty());
        e.passes();
        assert_eq!(moved_notes(&e), 1);
    }

    /// `QM-05`: a run whose move waits for it, and whose program ends by itself, is that move's
    /// stop: pinned as its exit is taken, before its grant is revoked. A pass in the window
    /// before its whole tree is seen gone moves nothing; the watcher's own end of what it left
    /// proves it, and a pass moves the task once. Its exit told again later, and its leftovers
    /// ended again, change nothing. Observed: a real child ended outside the board.
    #[tokio::test]
    async fn a_waiting_moves_run_that_ends_by_itself_is_its_stop_observed() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pane = e.pane(e.key);
        let (waiting, protection) = waiting_for(&e, &pane);
        pane.handle.kill();
        pane.wait_reaped();
        e.rt.pane_ended(e.key, &pane.id);
        let begun = ledger.pending_handoff_get(task).unwrap().unwrap();
        assert_eq!((begun.stage_id, begun.protection_id), (waiting.stage_id, Some(protection.id)));
        assert!(!begun.after_turn && !begun.blocked);
        assert!(e.rt.start_blocked(e.key).is_some());
        e.passes();
        assert_eq!((assignee(&e), moved_notes(&e)), (Some(e.seat), 0));
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), begun);
        assert!(e.launches().is_empty());
        assert!(e.rt.end_leftovers(&pane.handle));
        let proof = ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap();
        assert_eq!(proof.id, protection.id);
        assert!(proof.proven_at_ms.is_some());
        e.passes();
        assert_eq!((assignee(&e), moved_notes(&e)), (Some(b.id), 1));
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        e.rt.pane_ended(e.key, &pane.id);
        assert!(e.rt.end_leftovers(&pane.handle));
        e.passes();
        assert_eq!((assignee(&e), moved_notes(&e)), (Some(b.id), 1));
        let launches = e.launches();
        assert!(launches.len() <= 1, "{launches:?}");
    }

    /// `QM-05`: as [`a_waiting_moves_run_that_ends_by_itself_is_its_stop_observed`], but the
    /// watcher's own whole-tree wait, the only one for the run its exit pinned, does not confirm
    /// that end. Its result is said once, as a Stop's is: the guard is kept, not confirmed, and
    /// the stage frozen, blocked, with one notice. Passes and requests move and start nothing; a
    /// later proof, before any pass, moves nothing either; the person's one request after it
    /// moves the task once. Injected: the watcher's real wait ran in full, its child reaped, and
    /// that one result was then reported as not confirmed.
    #[tokio::test]
    async fn a_waiting_moves_run_that_ends_by_itself_unconfirmed_blocks_it_injected() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pane = e.pane(e.key);
        let (waiting, protection) = waiting_for(&e, &pane);
        pane.handle.kill();
        pane.wait_reaped();
        e.rt.pane_ended(e.key, &pane.id);
        // Pinned by its exit, before the wait: its guard, its tree and its run.
        e.slot(e.key, |slot| {
            let ending = StopGuard { pane_id: pane.id.clone(), run_gen: pane.run_gen, state: StopState::Ending };
            assert_eq!(slot.stop_guard.as_ref(), Some(&ending));
            assert_eq!(slot.guarded_tree.as_ref().map(|tree| tree.pane.pane_id()), Some(pane.id.as_str()));
            assert_eq!(slot.protected_run.as_ref(), Some(&protection.run));
        });
        let begun = ledger.pending_handoff_get(task).unwrap().unwrap();
        assert_eq!((begun.stage_id, begun.protection_id), (waiting.stage_id, Some(protection.id)));
        assert!(!begun.after_turn && !begun.blocked);
        // The wait not yet done is no failure: nothing is blocked, moved or started for it.
        e.passes();
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), begun);
        assert_eq!((assignee(&e), moved_notes(&e), blocked_notes(&e)), (Some(e.seat), 0, 0));
        assert!(e.launches().is_empty());
        teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        assert!(!e.rt.end_leftovers(&pane.handle));
        assert!(e.rt.unconfirmed_ends.lock().unwrap().is_empty(), "the injection was used");
        pane.assert_ended();
        assert_eq!((assignee(&e), moved_notes(&e)), (Some(e.seat), 0));
        assert!(e.launches().is_empty());
        e.slot(e.key, |slot| {
            let state = slot.stop_guard.as_ref().map(|guard| (guard.pane_id.as_str(), guard.run_gen, &guard.state));
            assert_eq!(state, Some((pane.id.as_str(), pane.run_gen, &StopState::EndUnconfirmed)));
        });
        let frozen = ledger.pending_handoff_get(task).unwrap().unwrap();
        assert_eq!((frozen.stage_id, frozen.protection_id), (waiting.stage_id, Some(protection.id)));
        assert!(frozen.blocked && !frozen.after_turn, "{frozen:?}");
        assert!(ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_none());
        assert!(ledger.stop_unproven(e.seat, e.key.task).unwrap() && e.rt.start_blocked(e.key).is_some());
        assert_eq!(blocked_notes(&e), 1);
        e.passes();
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), frozen);
        assert_eq!(outcomes(e.call(use_backup(true))), [blocked_reply()]);
        assert_eq!(outcomes(e.call(use_backup(false))), [blocked_reply()]);
        e.passes();
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), frozen);
        assert_eq!((assignee(&e), moved_notes(&e), blocked_notes(&e)), (Some(e.seat), 0, 1));
        // A later look proves that run's end, before any pass: the move is not made on that.
        e.rt.seen_ended(&pane.id);
        assert!(e.rt.end_leftovers(&pane.handle));
        assert!(ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), frozen);
        e.passes();
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), frozen);
        assert_eq!((assignee(&e), moved_notes(&e), blocked_notes(&e)), (Some(e.seat), 0, 1));
        assert!(e.launches().is_empty());
        assert_eq!(outcomes(e.call(use_backup(true))), [("reserve".to_owned(), Moved, None)]);
        assert_eq!(assignee(&e), Some(b.id));
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        assert!(outcomes(e.call(use_backup(true))).is_empty());
        e.passes();
        assert_eq!((moved_notes(&e), blocked_notes(&e)), (1, 1));
        let launches = e.launches();
        assert!(launches.len() <= 1 && launches.iter().all(|l| l.task == Some(task.to_string())), "{launches:?}");
    }

    /// `QM-05`: a run whose move waits for it ends by itself while the end of its turn, a Done
    /// or an Error, is still being looked at. Its exit is held for that review: its watcher's
    /// own end of what it left may come before the review settles (`report_first` false) or
    /// after (`true`). Nothing moves, stops or starts while the review is pending; once it
    /// settles, that run's own end, proven on its pinned handle, is the move's stop, and the
    /// move is made once, with one note, nothing left awaiting an end. Observed: a real child
    /// ends by itself, real reports, the review settled as its readers settle it.
    #[tokio::test]
    async fn a_waiting_moves_run_whose_exit_is_held_for_review_is_its_stop_observed() {
        for (error, report_first) in [(false, false), (true, false), (false, true), (true, true)] {
            let case = format!("error={error} report_first={report_first}");
            let e = Ends::new(MemberRole::Worker);
            let b = backup(&e);
            let ledger = e.rt.board.ledger();
            let task = e.key.task.unwrap();
            let pane = e.pane(e.key);
            let (waiting, protection) = waiting_for(&e, &pane);
            e.rt.record_report(e.key, &pane.id, Some((ProgramState::Working, None)));
            let state = if error { ProgramState::Error } else { ProgramState::Done };
            let mut end = e.rt.record_report(e.key, &pane.id, Some((state, None)));
            let (reviewed, seq) = e.live(e.key, |l| (if error { l.error_check } else { l.refusal_check }, l.error_seq));
            assert!(reviewed, "{case}");
            pane.handle.write_input(b"\x04").unwrap();
            pane.wait_reaped();
            // The watcher takes its exit: held for the review, its grant revoked, and its board
            // told at once that its terminal ended (`m-4326`).
            let mut announced = e.rt.subscribe();
            e.rt.pane_ended(e.key, &pane.id);
            e.slot(e.key, |slot| {
                assert_eq!(slot.pending_exit.as_deref(), Some(pane.id.as_str()), "{case}");
                assert!(slot.live.is_some() && slot.stop_guard.is_none(), "{case}");
            });
            assert!(announced.try_recv().is_ok(), "{case}: its end is announced while held for the review");
            assert!(ledger.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_some());
            let settle = |end: &mut Option<_>| {
                if error {
                    e.rt.error_stood(e.key, &pane.id, seq, None, (None, None));
                }
                if let Some(end) = end.take() {
                    e.rt.turn_ended_as_known(end, None, None, None);
                }
            };
            if report_first {
                settle(&mut end);
                assert!(e.rt.end_leftovers(&pane.handle), "{case}");
                pane.assert_ended();
            } else {
                assert!(e.rt.end_leftovers(&pane.handle), "{case}");
                pane.assert_ended();
                // Its leftovers ended, the review still pending: its pane is still the board's,
                // its terminal still held for the review, its request still waiting.
                assert!(e.rt.panes.get(&pane.id).is_some(), "{case}");
                e.slot(e.key, |slot| {
                    assert_eq!(slot.pending_exit.as_deref(), Some(pane.id.as_str()), "{case}");
                    assert!(slot.stop_guard.is_none() && slot.protected_run.is_none(), "{case}");
                });
                e.passes();
                assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), waiting, "{case}");
                assert_eq!((assignee(&e), moved_notes(&e), blocked_notes(&e)), (Some(e.seat), 0, 0), "{case}");
                assert!(e.launches().is_empty(), "{case}");
                settle(&mut end);
            }
            e.passes();
            e.slot(e.key, |slot| {
                assert!(slot.stop_guard.is_none() && slot.protected_run.is_none(), "nothing awaits an end: {case}");
            });
            let proof = ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap();
            assert_eq!((proof.id, &proof.run), (protection.id, &protection.run), "{case}");
            assert!(proof.proven_at_ms.is_some(), "{case}");
            assert_eq!((assignee(&e), moved_notes(&e), blocked_notes(&e)), (Some(b.id), 1, 0), "{case}");
            assert!(ledger.pending_handoff_get(task).unwrap().is_none(), "{case}");
            e.passes();
            assert_eq!((assignee(&e), moved_notes(&e), blocked_notes(&e)), (Some(b.id), 1, 0), "{case}");
            let launches = e.launches();
            assert!(launches.len() <= 1 && launches.iter().all(|l| l.task == Some(task.to_string())), "{case}");
        }
    }

    /// `QM-05`: as [`a_waiting_moves_run_whose_exit_is_held_for_review_is_its_stop_observed`],
    /// its watcher's end of what the run left first, but that run's end, looked at on its
    /// pinned handle once the review settles, is not confirmed. Said once: its guard kept, not
    /// confirmed, the stage frozen, blocked, with one notice. Passes and requests move and start
    /// nothing; a later proof moves nothing; the person's one request after it moves the task
    /// once. Injected: the run's real end was looked at in full, its child reaped, and that one
    /// result was then reported as not confirmed.
    #[tokio::test]
    async fn a_waiting_moves_run_whose_exit_is_held_for_review_unconfirmed_blocks_it_injected() {
        for error in [false, true] {
            let case = format!("error={error}");
            let e = Ends::new(MemberRole::Worker);
            let b = backup(&e);
            let ledger = e.rt.board.ledger();
            let task = e.key.task.unwrap();
            let pane = e.pane(e.key);
            let (waiting, protection) = waiting_for(&e, &pane);
            e.rt.record_report(e.key, &pane.id, Some((ProgramState::Working, None)));
            let state = if error { ProgramState::Error } else { ProgramState::Done };
            let end = e.rt.record_report(e.key, &pane.id, Some((state, None)));
            let seq = e.live(e.key, |l| l.error_seq);
            pane.handle.write_input(b"\x04").unwrap();
            pane.wait_reaped();
            e.rt.pane_ended(e.key, &pane.id);
            assert!(e.rt.end_leftovers(&pane.handle), "{case}");
            pane.assert_ended();
            assert!(e.slot(e.key, |slot| slot.pending_exit.as_deref() == Some(pane.id.as_str())), "{case}");
            teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
            if error {
                e.rt.error_stood(e.key, &pane.id, seq, None, (None, None));
            }
            if let Some(end) = end {
                e.rt.turn_ended_as_known(end, None, None, None);
            }
            assert!(e.rt.unconfirmed_ends.lock().unwrap().is_empty(), "the injection was used: {case}");
            pane.assert_ended();
            assert_eq!((assignee(&e), moved_notes(&e)), (Some(e.seat), 0), "{case}");
            assert!(e.launches().is_empty(), "{case}");
            e.slot(e.key, |slot| {
                let state = slot.stop_guard.as_ref().map(|guard| (guard.pane_id.as_str(), guard.run_gen, &guard.state));
                assert_eq!(state, Some((pane.id.as_str(), pane.run_gen, &StopState::EndUnconfirmed)), "{case}");
            });
            let frozen = ledger.pending_handoff_get(task).unwrap().unwrap();
            assert_eq!((frozen.stage_id, frozen.protection_id), (waiting.stage_id, Some(protection.id)), "{case}");
            assert!(frozen.blocked && !frozen.after_turn, "{case}: {frozen:?}");
            assert!(ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_none(), "{case}");
            assert!(ledger.stop_unproven(e.seat, e.key.task).unwrap() && e.rt.start_blocked(e.key).is_some());
            assert_eq!(blocked_notes(&e), 1, "{case}");
            e.passes();
            assert_eq!(outcomes(e.call(use_backup(true))), [blocked_reply()], "{case}");
            assert_eq!(outcomes(e.call(use_backup(false))), [blocked_reply()], "{case}");
            e.passes();
            assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), frozen, "{case}");
            assert_eq!((assignee(&e), moved_notes(&e), blocked_notes(&e)), (Some(e.seat), 0, 1), "{case}");
            // A later look proves that run's end: the move is not made on that.
            e.rt.seen_ended(&pane.id);
            assert!(e.rt.end_leftovers(&pane.handle), "{case}");
            assert!(ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some(), "{case}");
            e.passes();
            assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), frozen, "{case}");
            assert_eq!((assignee(&e), moved_notes(&e), blocked_notes(&e)), (Some(e.seat), 0, 1), "{case}");
            assert!(e.launches().is_empty(), "{case}");
            assert_eq!(outcomes(e.call(use_backup(true))), [("reserve".to_owned(), Moved, None)], "{case}");
            assert_eq!(assignee(&e), Some(b.id));
            assert!(outcomes(e.call(use_backup(true))).is_empty(), "{case}");
            e.passes();
            assert_eq!((moved_notes(&e), blocked_notes(&e)), (1, 1), "{case}");
        }
    }

    /// `QM-05`: a run whose move waits for it, let go by the board's panes before its exit is
    /// taken: with its handle gone nothing can prove its end, and the move is blocked, not made
    /// on that absence, nor on a later request. Observed.
    #[tokio::test]
    async fn a_waiting_moves_run_whose_handle_is_gone_blocks_it_observed() {
        let e = Ends::new(MemberRole::Worker);
        backup(&e);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pane = e.pane(e.key);
        let (waiting, _) = waiting_for(&e, &pane);
        assert_eq!(e.rt.panes.kill_and_wait(&pane.id), Some(true));
        e.rt.pane_ended(e.key, &pane.id);
        let frozen = ledger.pending_handoff_get(task).unwrap().unwrap();
        assert_eq!(frozen.stage_id, waiting.stage_id);
        assert!(frozen.blocked && !frozen.after_turn);
        assert!(e.rt.end_leftovers(&pane.handle));
        assert!(ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_none());
        e.passes();
        assert_eq!(outcomes(e.call(use_backup(true))), [blocked_reply()]);
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), frozen);
        assert_eq!((assignee(&e), moved_notes(&e), blocked_notes(&e)), (Some(e.seat), 0, 1));
        assert!(e.launches().is_empty());
    }

    /// `QM-05`: a lead's request waits. Its fire is refused while it owns the task (`LFG-02`);
    /// it leaves all the same, as a store of before left it. At rest the request is not made: its
    /// terminal is not stopped, nothing of it holds a start back, and nobody is told of a move.
    /// Observed.
    #[tokio::test]
    async fn a_waiting_move_whose_lead_was_removed_is_not_made_observed() {
        let e = Ends::new(MemberRole::Worker);
        backup(&e);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pane = e.pane(e.key);
        let lead = Caller::Member(ledger.member(e.owner).unwrap().unwrap());
        busy(&e, &pane, true);
        let reply = e.rt.member_to_backup_call(&lead, &e.project, "seat", false, &mut None, &mut None);
        assert_eq!(outcomes(reply), [("seat".to_owned(), AfterTurn, None)]);
        bound(&e, &pane);
        let fired = e.call(BoardCall::MemberRemove { name: "owner".to_owned(), handover_to: None });
        assert!(matches!(fired, Err(BoardError::Refused(_))), "{fired:?}");
        ledger.member_leave(e.owner, NOW).unwrap();
        busy(&e, &pane, false);
        e.passes();
        pane.assert_runs();
        assert_eq!(assignee(&e), Some(e.seat));
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        assert!(ledger.latest_stop(e.seat, Some(task)).unwrap().is_none());
        assert!(e.rt.start_blocked(e.key).is_none());
        assert_eq!(moved_notes(&e), 0);
    }

    /// `QM-05`: a lead's request is taken at rest, and the lead leaves while its run's end is
    /// awaited off the turn: its fire is refused while it owns the task (`LFG-02`), and it leaves
    /// all the same, as a store of before left it. Looked at again with the turn, the move is not
    /// made: the run's end is proven, the stage is over, and the task stays with its worker.
    /// Observed: a real stop whose real positive result is held back, never changed.
    #[tokio::test]
    async fn a_lead_removed_while_its_moves_stop_is_awaited_moves_nothing_observed() {
        let e = Ends::new(MemberRole::Worker);
        backup(&e);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pane = e.pane(e.key);
        let lead = Caller::Member(ledger.member(e.owner).unwrap().unwrap());
        busy(&e, &pane, true);
        let reply = e.rt.member_to_backup_call(&lead, &e.project, "seat", false, &mut None, &mut None);
        assert_eq!(outcomes(reply), [("seat".to_owned(), AfterTurn, None)]);
        let (_, protection) = bound(&e, &pane);
        busy(&e, &pane, false);
        let (ready, waiting) = std::sync::mpsc::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let e = &e;
        std::thread::scope(|scope| {
            scope.spawn(move || teardown::with_delayed_result(ready, resume, || e.rt.deliver()));
            waiting.recv_timeout(PATIENCE).unwrap();
            let staged = ledger.pending_handoff_get(task).unwrap().unwrap();
            assert!(!staged.after_turn && !staged.blocked && staged.protection_id == Some(protection.id));
            let fired = e.call(BoardCall::MemberRemove { name: "owner".to_owned(), handover_to: None });
            assert!(matches!(fired, Err(BoardError::Refused(_))), "{fired:?}");
            ledger.member_leave(e.owner, NOW).unwrap();
            release.send(()).unwrap();
        });
        pane.assert_ended();
        assert_eq!(assignee(e), Some(e.seat));
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        let proof = ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap();
        assert!(proof.id == protection.id && proof.proven_at_ms.is_some());
        assert!(e.rt.start_blocked(e.key).is_none());
        let notes = ledger.unread_for_person(e.project.id).unwrap();
        assert!(notes.iter().all(|n| !n.body.contains(" is moved to @")), "{notes:?}");
    }

    /// `QM-05`: a task cancelled while its move waits is not moved: the cancel ends the request
    /// and withdraws its binding, which holds nothing back, and no pass makes it. Observed.
    #[tokio::test]
    async fn a_cancelled_task_is_not_moved_after_its_turn_observed() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pane = e.pane(e.key);
        waiting_for(&e, &pane);
        e.rt.board.task_cancel(&Caller::Person, &e.project, task, None).unwrap();
        assert!(ledger.manual_moves_unsettled().unwrap().is_empty());
        assert!(ledger.latest_stop(e.seat, Some(task)).unwrap().is_none());
        assert!(!ledger.stop_unproven(e.seat, e.key.task).unwrap());
        busy(&e, &pane, false);
        e.passes();
        let record = ledger.task(task).unwrap().unwrap();
        assert_eq!(record.assignee, Some(e.seat));
        assert!(ledger.open_tasks_of(b.id).unwrap().is_empty());
        assert_eq!(moved_notes(&e), 0);
        assert!(e.launches().is_empty());
    }

    /// `QM-05`, `ARCH-21`: a task given to a worker while its move waits for its turn waits in
    /// line. A worker and its backup hold one task between them, the moved one included, and a
    /// done one until it is accepted: nothing takes the backup that a waiting move was accepted
    /// for. At rest the move is made, once; the task in line goes to the worker only when the
    /// moved one is accepted. Observed: the board's own calls, the move's real run stopped.
    #[tokio::test]
    async fn a_task_given_while_a_move_waits_waits_in_line_and_the_move_is_made_observed() {
        use cf_proto::TaskState::{Done, Lined, Queued};
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pane = e.pane(e.key);
        busy(&e, &pane, true);
        let next = ledger.task_add(e.project.id, "Next", "Then this.", 4).unwrap().id;
        let label = cf_proto::board::task_label;
        e.call(BoardCall::TaskAssign { task_id: label(next), member: "seat".to_owned() }).unwrap();
        let next_is = || ledger.task(next).map(|t| t.map(|t| (t.state, t.assignee))).unwrap();
        assert_eq!(next_is(), Some((Lined, Some(e.seat))));
        // The worker's one task under way waits; the one in line is not moved.
        assert_eq!(outcomes(e.call(use_backup(false))), [("seat".to_owned(), AfterTurn, None)]);
        bound(&e, &pane);
        busy(&e, &pane, false);
        e.passes();
        pane.assert_ended();
        assert_eq!(assignee(&e), Some(b.id));
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        assert_eq!(moved_notes(&e), 1);
        assert_eq!(next_is(), Some((Lined, Some(e.seat))));
        // Reported, the moved task is held still until it is accepted.
        e.rt.board.task_finish(&Caller::Member(b.clone()), Some(task), "built").unwrap();
        e.passes();
        assert_eq!(ledger.task(task).unwrap().unwrap().state, Done);
        assert_eq!(next_is(), Some((Lined, Some(e.seat))));
        e.call(BoardCall::TaskAccept { task_id: label(task), outcome: None }).unwrap();
        assert_eq!(next_is(), Some((Queued, Some(e.seat))));
    }

    /// Seeded as an upgraded board keeps it (`A2-01`, as `E/tests/mod.rs` seeds one): a second
    /// task under way on the worker beside its first, queued, given by the same lead, with no
    /// terminal of its own.
    fn upgraded_second_task(e: &Ends) -> i64 {
        let ledger = e.rt.board.ledger();
        let task = ledger.task_add(e.project.id, "Upgraded second", "Say bye.", 4).unwrap();
        ledger.task_set_given_by(task.id, Some(e.owner)).unwrap();
        ledger.task_set_assignee(task.id, Some(e.seat), 4).unwrap();
        ledger.task_set_state(task.id, cf_proto::TaskState::Queued, 4).unwrap();
        let body = text::task_body(&cf_proto::board::task_label(task.id), &task.title, &task.brief);
        let message = cf_ledger::NewMessage {
            project_id: e.project.id,
            to: Party::Member(e.seat),
            from: Party::Member(e.owner),
            task_id: Some(task.id),
            kind: cf_proto::MessageKind::Task,
            body: &body,
            reply_to: None,
            subject_member_id: None,
        };
        ledger.message_add(&message, 4).unwrap();
        task.id
    }

    /// The board's notes that `task` stays with its worker, unread by member `to`, or with none
    /// written to the person.
    fn stays_notes(e: &Ends, to: Option<i64>, task: i64) -> Vec<String> {
        let ledger = e.rt.board.ledger();
        let notes = match to {
            Some(member) => ledger.unread_for_member(member).unwrap(),
            None => ledger.messages_for_person(e.project.id).unwrap(),
        };
        notes
            .into_iter()
            .filter(|m| m.from == Party::Board && m.task_id == Some(task) && m.body.contains(" stays with @"))
            .map(|m| m.body)
            .collect()
    }

    /// `QM-05`, `A2-01` (T-987): on an upgraded board a worker holds two tasks under way. Its
    /// lead asks for its move after the turn: the task in its turn waits, the other, with no
    /// terminal, moves at once and takes the backup. At rest the waiting move cannot be made, the
    /// backup holding that task, so it is withdrawn with its unbegun binding: nothing is stopped,
    /// held or moved, then or later, nobody is told, and a turn held meanwhile decides nothing.
    /// Seeded: the second task, as an upgraded board keeps it. Observed: the waiting run under
    /// its own grant, the calls and the board's own passes.
    #[tokio::test]
    async fn an_after_turn_move_whose_backup_is_busy_at_rest_is_withdrawn_seeded() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pane = e.pane(e.key);
        busy(&e, &pane, true);
        let second = upgraded_second_task(&e);
        let [chief, _] = coordinators(&e);
        let caller = Caller::Member(ledger.member(e.owner).unwrap().unwrap());
        let reply = e.rt.member_to_backup_call(&caller, &e.project, "seat", false, &mut None, &mut None);
        let both = [("seat".to_owned(), AfterTurn, None), ("reserve".to_owned(), Moved, None)];
        assert_eq!(outcomes(reply), both);
        let (waiting, _) = bound(&e, &pane);
        assert_eq!(ledger.task(second).unwrap().unwrap().assignee, Some(b.id));
        busy(&e, &pane, false);
        // A turn held elsewhere decides nothing.
        {
            let _held = e.rt.turn.lock().unwrap();
            e.rt.after_turn_moves();
        }
        assert_eq!(ledger.pending_handoff_get(task).unwrap(), Some(waiting));
        e.passes();
        // Withdrawn with its unbegun binding: the run, its grant and its task as they were.
        pane.assert_runs();
        assert_eq!(assignee(&e), Some(e.seat));
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        assert!(ledger.latest_stop(e.seat, Some(task)).unwrap().is_none());
        assert!(ledger.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_none());
        assert!(ledger.task_refusal(task).unwrap().is_none());
        assert!(e.rt.start_blocked(e.key).is_none() && moving_to(&e).is_none());
        assert_eq!(ledger.task(second).unwrap().unwrap().assignee, Some(b.id));
        e.passes();
        assert_eq!(assignee(&e), Some(e.seat));
        for member in [chief, e.owner, e.seat, b.id] {
            assert!(stays_notes(&e, Some(member), task).is_empty(), "{member}");
        }
        assert!(stays_notes(&e, None, task).is_empty());
        assert!(e.launches().iter().all(|l| l.task != Some(task.to_string())));
    }

    /// `QM-05`, `QM-A18`: the host closes in order while a move waits: that run is pinned before
    /// every terminal is ended, its end proven before its handle is let go, and the request kept
    /// waiting for the next host, nothing of it made while closing. Opened again, before any start of that
    /// pass, a pass makes it once: the worker never started for it, its unread with it. Left
    /// paused, nothing starts at all. Observed: a real run under its own grant, ended by the
    /// host's own close.
    #[tokio::test]
    async fn an_orderly_close_proves_a_waiting_moves_run_and_the_next_host_makes_it_first_observed() {
        for resume in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let e = file_worker(tmp.path());
            let b = backup(&e);
            let task = e.key.task.unwrap();
            let (seat, key, project, ids) = (e.seat, e.key, e.project.id, coordinators(&e));
            let pane = e.pane(e.key);
            let (waiting, protection) = waiting_for(&e, &pane);
            e.rt.board.say_about(&Caller::Person, &e.project, "seat", "unread", key.task).unwrap();
            close_host(&e.rt);
            pane.assert_ended();
            let ledger = e.rt.board.ledger();
            assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), waiting);
            let proof = ledger.latest_stop(seat, Some(task)).unwrap().unwrap();
            assert!(proof.id == protection.id && proof.proven_at_ms.is_some());
            assert_eq!(assignee(&e), Some(seat));
            assert!(e.launches().is_empty());
            drop(e);
            let (rt, stand) = reopened(tmp.path(), ids);
            let ledger = rt.board.ledger();
            if resume {
                rt.set_paused(project, false);
            }
            rt.deliver();
            assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(b.id), "{resume}");
            assert!(ledger.pending_handoff_get(task).unwrap().is_none());
            assert!(rt.slots().get(&key).is_none_or(|slot| slot.live.is_none()), "{resume}");
            rt.deliver();
            assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(b.id));
            assert!(rt.slots().get(&key).is_none_or(|slot| slot.live.is_none()));
            // The backup's start of the task it now holds, where the project runs; never the worker's.
            assert!(stand.launch_count() <= usize::from(resume), "{resume}");
            let backups = PaneKey { member: b.id, task: Some(task) };
            assert_eq!(rt.slots().get(&backups).is_some_and(|s| s.live.is_some()), stand.launch_count() == 1);
            close_host(&rt);
        }
    }

    /// `QM-05`, `SPEC` A19: the host closes in order while a move waits, and its run's end is not
    /// confirmed: the move is not made then, nor by the next host, which blocks it before any
    /// start; nothing starts there, and a new request is blocked. Injected: the close's real
    /// stop ran in full, its child reaped, and that one result was reported as not confirmed.
    #[tokio::test]
    async fn an_orderly_close_without_proof_leaves_a_waiting_move_blocked_injected() {
        let tmp = tempfile::tempdir().unwrap();
        let e = file_worker(tmp.path());
        backup(&e);
        let task = e.key.task.unwrap();
        let (seat, key, project, ids) = (e.seat, e.key, e.project.id, coordinators(&e));
        let pane = e.pane(e.key);
        let (waiting, protection) = waiting_for(&e, &pane);
        e.rt.board.say_about(&Caller::Person, &e.project, "seat", "unread", key.task).unwrap();
        teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        close_host(&e.rt);
        assert!(e.rt.unconfirmed_ends.lock().unwrap().is_empty(), "the injection was used");
        pane.assert_ended();
        let ledger = e.rt.board.ledger();
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), waiting);
        let unproven = ledger.latest_stop(seat, Some(task)).unwrap().unwrap();
        assert!(unproven.id == protection.id && unproven.proven_at_ms.is_none());
        drop(e);
        let (rt, stand) = reopened(tmp.path(), ids);
        let ledger = rt.board.ledger();
        rt.set_paused(project, false);
        rt.deliver();
        let frozen = ledger.pending_handoff_get(task).unwrap().unwrap();
        assert!(frozen.blocked && frozen.stage_id == waiting.stage_id);
        assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(seat));
        assert!(rt.next_unread(key).is_some());
        let call = BoardCall::MemberToBackup { name: "seat".to_owned(), now: true };
        assert_eq!(outcomes(rt.handle(None, Some("p"), None, None, call)), [blocked_reply()]);
        rt.deliver();
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), frozen);
        assert_eq!(stand.launch_count(), 0);
        assert!(rt.panes.list().is_empty());
        close_host(&rt);
    }

    /// `QM-05`: a move waits, and its host ends without closing: its run is gone with nothing of
    /// the board's to prove its end. The next host blocks the request before any start; it is
    /// not made, nothing starts, and a new request is blocked. Observed: a real run under its
    /// own grant, bound by the first host, ended outside the board.
    #[tokio::test]
    async fn a_waiting_move_left_by_a_host_that_did_not_close_stays_blocked_observed() {
        let tmp = tempfile::tempdir().unwrap();
        let e = file_worker(tmp.path());
        backup(&e);
        let task = e.key.task.unwrap();
        let (seat, key, project, ids) = (e.seat, e.key, e.project.id, coordinators(&e));
        let pane = e.pane(e.key);
        let (waiting, _) = waiting_for(&e, &pane);
        assert_eq!(e.rt.panes.kill_and_wait(&pane.id), Some(true));
        drop(e);
        let (rt, stand) = reopened(tmp.path(), ids);
        let ledger = rt.board.ledger();
        rt.set_paused(project, false);
        rt.deliver();
        let frozen = ledger.pending_handoff_get(task).unwrap().unwrap();
        assert!(frozen.blocked && !frozen.after_turn && frozen.stage_id == waiting.stage_id);
        assert!(ledger.stop_unproven(seat, key.task).unwrap());
        assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(seat));
        let call = BoardCall::MemberToBackup { name: "seat".to_owned(), now: true };
        assert_eq!(outcomes(rt.handle(None, Some("p"), None, None, call)), [blocked_reply()]);
        rt.deliver();
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), frozen);
        assert_eq!(stand.launch_count(), 0);
        assert!(rt.panes.list().is_empty());
        close_host(&rt);
    }

    /// `QM-12`, row `QM-A10`: a task held with no backup, its terminal ended for real at the hold
    /// and its owner told once. The host closes, a new host opens the same store, and the
    /// project is resumed. Nothing starts the task, no second note is written to anyone, and its
    /// record, fact and unread messages stay as they were, over later passes too. Observed: the
    /// hold's real stop. Seeded: the message left unread.
    #[tokio::test]
    async fn qm12_a10_a_held_task_is_not_started_by_a_restart_or_resume_and_told_once_observed() {
        let tmp = tempfile::tempdir().unwrap();
        let e = file_worker(tmp.path());
        let (seat, key, project, ids) = (e.seat, e.key, e.project.id, coordinators(&e));
        let task = key.task.unwrap();
        let pane = e.pane(key);
        e.rt.board.say_about(&Caller::Person, &e.project, "seat", "unread", key.task).unwrap();
        let seq = e.live(key, |live| {
            live.telling.status(1, Some(ProgramState::Error));
            live.error_seq
        });
        e.rt.error_stood(key, &pane.id, seq, None, (Some(quota_at(NOW, Some(NOW + 1_000))), None));
        pane.assert_ended();
        let ledger = e.rt.board.ledger();
        assert!(ledger.task_held(task).unwrap());
        assert!(ledger.latest_stop(seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
        let record = ledger.task(task).unwrap().unwrap();
        assert!(record.told);
        let fact = ledger.task_refusal(task).unwrap().unwrap();
        assert_eq!(fact.coverage, RefusalCoverage::Held(HeldWhy::NoBackup));
        let told = ids.map(|id| ledger.unread_for_member(id).unwrap());
        assert_eq!(told[1].len(), 1);
        let person = ledger.messages_for_person(project).unwrap();
        let unread = ledger.unread_for_member(seat).unwrap();
        close_host(&e.rt);
        drop(e);
        let (rt, stand) = reopened(tmp.path(), ids);
        let ledger = rt.board.ledger();
        rt.handle(None, Some("p"), None, None, BoardCall::ProjectResume).unwrap();
        for _ in 0..4 {
            rt.deliver();
        }
        assert_eq!(stand.launch_count(), 0);
        assert!(rt.slots().get(&key).is_none_or(|slot| slot.live.is_none()));
        assert!(ledger.task_held(task).unwrap());
        assert_eq!(ledger.task(task).unwrap().unwrap(), record);
        assert_eq!(ledger.task_refusal(task).unwrap(), Some(fact));
        assert_eq!(ids.map(|id| ledger.unread_for_member(id).unwrap()), told);
        assert_eq!(ledger.messages_for_person(project).unwrap(), person);
        assert_eq!(ledger.unread_for_member(seat).unwrap(), unread);
        close_host(&rt);
    }

    /// `QM-05`, `SPEC` A19: a project's Close, or the worker's Stop, while its move waits proves
    /// that move's run and makes the move once; everything else the call ended keeps its own
    /// answer. An execution an earlier host never saw end is not proven by that run: the answer
    /// says that not everything is gone, and that execution stays blocked, with no guard here.
    /// Seeded: the earlier host's unproven stop of a terminal the call always looks at (the
    /// Chief's own for a Close, the worker's own for its Stop), as that host leaves it. Observed:
    /// the waiting move's real run, ended and proven by the call.
    #[tokio::test]
    async fn a_proven_waiting_move_leaves_an_unrelated_unresolved_stop_unconfirmed_seeded() {
        for close in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let earlier = file_worker(tmp.path());
            let b = backup(&earlier);
            let (project, owner, seat, key) = (earlier.project.clone(), earlier.owner, earlier.seat, earlier.key);
            let unresolved = if close { coordinators(&earlier)[0] } else { seat };
            let run = cf_ledger::StopRun {
                member_id: unresolved,
                task_id: None,
                pane_id: "earlier".into(),
                run_gen: 1,
                host_open: earlier.rt.board.ledger().host_open(),
            };
            earlier.rt.board.ledger().protect_stop(&run).unwrap();
            drop(earlier);
            let mut e = Ends::new(MemberRole::Worker);
            e.rt = file_runtime(tmp.path()).0;
            Arc::get_mut(&mut e.rt).unwrap().harnesses.insert("stand", e.stand.clone());
            (e.project, e.owner, e.seat, e.key) = (project, owner, seat, key);
            e.rt.set_paused(e.project.id, false);
            let ledger = e.rt.board.ledger();
            let task = key.task.unwrap();
            let held = PaneKey::own(unresolved);
            let unguarded = || e.rt.slots().get(&held).is_none_or(|slot| slot.stop_guard.is_none());
            assert!(ledger.stop_unproven(unresolved, None).unwrap() && e.rt.start_blocked(held).is_some());
            assert!(unguarded());
            let pane = e.pane(key);
            let (_, protection) = waiting_for(&e, &pane);
            let all_ended = if close {
                match e.call(BoardCall::ProjectClose).unwrap() {
                    BoardReply::ProjectClosed { all_ended, .. } => all_ended,
                    reply => panic!("{reply:?}"),
                }
            } else {
                e.stop()
            };
            assert!(!all_ended, "{close}");
            // The waiting move's own run: ended, proven on its protection, and the move made once.
            pane.assert_ended();
            assert_eq!(assignee(&e), Some(b.id), "{close}");
            assert!(ledger.pending_handoff_get(task).unwrap().is_none());
            let proof = ledger.latest_stop(seat, Some(task)).unwrap().unwrap();
            assert!(proof.id == protection.id && proof.proven_at_ms.is_some());
            assert!(e.rt.start_blocked(key).is_none());
            assert_eq!(moved_notes(&e), 1);
            // The earlier execution is no better known than before: blocked still, unguarded.
            assert_eq!(ledger.latest_stop(unresolved, None).unwrap().unwrap().run, run);
            assert!(ledger.stop_unproven(unresolved, None).unwrap() && e.rt.start_blocked(held).is_some());
            assert!(unguarded());
            if close {
                assert!(e.rt.is_paused(e.project.id));
                e.passes();
                assert!(e.launches().is_empty());
            } else {
                assert!(e.member().stopped);
            }
        }
    }

    /// `QM-05`, `SPEC:346–352`: a held task whose stop was proven moves on the person's new,
    /// explicit request, once, joining that proof; and a second request has nothing to move.
    /// Observed: a real automatic stop, its commit interrupted by a pause and resume.
    #[tokio::test]
    async fn a_held_task_with_a_proven_stop_moves_on_an_explicit_request_once_observed() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let pane = e.pane(e.key);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        e.queue(e.key, "pending");
        let (ready, waiting) = std::sync::mpsc::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let (e, pane) = (&e, &pane);
        std::thread::scope(|scope| {
            scope.spawn(move || {
                teardown::with_delayed_result(ready, resume, || {
                    let seq = e.live(pane.key, |live| {
                        live.telling.status(1, Some(ProgramState::Error));
                        live.error_seq
                    });
                    let quota = (Some(quota_at(NOW, Some(NOW + 1_000))), None);
                    e.rt.error_stood(pane.key, &pane.id, seq, None, quota);
                })
            });
            waiting.recv_timeout(PATIENCE).unwrap();
            e.rt.set_paused(e.project.id, true);
            e.rt.set_paused(e.project.id, false);
            release.send(()).unwrap();
        });
        pane.assert_ended();
        assert_eq!(
            ledger.task_refusal(task).unwrap().unwrap().coverage,
            RefusalCoverage::Held(HeldWhy::MoveNotCommitted)
        );
        let proven = ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap();
        assert!(proven.proven_at_ms.is_some());
        e.passes();
        assert!(e.launches().is_empty());
        assert_eq!(outcomes(e.call(use_backup(true))), [("reserve".to_owned(), Moved, None)]);
        assert_eq!(assignee(e), Some(b.id));
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        assert_eq!(ledger.task_refusal(task).unwrap().unwrap().coverage, RefusalCoverage::Moved(Party::Person));
        assert_eq!(ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap().run, proven.run);
        assert!(outcomes(e.call(use_backup(true))).is_empty());
        assert_eq!(moved_notes(e), 1);
    }

    /// `QM-12` pair 9, `QM-A28`, `QM-A33`: the host closes while an automatic move's stop is under
    /// way, its commit kept back by a pause or, separately, by the person's Stop, and the next host
    /// opens the same store. Until one explicit recovery, nothing moves or starts the task there.
    /// With the end proven before the close, the person's Start starts it once on its worker.
    /// That later run takes the first run's numeric generation, and is a run of its own: its stop,
    /// not confirmed, stays blocked, with no old proof to release it, until its own end is seen
    /// and one move makes it. Without the proof, the move stays blocked and Start is refused. A
    /// fresh task of the worker's starts once under the same numeric generation, and its own
    /// proven stop proves nothing of the first run. Observed: the first stop's real end, then each
    /// real launch and stop of the next host. Injected: each missing proof, the result of a real
    /// stop whose child was reaped.
    #[tokio::test]
    async fn qm12_pair9_a_close_during_an_automatic_moves_stop_leaves_one_explicit_recovery_to_the_next_host() {
        for (stop, proven) in [(false, true), (true, true), (false, false), (true, false)] {
            let case = format!("Stop {stop}, proven {proven}");
            let tmp = tempfile::tempdir().unwrap();
            let e = file_worker(tmp.path());
            let b = backup(&e);
            let task = e.key.task.unwrap();
            let (seat, key, project, ids) = (e.seat, e.key, e.project.clone(), coordinators(&e));
            let pane = e.pane(e.key);
            e.queue(e.key, "pending");
            if !proven {
                teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
            }
            let (ready, waiting) = std::sync::mpsc::channel();
            let (release, resume) = std::sync::mpsc::channel();
            let (first_host, first_pane) = (&e, &pane);
            std::thread::scope(|scope| {
                scope.spawn(move || {
                    teardown::with_delayed_result(ready, resume, || {
                        let seq = first_host.live(first_pane.key, |live| {
                            live.telling.status(1, Some(ProgramState::Error));
                            live.error_seq
                        });
                        let quota = (Some(quota_at(NOW, Some(NOW + 1_000))), None);
                        first_host.rt.error_stood(first_pane.key, &first_pane.id, seq, None, quota);
                    })
                });
                waiting.recv_timeout(PATIENCE).unwrap();
                let ledger = first_host.rt.board.ledger();
                assert!(ledger.stop_unproven(seat, Some(task)).unwrap(), "{case}");
                assert_eq!(ledger.task_refusal(task).unwrap().unwrap().coverage, RefusalCoverage::Moving, "{case}");
                if stop {
                    assert!(!first_host.stop(), "{case}");
                } else {
                    first_host.rt.set_paused(project.id, true);
                }
                // The person's Close of the app: it begins while the stop is under way.
                first_host.rt.closing();
                release.send(()).unwrap();
            });
            pane.assert_ended();
            e.rt.panes.kill_all();
            e.rt.closed();
            let ledger = e.rt.board.ledger();
            let first = ledger.latest_stop(seat, Some(task)).unwrap().unwrap();
            assert_eq!((first.run.pane_id.as_str(), first.run.run_gen), (pane.id.as_str(), pane.run_gen), "{case}");
            assert_eq!(first.proven_at_ms.is_some(), proven, "{case}");
            let (coverage, stage) =
                (ledger.task_refusal(task).unwrap().unwrap().coverage, ledger.pending_handoff_get(task).unwrap());
            if proven {
                assert_eq!(coverage, RefusalCoverage::Held(HeldWhy::MoveNotCommitted), "{case}");
                assert!(stage.is_none(), "{case}");
            } else {
                assert_eq!(coverage, RefusalCoverage::Blocked, "{case}");
                assert!(stage.as_ref().is_some_and(|stage| stage.blocked && !stage.after_turn), "{case}");
            }
            assert_eq!((assignee(&e), e.member().stopped), (Some(seat), stop), "{case}");
            assert!(e.launches().is_empty(), "{case}");
            assert!(e.rt.unconfirmed_ends.lock().unwrap().is_empty(), "{case}: the injection was used");
            drop(e);

            let (rt, stand) = reopened(tmp.path(), ids);
            let ledger = rt.board.ledger();
            assert_ne!(ledger.host_open(), first.run.host_open, "{case}");
            let call = |call: BoardCall| rt.handle(None, Some("p"), None, None, call);
            let start = || call(BoardCall::MemberStart { name: "seat".to_owned() });
            let passes = || (0..4).for_each(|_| rt.deliver());
            let told = || ledger.unread_for_member(ids[1]).unwrap().len();
            let notes = told();
            rt.deliver();
            call(BoardCall::ProjectResume).unwrap();
            passes();
            // Nothing moves or starts it before an explicit recovery, nor tells anyone again.
            assert_eq!(stand.launch_count(), 0, "{case}");
            assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(seat), "{case}");
            assert_eq!(ledger.pending_handoff_get(task).unwrap(), stage, "{case}");
            assert_eq!(ledger.latest_stop(seat, Some(task)).unwrap().unwrap(), first, "{case}");
            assert!(rt.next_unread(key).is_some(), "{case}");
            assert_eq!(told(), notes, "{case}");
            let moved = if proven {
                // The one explicit recovery: the person's Start (Try again) starts it once.
                assert!(matches!(start(), Ok(BoardReply::MemberStarted { failed: None, .. })), "{case}");
                passes();
                assert_eq!(stand.launch_count(), 1, "{case}");
                let (again, run_gen) = {
                    let slots = rt.slots();
                    let live = slots[&key].live.as_ref().unwrap();
                    (live.pane_id.clone(), live.run_gen().unwrap())
                };
                assert_eq!(run_gen, first.run.run_gen, "{case}: the same number, a later run");
                assert_ne!(again, first.run.pane_id, "{case}");
                // Its own stop, not confirmed: no old proof releases it.
                let handle = rt.panes.get(&again).unwrap();
                teardown::inject_unconfirmed(&rt, &again, run_gen);
                assert_eq!(outcomes(call(use_backup(true))), [blocked_reply()], "{case}");
                let later = ledger.latest_stop(seat, Some(task)).unwrap().unwrap();
                assert!(later.id != first.id && later.proven_at_ms.is_none(), "{case}");
                assert_eq!((later.run.run_gen, later.run.host_open), (run_gen, ledger.host_open()), "{case}");
                assert!(ledger.stop_unproven(seat, Some(task)).unwrap() && rt.start_blocked(key).is_some(), "{case}");
                assert_eq!(outcomes(call(use_backup(true))), [blocked_reply()], "{case}");
                passes();
                assert_eq!((stand.launch_count(), ledger.task(task).unwrap().unwrap().assignee), (1, Some(seat)));
                // Its own end, seen: the next request makes the move, once.
                rt.seen_ended(&again);
                assert!(rt.end_leftovers(&handle), "{case}");
                assert!(rt.start_blocked(key).is_none(), "{case}");
                assert_eq!(outcomes(call(use_backup(true))), [("reserve".to_owned(), Moved, None)], "{case}");
                task
            } else {
                // None without: the move stays blocked and the Start is refused.
                assert_eq!(outcomes(call(use_backup(true))), [blocked_reply()], "{case}");
                assert!(start().is_err(), "{case}");
                passes();
                assert_eq!(stand.launch_count(), 0, "{case}");
                assert_eq!(ledger.pending_handoff_get(task).unwrap(), stage, "{case}");
                // A fresh task of the worker's starts once, under the first run's number.
                rt.board.task_cancel(&Caller::Person, &project, task, None).unwrap();
                let fresh = rt.board.task_new_given(&Caller::Person, &project, "Fresh", "Do it.", "seat").unwrap();
                let fresh_key = PaneKey { member: seat, task: Some(fresh.id) };
                if stop {
                    passes();
                    assert_eq!(stand.launch_count(), 0, "{case}");
                    assert!(matches!(start(), Ok(BoardReply::MemberStarted { failed: None, .. })), "{case}");
                }
                passes();
                assert_eq!(stand.launch_count(), 1, "{case}");
                let run_gen = rt.slots()[&fresh_key].live.as_ref().unwrap().run_gen().unwrap();
                assert_eq!(run_gen, first.run.run_gen, "{case}: the same number, a later run");
                // Its own stop, proven, moves it; the first run's stays unproven.
                assert_eq!(outcomes(call(use_backup(true))), [("reserve".to_owned(), Moved, None)], "{case}");
                let fresh_stop = ledger.latest_stop(seat, Some(fresh.id)).unwrap().unwrap();
                assert!(fresh_stop.proven_at_ms.is_some() && fresh_stop.run.run_gen == run_gen, "{case}");
                assert_eq!(ledger.stop_protection(&first.run).unwrap().unwrap().proven_at_ms, None, "{case}");
                assert!(ledger.stop_unproven(seat, Some(task)).unwrap() && rt.start_blocked(key).is_some(), "{case}");
                fresh.id
            };
            passes();
            // The backup's one start of the task it was given; the worker runs nothing.
            assert_eq!(ledger.task(moved).unwrap().unwrap().assignee, Some(b.id), "{case}");
            assert_eq!(stand.launch_count(), 2, "{case}");
            let backups = PaneKey { member: b.id, task: Some(moved) };
            assert!(rt.slots().get(&backups).is_some_and(|slot| slot.live.is_some()), "{case}");
            let worker_runs = rt.slots().iter().any(|(k, slot)| k.member == seat && slot.live.is_some());
            assert!(!worker_runs, "{case}");
            assert!(outcomes(call(use_backup(true))).is_empty(), "{case}");
            assert!(rt.unconfirmed_ends.lock().unwrap().is_empty(), "{case}: the injection was used");
            close_host(&rt);
            assert!(rt.panes.list().is_empty(), "{case}");
        }
    }

    /// `QM-A15`: "After turn" of a named task, asked by the Chief and, separately, by the Lead that
    /// gave it. The request waits as the asker's, shown as the terminal's `moving_to`, and the run
    /// goes on. It is made at rest, once; or, separately, kept across the host's orderly close, as
    /// the asker's still, and made by the next host's first pass on the same store. The Lead, the
    /// task's coordinator, is told once, only when it is made, whoever asked: a reply to "After
    /// turn" says only that it waits (`SPEC` 474). The Chief is told nothing. The named task stays
    /// with the backup: no later pass gives it back to the worker it was named to, nor starts it
    /// there. Observed: a real run, ended by the board's stop at rest or by the host's own close.
    #[tokio::test]
    async fn qm12_a15_a_named_tasks_after_turn_move_by_the_chief_or_its_lead_is_made_once_observed() {
        for (by_chief, restart) in [(true, false), (false, false), (true, true), (false, true)] {
            let case = format!("by the Chief {by_chief}, across a restart {restart}");
            let tmp = tempfile::tempdir().unwrap();
            let e = file_worker(tmp.path());
            let b = backup(&e);
            let task = e.key.task.unwrap();
            let (seat, key, project, ids) = (e.seat, e.key, e.project.id, coordinators(&e));
            // Named: given to @seat by name, by its Lead.
            e.rt.board.ledger().task_set_route(task, None).unwrap();
            let asker = e.rt.board.ledger().member(if by_chief { ids[0] } else { e.owner }).unwrap().unwrap();
            let pane = e.pane(e.key);
            busy(&e, &pane, true);
            let by = Caller::Member(asker.clone());
            let reply = e.rt.member_to_backup_call(&by, &e.project, "seat", false, &mut None, &mut None);
            assert_eq!(outcomes(reply), [("seat".to_owned(), AfterTurn, None)], "{case}");
            let (waiting, protection) = bound(&e, &pane);
            let asked = (waiting.task_id, waiting.to_member, waiting.asked_by);
            assert_eq!(asked, (task, b.id, Party::Member(asker.id)), "{case}");
            assert_eq!(moving_to(&e).as_deref(), Some("reserve"), "{case}");
            e.passes();
            pane.assert_runs();
            assert_eq!(bound(&e, &pane), (waiting.clone(), protection.clone()), "{case}");
            assert_eq!(moving_to(&e).as_deref(), Some("reserve"), "{case}");
            assert_eq!((assignee(&e), moved_notes(&e)), (Some(seat), 0), "{case}");
            let (rt, stand, _first_host) = if restart {
                close_host(&e.rt);
                pane.assert_ended();
                assert_eq!(e.rt.board.ledger().pending_handoff_get(task).unwrap().unwrap(), waiting, "{case}");
                assert!(e.launches().is_empty(), "{case}");
                drop(e);
                let (rt, stand) = reopened(tmp.path(), ids);
                // Kept across the restart as the asker's, until the next host's first pass.
                assert_eq!(rt.board.ledger().pending_handoff_get(task).unwrap().unwrap(), waiting, "{case}");
                rt.deliver();
                rt.handle(None, Some("p"), None, None, BoardCall::ProjectResume).unwrap();
                (rt, stand, None)
            } else {
                busy(&e, &pane, false);
                e.passes();
                pane.assert_ended();
                (e.rt.clone(), e.stand.clone(), Some(e))
            };
            let ledger = rt.board.ledger();
            assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(b.id), "{case}");
            assert!(ledger.pending_handoff_get(task).unwrap().is_none(), "{case}");
            let proof = ledger.latest_stop(seat, Some(task)).unwrap().unwrap();
            assert!(proof.id == protection.id && proof.proven_at_ms.is_some(), "{case}");
            (0..4).for_each(|_| rt.deliver());
            // No bounce: the named task stays with the backup, which runs it; the worker never does.
            assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(b.id), "{case}");
            assert!(rt.slots().get(&key).is_none_or(|slot| slot.live.is_none()), "{case}");
            assert_eq!(stand.launch_count(), 1, "{case}");
            let backups = PaneKey { member: b.id, task: Some(task) };
            assert!(rt.slots().get(&backups).is_some_and(|slot| slot.live.is_some()), "{case}");
            let now = rt.handle(None, Some("p"), None, None, use_backup(true));
            assert!(outcomes(now).is_empty(), "{case}");
            let moved = |to: i64| {
                let unread = ledger.unread_for_member(to).unwrap();
                unread.iter().filter(|m| m.task_id == Some(task) && m.body.contains(" is moved to @reserve")).count()
            };
            assert_eq!((moved(ids[1]), moved(ids[0])), (1, 0), "{case}");
            let person = ledger.unread_for_person(project).unwrap();
            assert!(person.iter().all(|m| !m.body.contains(" is moved to @")), "{case}: {person:?}");
            if restart {
                close_host(&rt);
            }
        }
    }

    /// `QM-A31` (host): a store holding the rows the QM-11 upgrade keeps, run as it opens, paused
    /// and resumed, and, separately, opened by the next host. The first pass gives @w1 the first
    /// of its line and starts it, once; the second waits behind it. @w5, @w6 and @w7 keep their
    /// holds and start nothing. Stopped @w8, with an old row and its own line, starts nothing until
    /// the person's Start, which starts its task once. While paused nothing starts, and the
    /// person's resume adds no move, hold or note. Seeded: the rows as the upgrade leaves them
    /// (the upgrade itself: `L` `quota_holds_legacy_*`), the stopped mark and the lined tasks.
    /// Observed: the passes, the calls and each real launch.
    #[tokio::test]
    async fn qm12_a31_old_rows_let_lined_work_start_once_while_holds_stops_and_pauses_still_hold_observed() {
        const HOUR: u64 = 60 * 60 * 1000;
        for run in ["open", "paused", "reopened"] {
            let tmp = tempfile::tempdir().unwrap();
            let e = file_worker(tmp.path());
            let (project, ids) = (e.project.clone(), coordinators(&e));
            // Only the members below have work.
            e.rt.board.task_cancel(&Caller::Person, &project, e.key.task.unwrap(), None).unwrap();
            let worker = |name: &str| member_on(&e.rt, &project, name, MemberRole::Worker, "stand", None, None).id;
            let [w1, w5, w6, w7, w8] = ["w1", "w5", "w6", "w7", "w8"].map(worker);
            let until = e.rt.board.now() + 40 * HOUR;
            let history = [(w1, "its quota ran out, and resets in about 40 h 0 min"), (w8, "account out of credit")];
            let holding = [
                (w5, "model unavailable or moved"),
                (w6, "repeated harness errors"),
                (w7, "Fable limit reached · routing pause 60 min"),
            ];
            let seeded = e.rt.board.ledger();
            for (member, reason) in history.iter().chain(&holding) {
                seeded.member_cooldown_set(*member, until, reason).unwrap();
            }
            seeded.member_set_stopped(w8, true).unwrap();
            let lined = |member: i64, title: &str| {
                let task = seeded.task_add(project.id, title, "Do it.", 1).unwrap();
                seeded.task_set_given_by(task.id, Some(e.owner)).unwrap();
                seeded.task_set_assignee(task.id, Some(member), 1).unwrap();
                seeded.task_set_state(task.id, cf_proto::TaskState::Lined, 1).unwrap();
                task.id
            };
            let (first, second) = (lined(w1, "First"), lined(w1, "Second"));
            let waits = [w5, w6, w7].map(|member| (member, lined(member, "Waits")));
            let stopped = lined(w8, "Stopped");
            let (rt, stand, _first_host) = if run == "reopened" {
                close_host(&e.rt);
                drop(e);
                let (rt, stand) = reopened(tmp.path(), ids);
                (rt, stand, None)
            } else {
                (e.rt.clone(), e.stand.clone(), Some(e))
            };
            let ledger = rt.board.ledger();
            let call = |call: BoardCall| rt.handle(None, Some("p"), None, None, call);
            let passes = || (0..4).for_each(|_| rt.deliver());
            let members = [w1, w5, w6, w7, w8];
            let all = [first, second, stopped, waits[0].1, waits[1].1, waits[2].1];
            // No move, hold or note: the rows as seeded, no fact, no stage, nothing new to read.
            let kept = || {
                let rows: Vec<_> =
                    members.map(|m| ledger.member_cooldown_raw(m).unwrap().map(|r| (r.until_ms, r.reason))).into();
                let facts: usize = members.iter().map(|&m| ledger.member_refusals(m).unwrap().len()).sum();
                let stages = all.iter().filter(|&&t| ledger.pending_handoff_get(t).unwrap().is_some()).count();
                let notes = ids.map(|m| ledger.unread_for_member(m).unwrap().len());
                (rows, facts, stages, notes, ledger.unread_for_person(project.id).unwrap().len())
            };
            let before = kept();
            assert_eq!((before.1, before.2), (0, 0), "{run}");
            let running = || {
                let slots = rt.slots();
                let mut keys: Vec<_> = slots
                    .iter()
                    .filter(|(key, slot)| key.task.is_some() && slot.live.is_some())
                    .map(|(key, _)| (key.member, key.task))
                    .collect();
                keys.sort_unstable();
                keys
            };
            if run != "open" {
                if run == "paused" {
                    rt.set_paused(project.id, true);
                }
                assert!(rt.is_paused(project.id), "{run}");
                passes();
                assert_eq!((stand.launch_count(), running()), (0, Vec::new()), "{run}");
                assert_eq!(kept(), before, "{run}");
                call(BoardCall::ProjectResume).unwrap();
                assert_eq!(kept(), before, "{run}: the resume adds no move, hold or note");
            }
            passes();
            assert_eq!(running(), [(w1, Some(first))], "{run}");
            assert_eq!(stand.launch_count(), 1, "{run}");
            let state = |task: i64| ledger.task(task).unwrap().map(|t| (t.state, t.assignee)).unwrap();
            assert_eq!(state(second), (cf_proto::TaskState::Lined, Some(w1)), "{run}");
            assert_eq!(state(stopped), (cf_proto::TaskState::Lined, Some(w8)), "{run}");
            for (member, task) in waits {
                assert_eq!(state(task), (cf_proto::TaskState::Lined, Some(member)), "{run}");
                let hold = ledger.member_cooldown_active(member, rt.board.now()).unwrap();
                assert_eq!(hold.map(|hold| hold.until_ms), Some(until), "{run}");
            }
            for (member, _) in history {
                assert_eq!(ledger.member_cooldown_active(member, rt.board.now()).unwrap(), None, "{run}");
            }
            assert_eq!(kept(), before, "{run}");
            passes();
            assert_eq!(stand.launch_count(), 1, "{run}: no second start");
            // @w8 waits for the person's Start, which starts its own task once.
            let reply = call(BoardCall::MemberStart { name: "w8".to_owned() }).unwrap();
            assert!(matches!(reply, BoardReply::MemberStarted { failed: None, .. }), "{run}: {reply:?}");
            passes();
            assert_eq!(running(), [(w1, Some(first)), (w8, Some(stopped))], "{run}");
            assert_eq!(stand.launch_count(), 2, "{run}");
            passes();
            assert_eq!(stand.launch_count(), 2, "{run}: no second start");
            let after = kept();
            assert_eq!((after.1, after.2, after.3, after.4), (0, 0, before.3, before.4), "{run}");
            close_host(&rt);
        }
    }

    /// `QM-05`: a move "Now" whose stop's proof is late waits for it with the board's turn free:
    /// staged under its own protection, the grant revoked, nothing started, and a second request
    /// meanwhile does not stop it again. The proof, once it comes, moves the task once. Observed:
    /// a real stop whose real positive result is held back, never changed.
    #[tokio::test]
    async fn a_late_proof_is_waited_for_and_the_terminal_is_never_stopped_twice_observed() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let pane = e.pane(e.key);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        e.queue(e.key, "pending");
        let (ready, waiting) = std::sync::mpsc::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let (e, pane) = (&e, &pane);
        let first = std::thread::scope(|scope| {
            let first = scope.spawn(move || {
                let mut reply = None;
                teardown::with_delayed_result(ready, resume, || reply = Some(e.call(use_backup(true))));
                reply.unwrap()
            });
            waiting.recv_timeout(PATIENCE).unwrap();
            assert!(e.rt.turn.try_lock().is_ok());
            let staged = ledger.pending_handoff_get(task).unwrap().unwrap();
            assert!(!staged.after_turn && !staged.blocked && staged.protection_id.is_some());
            assert_eq!(staged.asked_by, Party::Person);
            assert!(ledger.stop_unproven(e.seat, e.key.task).unwrap());
            assert!(ledger.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_some());
            let why = Some("its terminal's stop is already under way".to_owned());
            assert_eq!(outcomes(e.call(use_backup(true))), [("seat".to_owned(), NotEligible, why)]);
            e.rt.deliver();
            assert_eq!(assignee(e), Some(e.seat));
            assert!(e.launches().is_empty());
            release.send(()).unwrap();
            first.join().unwrap()
        });
        assert_eq!(outcomes(first), [("reserve".to_owned(), Moved, None)]);
        pane.assert_ended();
        assert_eq!(assignee(e), Some(b.id));
        let stop = ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap();
        assert_eq!(stop.run.run_gen, pane.run_gen);
        assert!(stop.proven_at_ms.is_some());
        assert_eq!(moved_notes(e), 1);
    }

    /// `QM-05`: a move whose stop is not confirmed is blocked; asked again it is blocked still,
    /// with no second stop. Once a later look proves the end, passes still move and start
    /// nothing, unread or not; the person's one new request then moves it, once. Injected: the
    /// real stop's result is reported as not confirmed.
    #[tokio::test]
    async fn a_blocked_manual_move_waits_for_proof_and_one_explicit_request_injected() {
        let e = Ends::new(MemberRole::Worker);
        let b = backup(&e);
        let pane = e.pane(e.key);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        e.queue(e.key, "pending");
        teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        let blocked = ("seat".to_owned(), Blocked, Some("its terminal could not be confirmed stopped".to_owned()));
        assert_eq!(outcomes(e.call(use_backup(true))), std::slice::from_ref(&blocked));
        pane.assert_ended();
        let stage = ledger.pending_handoff_get(task).unwrap().unwrap();
        assert!(stage.blocked && !stage.after_turn);
        let stop = ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap();
        assert_eq!(outcomes(e.call(use_backup(true))), std::slice::from_ref(&blocked));
        assert_eq!(outcomes(e.call(use_backup(false))), [blocked]);
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), stage);
        assert_eq!(ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap(), stop);
        e.rt.seen_ended(&pane.id);
        assert!(e.rt.end_leftovers(&pane.handle));
        assert!(e.rt.start_blocked(e.key).is_none());
        e.passes();
        assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap(), stage);
        assert_eq!(assignee(&e), Some(e.seat));
        assert!(e.launches().is_empty());
        assert_eq!(outcomes(e.call(use_backup(true))), [("reserve".to_owned(), Moved, None)]);
        assert_eq!(assignee(&e), Some(b.id));
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        assert!(outcomes(e.call(use_backup(true))).is_empty());
    }

    /// `QM-05`: a manual move left blocked by an unconfirmed end stays blocked across a reopen:
    /// nothing starts there with unread waiting, and a new request is blocked, writing nothing.
    /// Seeded: the blocked stage and its unproven protection are written as the move leaves them.
    #[tokio::test]
    async fn a_blocked_manual_move_starts_nothing_after_a_reopen_seeded() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, _) = file_runtime(tmp.path());
        let p = project_with_chief(&rt, tmp.path(), "p");
        let member = member_on(&rt, &p, "seat", MemberRole::Worker, "mock", None, None);
        let b = member_on(&rt, &p, "reserve", MemberRole::Worker, "mock", None, Some(member.id));
        let key = routed_task_on(&rt, &p, &member);
        let task = key.task.unwrap();
        let ledger = rt.board.ledger();
        let run = cf_ledger::StopRun {
            member_id: member.id,
            task_id: key.task,
            pane_id: "fixture".into(),
            run_gen: 1,
            host_open: ledger.host_open(),
        };
        let request = cf_ledger::HandoffRequest {
            task_id: task,
            from_member: member.id,
            to_member: b.id,
            why: "switched to backup by the user",
            asked_by: Party::Person,
            run: cf_ledger::HandoffRun::Begin(&run),
            reservation: None,
        };
        let stage = ledger.pending_handoff_stage(request, None, None, NOW).unwrap();
        ledger.pending_handoff_finish(task, stage, cf_ledger::HandoffOutcome::Blocked, None, NOW).unwrap();
        rt.board.say_about(&Caller::Person, &p, "seat", "unread", key.task).unwrap();
        drop(rt);
        let (rt, _) = file_runtime(tmp.path());
        rt.set_paused(p.id, false);
        let ledger = rt.board.ledger();
        let before = ledger.pending_handoff_get(task).unwrap();
        rt.deliver();
        assert!(rt.panes.list().is_empty());
        assert!(rt.next_unread(key).is_some());
        let call = BoardCall::MemberToBackup { name: "seat".to_owned(), now: true };
        let blocked = ("seat".to_owned(), Blocked, Some("its terminal could not be confirmed stopped".to_owned()));
        assert_eq!(outcomes(rt.handle(None, Some("p"), None, None, call)), [blocked]);
        assert_eq!(ledger.pending_handoff_get(task).unwrap(), before);
        assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(member.id));
        rt.deliver();
        assert!(rt.panes.list().is_empty());
    }
}

/// `QM-06`, `QM-A20`: Try again (`MemberStart`) and a fresh message, written after the error, to a
/// terminal still live in it: a worker's rate error on its task, and a standing seat with no task,
/// held for its spent quota (Counsel) or in a rate error (Lead). Each is one protected retry: its
/// run taken under the board's turn, ended off it, its own end confirmed, and then one ordinary,
/// fresh launch. `observed`: real stops of real children, with their results as they came.
/// `injected`: the one unconfirmed stop result ([`teardown::inject_unconfirmed`]), or, after an
/// observed stop, a launch whose program is not installed ([`Ends::not_installed`]).
#[cfg(unix)]
mod qm06_live {
    use super::*;
    use cf_harness::record::Refused as R;
    use teardown::{inject_unconfirmed, ControlledPane, Ends};

    const UNCONFIRMED: &str = "its terminal did not confirm its stop";

    /// A worker's rate error, with its task; seats with none.
    const SUBJECTS: [(MemberRole, R); 3] =
        [(MemberRole::Worker, R::Rate), (MemberRole::Counsel, R::Usage), (MemberRole::Lead, R::Rate)];

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum By {
        /// The person's Try again or Start (`MemberStart`).
        Start,
        /// The person's new message to it (`Say`).
        Message,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Outcome {
        Started,
        Unconfirmed,
        LaunchFailed,
    }

    fn queued(e: &Ends) -> Vec<i64> {
        e.rt.board.ledger().unread_for_member(e.seat).unwrap().iter().map(|m| m.id).collect()
    }

    /// What its owner, the Chief and the person have been told.
    fn told(e: &Ends) -> [usize; 3] {
        let l = e.rt.board.ledger();
        let chief = l.chief(e.project.id).unwrap().unwrap().id;
        let to = |id| l.unread_for_member(id).unwrap().len();
        [to(e.owner), to(chief), l.unread_for_person(e.project.id).unwrap().len()]
    }

    /// `why` as `MemberStarted.failed` says it: of a task's terminal, with its task.
    fn named(e: &Ends, why: &str) -> String {
        match e.key.task {
            Some(task) => format!("{}'s terminal: {why}", cf_proto::board::task_label(task)),
            None => why.to_owned(),
        }
    }

    /// The error stands on `pane`, still live in it.
    fn refused(e: &Ends, pane: &ControlledPane, kind: R) {
        let seq = e.live(pane.key, |live| {
            live.telling.status(1, Some(ProgramState::Error));
            live.error_seq
        });
        let refused = if kind == R::Rate { refusal(R::Rate) } else { quota_at(NOW, Some(NOW + 1_000)) };
        e.rt.error_stood(pane.key, &pane.id, seq, None, (Some(refused), None));
    }

    /// Whoever writes to it: the person, or a Lead's Chief, by a seeded grant.
    fn writer(e: &Ends) -> Option<String> {
        let chief = e.rt.board.ledger().chief(e.project.id).unwrap().unwrap().id;
        (e.member().role == MemberRole::Lead).then(|| {
            let pass = format!("{GRANT_PREFIX}{chief}-{}", Uuid::new_v4());
            e.rt.board.ledger().run_grant_issue(&pass, chief, None, 1, NOW).unwrap();
            pass
        })
    }

    /// A new message to it, with an `op_id`: the same call again is its replay.
    fn say(e: &Ends, pass: Option<&str>) -> BoardReply {
        let task_id = e.key.task.map(cf_proto::board::task_label);
        let say = BoardCall::Say { to: "seat".into(), body: "carry on".into(), task_id };
        e.rt.handle(pass, Some("p"), None, Some("fresh"), say).unwrap()
    }

    /// One retry of `role`'s terminal in its `kind` error, `by` the person's Start or message,
    /// coming to `outcome`.
    async fn retry(role: MemberRole, kind: R, by: By, outcome: Outcome) {
        let case = format!("{role:?} {kind:?} {by:?} {outcome:?}");
        let e = Ends::new(role);
        let ledger = e.rt.board.ledger();
        let pane = e.pane(e.key);
        let mut ids = vec![e.queue(e.key, "one"), e.queue(e.key, "two")];
        refused(&e, &pane, kind);
        let fact = ledger.refusal(e.seat, None).unwrap();
        assert_eq!(fact.is_some(), kind != R::Rate, "{case}");
        if kind == R::Rate {
            assert!(ledger.member_refusals(e.seat).unwrap().is_empty(), "{case}");
            assert!(rest_of(&e.rt, &e.member()).is_none(), "{case}");
            assert_eq!(e.rt.error_streaks.count(e.seat), 0, "{case}");
        }
        let task = e.key.task.map(|id| ledger.task(id).unwrap().unwrap());
        let notes = told(&e);
        // What waited before the error, and the passes, neither end nor start anything.
        e.passes();
        pane.assert_runs();
        assert!(e.launches().is_empty(), "{case}");
        match outcome {
            Outcome::Started => {}
            Outcome::Unconfirmed => inject_unconfirmed(&e.rt, &pane.id, pane.run_gen),
            Outcome::LaunchFailed => e.not_installed(true),
        }
        let replied = match by {
            By::Start => Some(e.start().unwrap()),
            By::Message => {
                let pass = writer(&e);
                let said = say(&e, pass.as_deref());
                let BoardReply::Message { message, .. } = &said else { panic!("{case}: {said:?}") };
                ids.push(message.id.strip_prefix("m-").unwrap().parse().unwrap());
                e.passes();
                e.until(|e| {
                    e.slot(e.key, |s| {
                        s.start_error.is_some() || s.live.as_ref().is_some_and(|live| live.pane_id != pane.id)
                    })
                })
                .await;
                // Its replay is its own receipt again, and asks for nothing more.
                assert_eq!(say(&e, pass.as_deref()), said, "{case}");
                None
            }
        };
        // Ended for real in every case, its grant revoked as it was taken.
        pane.assert_ended();
        assert!(ledger.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_some(), "{case}");
        let error = e.slot(e.key, |s| s.start_error.clone());
        match outcome {
            Outcome::Started => {
                assert_eq!(replied, (by == By::Start).then_some(None), "{case}");
                assert_eq!(error, None, "{case}");
                let next = e.started(e.key);
                assert_ne!(next.run_gen, pane.run_gen, "{case}");
                assert!(ledger.run_grant_lookup(&next.pass).unwrap().unwrap().revoked_at_ms.is_none(), "{case}");
                let launches = e.launches();
                assert_eq!(launches.len(), 1, "{case}");
                assert_eq!(launches[0].takes_up, Some(e.conversation(e.key)), "{case}");
                e.passes();
                next.assert_runs();
            }
            Outcome::Unconfirmed => {
                assert_eq!(replied, (by == By::Start).then(|| Some(named(&e, UNCONFIRMED))), "{case}");
                assert_eq!(error.as_deref(), Some(UNCONFIRMED), "{case}");
                assert!(e.launches().is_empty(), "{case}");
                assert!(
                    e.slot(e.key, |s| s.live.is_none()
                        && s.stop_guard.as_ref().is_some_and(|g| g.state == StopState::EndUnconfirmed)),
                    "{case}"
                );
                // A newer message and later passes start nothing; Start is refused before it does anything.
                ids.push(e.queue(e.key, "later"));
                e.passes();
                let stopped = e.member().stopped;
                let refused = e.start().unwrap_err().to_string();
                assert!(refused.contains("could not be confirmed stopped"), "{case}: {refused}");
                assert_eq!(e.member().stopped, stopped, "{case}");
                assert_eq!(e.slot(e.key, |s| s.start_error.clone()).as_deref(), Some(UNCONFIRMED), "{case}");
                assert!(e.launches().is_empty(), "{case}");
            }
            Outcome::LaunchFailed => {
                let why = error.unwrap_or_else(|| panic!("{case}: no launch error"));
                assert!(why.contains("cf4-test-not-installed") && !why.contains("confirm"), "{case}: {why}");
                assert_eq!(replied, (by == By::Start).then(|| Some(named(&e, &why))), "{case}");
                assert_eq!(e.launches().len(), 1, "{case}");
                assert!(e.slot(e.key, |s| s.live.is_none() && s.stop_guard.is_none()), "{case}");
                // Not tried again by itself, not even once it could start.
                e.passes();
                e.not_installed(false);
                e.passes();
                assert_eq!(e.launches().len(), 1, "{case}");
            }
        }
        // Whatever is unread waits as it was, in its order, and nothing was said of the retry.
        assert_eq!(queued(&e), ids, "{case}");
        assert_eq!(told(&e), notes, "{case}");
        if let Some(task) = task {
            let now = ledger.task(task.id).unwrap().unwrap();
            assert_eq!((now.assignee, now.state), (task.assignee, task.state), "{case}");
            assert!(ledger.member_refusals(e.seat).unwrap().is_empty(), "{case}");
        }
        // Launch alone does not confirm the provider has recovered.
        assert_eq!(ledger.refusal(e.seat, None).unwrap(), fact, "{case}");
        if fact.is_some() && outcome == Outcome::Started {
            let next = e.started(e.key);
            e.rt.record_report(e.key, &next.id, Some((ProgramState::Working, None)));
            let end = e.rt.record_report(e.key, &next.id, Some((ProgramState::Done, None))).unwrap();
            e.rt.turn_ended_as_known(end, None, None, None);
            assert!(ledger.refusal(e.seat, None).unwrap().is_none(), "{case}");
        }
    }

    /// `QM-06`, `QM-05` (T-987): a worker's retry on a new message has taken its terminal in
    /// its rate error ([`BoardRuntime::take_seat_retry`]) and let the turn go; before the retry's
    /// first look at that run's end, the pane's own watcher proves it, lifts its guard and lets
    /// the pane go. That run's own proof is its end: the terminal starts once, with a new grant,
    /// on its conversation, and what waits is kept. Observed: the real stop, its result, the
    /// watcher's look and the start. Seeded: the ordering, by holding the taken run until after
    /// the watcher's look, as `waiting_seat` does off the turn.
    #[tokio::test]
    async fn a_retry_whose_run_its_watcher_proved_first_starts_once_observed() {
        let e = Ends::new(MemberRole::Worker);
        let ledger = e.rt.board.ledger();
        let pane = e.pane(e.key);
        let ids = vec![e.queue(e.key, "one"), e.queue(e.key, "two")];
        refused(&e, &pane, R::Rate);
        let member = e.member();
        let run = {
            let _turn = e.rt.turn.lock().unwrap();
            e.rt.take_seat_retry(&member, Some(e.key)).unwrap().unwrap()
        };
        assert!(e.rt.end_leftovers(&pane.handle));
        pane.assert_ended();
        let proof = ledger.latest_stop(e.seat, e.key.task).unwrap().unwrap();
        assert!(proof.proven_at_ms.is_some() && proof.run == run && e.rt.panes.get(&pane.id).is_none());
        assert!(e.slot(e.key, |s| s.stop_guard.is_none() && s.live.is_none()));
        e.rt.retry_taken_seat(&member, e.key, &run, None);
        assert_eq!(e.slot(e.key, |s| s.start_error.clone()), None);
        let next = e.started(e.key);
        assert_ne!(next.run_gen, pane.run_gen);
        let launches = e.launches();
        assert_eq!(launches.len(), 1);
        assert_eq!(launches[0].takes_up, Some(e.conversation(e.key)));
        e.passes();
        next.assert_runs();
        assert_eq!((e.launches().len(), queued(&e)), (1, ids));
    }

    async fn each(outcome: Outcome) {
        for by in [By::Start, By::Message] {
            for (role, kind) in SUBJECTS {
                retry(role, kind, by, outcome).await;
            }
        }
    }

    #[tokio::test]
    async fn qm_a20_live_retry_starts_once_observed() {
        each(Outcome::Started).await;
    }

    #[tokio::test]
    async fn qm_a20_live_retry_unconfirmed_stop_injected() {
        each(Outcome::Unconfirmed).await;
    }

    /// The stop observed, the launch that follows it injected to fail.
    #[tokio::test]
    async fn qm_a20_live_retry_failed_launch_injected() {
        each(Outcome::LaunchFailed).await;
    }

    /// `SPEC.md` Decisions #2: a Codex seat refused (`Rate`/`Usage`) with a standing `reminders`
    /// row clears that row when restarted by a fresh message (`retry_taken_seat`) and is told
    /// cleanly on the fresh run.
    #[tokio::test]
    async fn codex_seat_refused_with_standing_reminder_clears_row_and_is_told_on_fresh_message() {
        for (role, kind) in SUBJECTS {
            let case = format!("{role:?} {kind:?}");
            let e = Ends::new(role);
            e.stand.hands_in_by_command();
            let ledger = e.rt.board.ledger();
            let pane = e.pane(e.key);
            let old = e.queue(e.key, "before refusal");
            assert_eq!(
                ledger
                    .reminder_set(&cf_ledger::Reminder {
                        member_id: e.seat,
                        task_id: e.key.task,
                        head: old,
                        run_gen: pane.run_gen,
                        thread: "thread-before".into(),
                        sent_at_ms: NOW,
                    })
                    .unwrap(),
                cf_ledger::ReminderSet::Written
            );
            e.live(e.key, |live| live.telling.reminder_unresolved(true));
            refused(&e, &pane, kind);
            assert!(ledger.reminder_of(e.seat, e.key.task).unwrap().is_some(), "{case}: kept while refused");

            let pass = writer(&e);
            say(&e, pass.as_deref());
            e.passes();
            e.until(|e| e.slot(e.key, |s| s.live.as_ref().is_some_and(|live| live.pane_id != pane.id))).await;

            pane.assert_ended();
            assert_eq!(
                ledger.reminder_of(e.seat, e.key.task).unwrap(),
                None,
                "{case}: retry_taken_seat must clear standing reminder"
            );
            assert!(
                !e.live(e.key, |live| live.telling.reminder()),
                "{case}: restarted pane must not inherit ReminderUnresolved"
            );
            let head = e.rt.next_unread(e.key).expect("unread head");
            teardown::record_steps(&e.rt, e.key);
            for at in [1_000_000u64, 1_000_300] {
                e.rt.step_at(e.key, || UptimeMs(at));
            }
            assert_eq!(
                teardown::steps_in(&e.rt, e.key),
                [Step::TypeLine { upto: head }, Step::PressEnter],
                "{case}: restarted Codex seat must be told cleanly"
            );
        }
    }
}
