//! Confirmed member blocks, isolated rests and exact-run recovery.
use super::*;

#[tokio::test]
async fn unavailable_model_refusal_records_cooldown_shown_in_member_view_and_cleared_on_start() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));

    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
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

    let BoardReply::Board { board } = rt.handle(None, Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap()
    else {
        panic!("expected Board");
    };
    let view = board.members.iter().find(|m| m.name == "w1").unwrap();
    assert_eq!(
        view.availability,
        cf_proto::Availability::Resting { kind: cf_proto::LimitKind::Model, until_ms: until }
    );
    // "Try again now" (MemberStart) clears the cooldown immediately.
    rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "w1".to_owned() }).unwrap();
    let BoardReply::Board { board } = rt.handle(None, Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap()
    else {
        panic!("expected Board");
    };
    let view = board.members.iter().find(|m| m.name == "w1").unwrap();
    assert_eq!(view.availability, cf_proto::Availability::Available);
}

fn rest_of(rt: &BoardRuntime, member: &cf_ledger::Member) -> Option<(u64, String)> {
    rt.board.active_cooldown(member.id).unwrap().map(|c| (c.until_ms, c.reason))
}

/// A spent quota with its record's reset `resets_at_ms`, refused at `now`. Only the Unix-only
/// suites below use it.
#[cfg(unix)]
pub(super) fn quota_at(now: u64, resets_at_ms: Option<u64>) -> cf_harness::record::Refusal {
    cf_harness::record::Refusal { at_ms: Some(now), resets_at_ms, ..refusal(cf_harness::record::Refused::Usage) }
}

#[tokio::test]
async fn model_rest_never_shortens_a_longer_hold_or_applies_to_a_sibling() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = named_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let source = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None);
    let sibling = member_on(&rt, &p, "w2", MemberRole::Worker, "shared", None);
    let gone = Refused::of(&refusal(cf_harness::record::Refused::ModelUnavailable), NOW_EPOCH, QuotaScope::Bucket);
    rt.rest_member(source.id, gone.cooldown().unwrap());
    assert_eq!(rest_of(&rt, &source).map(|(until, _)| until), Some(NOW + MODEL_UNAVAILABLE_HOLD_MS));
    let long = NOW + 7 * MODEL_UNAVAILABLE_HOLD_MS;
    rt.board.record_cooldown(source.id, long, "longer").unwrap();
    rt.rest_member(source.id, gone.cooldown().unwrap());
    assert_eq!(rest_of(&rt, &source), Some((long, "longer".into())));
    assert_eq!(rest_of(&rt, &sibling), None);
    assert!(rt.board.ledger().member_blocks_in_project(p.id).unwrap().is_empty());
}

#[cfg(unix)]
mod runs {
    use super::*;
    use teardown::{ControlledPane, Ends};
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

    fn fail(e: &Ends, pane: &ControlledPane) {
        let seq = e.live(pane.key, |live| {
            live.telling.status(1, Some(ProgramState::Error));
            live.error_seq
        });
        e.rt.error_stood(pane.key, &pane.id, seq, None, (Some(quota_at(NOW, Some(NOW + 1_000))), None));
    }

    #[tokio::test]
    async fn qm_a28_no_effect_and_stale_done_observed() {
        for why in ["stopped", "paused", "closing", "new turn"] {
            let e = Ends::new(MemberRole::Counsel);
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
            assert!(ledger.member_block(e.seat).unwrap().is_none());
            assert!(ledger.switch_of(e.seat).unwrap().is_none());
            assert!(ledger.latest_stop(e.seat, None).unwrap().is_none());
            assert!(ledger.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_none());
            assert_eq!(queued(&e), before);
            assert!(ledger.unread_for_person(e.project.id).unwrap().is_empty());
            assert!(ledger.unread_for_member(ledger.chief(e.project.id).unwrap().unwrap().id).unwrap().is_empty());
        }
    }
    #[tokio::test]
    async fn named_continuation_observed() {
        let e = Ends::new(MemberRole::Worker);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let prev = ledger.task_add(e.project.id, "before", "prior", 1).unwrap();
        ledger.task_set_route(task, None).unwrap();
        ledger.task_set_continue_from(task, Some(prev.id)).unwrap();
        let pane = e.pane(e.key);
        fail(&e, &pane);
        let held = ledger.task(task).unwrap().unwrap();
        assert_eq!(held.assignee, Some(e.seat));
        pane.assert_ended();
        assert_eq!(held.continue_from_task_id, Some(prev.id));
        let fact = ledger.member_block(e.seat).unwrap().unwrap();
        assert_eq!(fact.task_id, Some(task));
        assert_eq!(fact.provider_reset_ms, Some(NOW + 1_000));
        assert_eq!(fact.at_ms, NOW);
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        assert!(ledger.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
        assert_eq!(fact.scheduled.unwrap().at_ms, NOW + 1_000);
        assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
    }

    #[tokio::test]
    async fn one_automatic_attempt_at_reset_for_each_role_and_none_after_another_refusal() {
        for role in [MemberRole::Chief, MemberRole::Counsel, MemberRole::Worker] {
            let clock = Arc::new(ManualClock::at(NOW));
            let e = Ends::by_clock(role, clock.clone());
            let ledger = e.rt.board.ledger();
            let pane = e.pane(e.key);
            fail(&e, &pane);
            let block = ledger.member_block(e.seat).unwrap().unwrap();
            assert_eq!(block.scheduled.unwrap().at_ms, NOW + 1000);
            assert!(ledger.unread_for_person(e.project.id).unwrap().is_empty());
            clock.advance(999);
            e.rt.run_due_retries();
            assert!(e.launches().is_empty());
            clock.advance(1);
            e.rt.run_due_retries();
            e.rt.run_due_retries();
            assert_eq!(e.launches().len(), 1);
            let next = e.started(e.key);
            e.rt.on_refusal(e.key, &next.id, &quota_at(NOW + 1001, Some(NOW + 2000)), |_| true);
            next.assert_ended();
            let failed = ledger.member_block(e.seat).unwrap().unwrap();
            assert_eq!(failed.incident, block.incident);
            assert!(failed.attempt.is_none() && failed.scheduled.is_none());
            // Automatic recovery alerts for Chief or a held task, never an idle Counsel.
            let expected = usize::from(role != MemberRole::Counsel);
            assert_eq!(ledger.unread_for_person(e.project.id).unwrap().len(), expected, "{role:?}");
            assert_eq!(failed.told, expected == 1);
            clock.advance(2000);
            e.rt.run_due_retries();
            assert_eq!(e.launches().len(), 1);
        }
    }

    #[tokio::test]
    async fn recovery_disabled_keeps_work_held_past_reset() {
        let clock = Arc::new(ManualClock::at(NOW));
        let e = Ends::by_clock(MemberRole::Worker, clock.clone());
        let pane = e.pane(e.key);
        let task = e.key.task.unwrap();
        let ledger = e.rt.board.ledger();
        ledger.project_auto_quota_recovery(e.project.id, false).unwrap();
        e.queue(e.key, "keep this unread");
        fail(&e, &pane);
        assert_eq!(ledger.member_block(e.seat).unwrap().unwrap().task_id, Some(task));
        pane.assert_ended();
        assert!(ledger.member_block(e.seat).unwrap().unwrap().told);
        assert!(ledger.task(task).unwrap().unwrap().told);
        clock.advance(2 * HOUR_MS);
        e.passes();
        assert!(ledger.task(task).unwrap().unwrap().told);
        assert!(e.launches().is_empty());
        assert_eq!(ledger.unread_for_member(e.owner).unwrap().len(), 1);
        assert_eq!(ledger.unread_for_member(e.seat).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn stale_paused_or_stopped_does_nothing() {
        for paused in [true, false] {
            let e = Ends::new(MemberRole::Worker);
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
            assert!(ledger.member_block(e.seat).unwrap().is_none());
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
            let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(inspect));
            release.send(()).unwrap();
            if let Err(failure) = checked {
                std::panic::resume_unwind(failure);
            }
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
            assert_eq!(ledger.member_block(e.seat).unwrap().unwrap().task_id, Some(task));
            assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
            assert!(ledger.member_block(e.seat).unwrap().unwrap().scheduled.is_some());
            e.rt.board.task_cancel(&Caller::Person, &e.project, task, None).unwrap();
            e.rt.forget_slot(e.key);
            let block = ledger.member_block(e.seat).unwrap().unwrap();
            assert!(block.task_id.is_none() && block.tasks.is_empty());
            assert!(e.rt.start_blocked(e.key).is_some());
        });
        assert!(e.rt.start_blocked(e.key).is_none());
        assert!(ledger.latest_stop(e.seat, e.key.task).unwrap().unwrap().proven_at_ms.is_some());
    }

    #[tokio::test]
    async fn rate_is_one_note_and_exit_is_not_a_second_failure_observed() {
        let e = Ends::new(MemberRole::Worker);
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
        assert!(ledger.member_block(e.seat).unwrap().is_none());
        assert_eq!(ledger.task(e.key.task.unwrap()).unwrap().unwrap().assignee, Some(e.seat));
        assert_eq!(ledger.unread_for_member(e.owner).unwrap().len(), 1);
        assert!(rest_of(&e.rt, &e.member()).is_none());
        assert_eq!(e.rt.error_streaks.count(e.seat), 0);
    }

    #[tokio::test]
    async fn missing_handle_is_neither_proof_nor_a_second_failure() {
        let e = Ends::new(MemberRole::Worker);
        let pane = e.pane(e.key);
        let ledger = e.rt.board.ledger();
        e.slot(e.key, |slot| slot.failed_starts = START_TRIES - 1);
        assert_eq!(e.rt.panes.kill_and_wait(&pane.id), Some(true));
        pane.assert_ended();
        fail(&e, &pane);
        e.rt.pane_ended(e.key, &pane.id);
        assert!(ledger.latest_stop(e.seat, e.key.task).unwrap().is_none());
        assert!(ledger.member_block(e.seat).unwrap().is_none());
        assert_eq!(ledger.task(e.key.task.unwrap()).unwrap().unwrap().assignee, Some(e.seat));
        assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
        assert!(rest_of(&e.rt, &e.member()).is_none());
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
    async fn qmfix_invalid_grant_cannot_become_ordinary_exit_observed() {
        for missing in [true, false] {
            let e = Ends::new(MemberRole::Worker);
            let pane = e.pane(e.key);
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
            assert!(ledger.member_block(e.seat).unwrap().is_none());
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
        assert!(ledger.member_block(e.seat).unwrap().is_none());
        assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
        fail(&e, &pane);
        pane.assert_ended();
        assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
        assert_eq!(ledger.member_block(e.seat).unwrap().unwrap().scheduled.unwrap().at_ms, NOW + 1000);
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
        assert!(ledger.member_block(e.seat).unwrap().is_none());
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
        // finish_block_stop clears the guard before quota_attention commits the notice.
        e.until(|e| {
            e.slot(key, |s| s.live.is_none() && s.stop_guard.is_none())
                && ledger.member_block(e.seat).unwrap().is_some_and(|block| block.told)
        })
        .await;
        assert_eq!(unread_ids(), before);
        e.passes();
        assert_eq!(unread_ids(), before);
        assert_eq!(ledger.run_grant_lookup(&pane.pass).unwrap(), Some(revoked));
        let facts = ledger.member_blocks_in_project(e.project.id).unwrap();
        let notes = ledger.unread_for_member(e.owner).unwrap();
        assert_eq!((facts.len(), notes.len(), e.launches().len()), (1, 0, 0));
        assert_eq!(facts[0].task_id, key.task);
        assert_eq!(facts[0].kind, cf_ledger::RefusalKind::Usage);
        assert!(facts[0].told && facts[0].scheduled.is_none());
        assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat));
        let person = ledger.unread_for_person(e.project.id).unwrap();
        assert_eq!(person.len(), 1);
        assert!(person[0].body.contains("@seat") && person[0].body.contains("Blocked"));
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
    async fn eof_credit_holds_after_original_tree_proof_observed() {
        let e = Ends::new(MemberRole::Worker);
        let spare = member_on(&e.rt, &e.project, "other", MemberRole::Worker, "stand", None);
        let pane = credit_at_exit(&e);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        e.until(|_| ledger.member_block(e.seat).unwrap().is_some_and(|block| block.told)).await;
        assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat));
        assert!(ledger.unread_for_member(spare.id).unwrap().is_empty());
        let fact = ledger.member_block(e.seat).unwrap().unwrap();
        assert_eq!(fact.kind, cf_ledger::RefusalKind::Credit);
        assert_eq!(fact.task_id, Some(task));
        let proof = ledger.latest_stop(e.seat, e.key.task).unwrap().unwrap();
        assert_eq!(proof.run.pane_id, pane.id);
        assert!(proof.proven_at_ms.is_some());
        assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
        assert_eq!(ledger.unread_for_person(e.project.id).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn eof_credit_unconfirmed_remains_blocked_injected() {
        let e = Ends::new(MemberRole::Worker);
        let pane = credit_at_exit(&e);
        teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        e.until(|_| ledger.member_block(e.seat).unwrap().is_some()).await;
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        assert!(ledger.stop_unproven(e.seat, e.key.task).unwrap());
        let block = ledger.member_block(e.seat).unwrap().unwrap();
        assert!(!e.rt.retry_eligible(&e.member(), &block).unwrap());
        assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat));
        let _ = e.start();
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
            assert!(ledger.member_block(e.seat).unwrap().is_none());
            assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn concurrent_refusals_bind_to_their_own_tasks_and_leave_a_healthy_sibling_running() {
        let e = Ends::new(MemberRole::Worker);
        let later = e.task();
        let healthy = e.task();
        let a = e.pane(e.key);
        let b = e.pane(later);
        let c = e.pane(healthy);
        let l = e.rt.board.ledger();
        let unread = e.queue(later, "keep this work");
        assert!(e.rt.on_refusal(later, &b.id, &quota_at(NOW + 1, None), |_| true));
        let first = l.member_block(e.seat).unwrap().unwrap();
        assert_eq!(first.task_id, later.task);
        fail(&e, &a);
        let both = l.member_block(e.seat).unwrap().unwrap();
        assert_eq!(both.incident, first.incident);
        assert_eq!(both.task_id, e.key.task);
        assert_eq!(
            both.tasks.iter().map(|t| t.task_id).collect::<Vec<_>>(),
            [e.key.task.unwrap(), later.task.unwrap()]
        );
        assert_eq!(both.at_ms, NOW + 1);
        assert!(l.unread_for_member(e.owner).unwrap().is_empty());
        assert_eq!(l.unread_for_person(e.project.id).unwrap().len(), 1);
        assert!(l.message(unread).unwrap().unwrap().read_at_ms.is_none());
        for pane in [&a, &b] {
            pane.assert_ended();
            assert!(l.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_some());
            assert!(l.latest_stop(e.seat, pane.key.task).unwrap().unwrap().proven_at_ms.is_some());
            assert!(l.pending_handoff_get(pane.key.task.unwrap()).unwrap().is_none());
        }
        c.assert_runs();
        assert!(l.run_grant_lookup(&c.pass).unwrap().unwrap().revoked_at_ms.is_none());
    }

    #[tokio::test]
    async fn a_counsel_block_has_no_task_and_preserves_every_unread_note() {
        let e = Ends::new(MemberRole::Counsel);
        let l = e.rt.board.ledger();
        let pane = e.pane(e.key);
        let before = [e.queue(e.key, "one"), e.queue(e.key, "two")];
        fail(&e, &pane);
        pane.assert_ended();
        let block = l.member_block(e.seat).unwrap().unwrap();
        assert_eq!(block.task_id, None);
        assert!(!block.told);
        assert_eq!(block.scheduled.unwrap().source, cf_ledger::RetrySource::Automatic);
        assert!(l.unread_for_person(e.project.id).unwrap().is_empty());
        assert!(l.latest_stop(e.seat, None).unwrap().unwrap().proven_at_ms.is_some());
        assert_eq!(queued(&e), before);
        let next = e.queue(e.key, "more context");
        e.passes();
        assert_eq!(queued(&e), [before[0], before[1], next]);
        assert!(e.launches().is_empty());
        assert_eq!(l.member_block(e.seat).unwrap(), Some(block));
    }

    /// Use the same claim and launch as manual dispatch. The status reports,
    /// bound inbox read, grant, stop and final evidence are the host's own.
    fn retry(e: &Ends) -> ControlledPane {
        let ledger = e.rt.board.ledger();
        let _turn = e.rt.turn.lock().unwrap();
        let block = ledger.member_block(e.seat).unwrap().unwrap();
        assert!(e.rt.retry_eligible(&e.member(), &block).unwrap());
        let attempt = ledger.member_retry_claim(block.key(), cf_ledger::RetryTrigger::Manual, NOW).unwrap();
        e.rt.launch_retry(attempt, None);
        let pane = e.started(e.key);
        assert_eq!(e.slot(e.key, |s| s.retry_attempt), Some(attempt));
        assert_eq!(ledger.member_block(e.seat).unwrap().unwrap().attempt, Some(attempt));
        pane
    }

    #[tokio::test]
    async fn idle_standing_seats_can_read_a_retry_nudge_and_recover() {
        for role in [MemberRole::Chief, MemberRole::Counsel] {
            let e = Ends::new(role);
            let ledger = e.rt.board.ledger();
            block_on(ledger, e.key);
            assert!(ledger.latest_stop(e.seat, None).unwrap().is_none());
            assert!(ledger.unread_for_member(e.seat).unwrap().is_empty());
            e.call(retry_call(ledger, e.seat)).unwrap();
            let pane = e.started(e.key);
            let inbox = ledger.unread_for_member(e.seat).unwrap();
            assert_eq!(inbox.len(), 1, "{role:?}");
            assert_eq!((inbox[0].kind, inbox[0].task_id), (cf_proto::MessageKind::Nudge, None));
            let (caller, _link) = e.connect(&pane);
            let status = |state| e.rt.record_report(e.key, &pane.id, Some((state, None)));
            status(ProgramState::Idle);
            status(ProgramState::Working);
            e.rt.handle_member(&caller, Some(&pane.pass), None, None, Some("read"), BoardCall::Inbox).unwrap();
            assert!(ledger.member_block(e.seat).unwrap().unwrap().attempt.is_some());
            let end = status(ProgramState::Done).unwrap();
            e.rt.turn_ended_as_known(end, None, Some("ready"), None);
            assert!(ledger.member_block(e.seat).unwrap().is_none(), "{role:?}");
            assert!(e.slot(e.key, |slot| slot.retry_attempt.is_none()));
        }
    }

    #[tokio::test]
    async fn only_a_current_retry_turn_that_read_work_can_recover_the_member() {
        for role in [MemberRole::Worker, MemberRole::Counsel] {
            let e = Ends::new(role);
            let ledger = e.rt.board.ledger();
            let original = e.pane(e.key);
            let pending = e.queue(e.key, "resume from here");
            fail(&e, &original);
            original.assert_ended();
            let pane = retry(&e);
            let (caller, _link) = e.connect(&pane);
            let status = |state| e.rt.record_report(e.key, &pane.id, Some((state, None)));
            status(ProgramState::Idle);
            status(ProgramState::Working);
            let stale = status(ProgramState::Done).unwrap();
            status(ProgramState::Working);
            e.rt.turn_ended_as_known(stale, None, Some("unrelated"), None);
            e.rt.handle_member(&caller, Some(&pane.pass), None, None, Some("read-work"), BoardCall::Inbox).unwrap();
            assert!(ledger.message(pending).unwrap().unwrap().read_at_ms.is_some());
            let end = status(ProgramState::Done).unwrap();
            assert!(ledger.member_block(e.seat).unwrap().unwrap().attempt.is_some());
            e.rt.turn_ended_as_known(end, None, Some("resumed"), None);
            assert!(ledger.member_block(e.seat).unwrap().is_none());
            assert!(e.slot(e.key, |slot| slot.retry_attempt.is_none()));
            assert_eq!(e.launches().len(), 1);
            pane.assert_runs();
        }
    }

    #[tokio::test]
    async fn a_retry_that_read_its_work_recovers_though_background_work_had_it_go_on() {
        let e = Ends::new(MemberRole::Worker);
        let ledger = e.rt.board.ledger();
        let original = e.pane(e.key);
        e.queue(e.key, "resume from here");
        fail(&e, &original);
        original.assert_ended();
        let pane = retry(&e);
        let (caller, _link) = e.connect(&pane);
        let status = |state| e.rt.record_report(e.key, &pane.id, Some((state, None)));
        let hook = |call| e.rt.handle_member(&caller, Some(&pane.pass), None, None, None, call).unwrap();
        status(ProgramState::Idle);
        status(ProgramState::Working);
        hook(BoardCall::Inbox);
        hook(BoardCall::PromptOpen);
        assert!(e.live(e.key, |live| !live.telling.at_work() && live.telling.in_turn()));
        // The work is over: its harness begins a turn by itself, then reports the end.
        hook(BoardCall::Started);
        assert!(e.live(e.key, |live| live.telling.at_work()));
        let end = status(ProgramState::Done).unwrap();
        e.rt.turn_ended_as_known(end, None, Some("resumed"), None);
        assert!(ledger.member_block(e.seat).unwrap().is_none());
        pane.assert_runs();
    }

    #[tokio::test]
    async fn failed_retries_keep_one_incident_and_allow_no_automatic_relaunch() {
        let e = Ends::new(MemberRole::Worker);
        let ledger = e.rt.board.ledger();
        let original = e.pane(e.key);
        fail(&e, &original);
        let incident = ledger.member_block(e.seat).unwrap().unwrap().incident;
        for outcome in ["exit", "empty", "error", "rate", "credit"] {
            let pane = retry(&e);
            let before = ledger.member_block(e.seat).unwrap().unwrap();
            match outcome {
                "exit" => {
                    pane.handle.write_input(b"\x04").unwrap();
                    pane.wait_reaped();
                    e.rt.pane_ended(e.key, &pane.id);
                }
                "empty" => {
                    e.rt.record_report(e.key, &pane.id, Some((ProgramState::Working, None)));
                    let end = e.rt.record_report(e.key, &pane.id, Some((ProgramState::Done, None))).unwrap();
                    e.rt.turn_ended_as_known(end, None, Some("unrelated"), None);
                }
                _ => {
                    let seq = e.live(e.key, |live| {
                        live.telling.status(1, Some(ProgramState::Error));
                        live.error_seq
                    });
                    let refusal = match outcome {
                        "rate" => Some(refusal(cf_harness::record::Refused::Rate)),
                        "credit" => Some(cf_harness::record::Refusal {
                            at_ms: Some(NOW + 1),
                            resets_at_ms: None,
                            ..refusal(cf_harness::record::Refused::Credits)
                        }),
                        _ => None,
                    };
                    e.rt.error_stood(e.key, &pane.id, seq, None, (refusal, None));
                }
            }
            pane.assert_ended();
            let block = ledger.member_block(e.seat).unwrap().unwrap();
            assert_eq!(block.incident, incident, "{outcome}");
            assert!(
                block.attempt.is_none() && block.scheduled.is_none() && block.version > before.version,
                "{outcome}"
            );
            if outcome == "credit" {
                assert_eq!(block.kind, cf_ledger::RefusalKind::Credit);
                assert_eq!(block.provider_reset_ms, None);
            } else {
                assert_eq!(block.kind, cf_ledger::RefusalKind::Usage);
            }
            assert!(ledger.unread_for_member(e.owner).unwrap().is_empty());
            assert_eq!(ledger.unread_for_person(e.project.id).unwrap().len(), 1);
            let proof = ledger.latest_stop(e.seat, e.key.task).unwrap().unwrap();
            assert_eq!(proof.run.pane_id, pane.id);
            assert!(proof.proven_at_ms.is_some());
            let count = e.launches().len();
            e.queue(e.key, "additional instructions");
            e.passes();
            assert_eq!(e.launches().len(), count);
        }
    }

    #[tokio::test]
    async fn a_fresh_note_requests_one_protected_restart_only_for_a_transient_rate_error() {
        for kind in [cf_harness::record::Refused::Rate, cf_harness::record::Refused::Usage] {
            let e = Ends::new(MemberRole::Worker);
            let l = e.rt.board.ledger();
            let pane = e.pane(e.key);
            let before = e.queue(e.key, "already waiting");
            let seq = e.live(e.key, |live| {
                live.telling.status(1, Some(ProgramState::Error));
                live.error_seq
            });
            e.rt.error_stood(e.key, &pane.id, seq, None, (Some(refusal(kind)), None));
            e.passes();
            assert!(e.launches().is_empty());
            let next = e.queue(e.key, "try once");
            e.rt.more_may_have_arrived(e.key);
            let due = e.rt.quota_recoveries_due();
            if kind == cf_harness::record::Refused::Rate {
                assert_eq!(due, [(e.key, pane.id.clone())]);
                assert!(e.rt.recover_after_quota_rest(e.key, &pane.id));
                assert!(l.member_block(e.seat).unwrap().is_none());
                e.passes();
                assert_eq!(e.launches().len(), 1);
                e.started(e.key).assert_runs();
                assert!(!e.slot(e.key, |s| s.rate_limited));
            } else {
                assert!(due.is_empty());
                e.passes();
                assert!(e.launches().is_empty());
                assert!(l.member_block(e.seat).unwrap().is_some());
            }
            pane.assert_ended();
            assert!(l.latest_stop(e.seat, e.key.task).unwrap().unwrap().proven_at_ms.is_some());
            assert!(l.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_some());
            assert_eq!(queued(&e), [before, next]);
            assert!(e.rt.quota_recoveries_due().is_empty());
        }
    }

    #[tokio::test]
    async fn a_blind_refusal_keeps_the_assignment_and_never_exposes_it_to_another_worker() {
        let mut e = Ends::new(MemberRole::Worker);
        let l = e.rt.board.ledger();
        e.rt.board.task_cancel(&Caller::Person, &e.project, e.key.task.unwrap(), None).unwrap();
        let owner = Caller::Member(l.member(e.owner).unwrap().unwrap());
        let task =
            e.rt.board
                .task_new_routed_with_options(
                    &owner,
                    &e.project,
                    "Independent review",
                    "Review module independently.",
                    MemberRole::Worker,
                    Some(Tier::Standard),
                    cf_engine::TaskNewOptions { blind: true, ..Default::default() },
                )
                .unwrap();
        assert_eq!(task.assignee, Some(e.seat));
        e.key.task = Some(task.id);
        let other = member_on(&e.rt, &e.project, "other", MemberRole::Worker, "stand", None);
        let pane = e.pane(e.key);
        let before = l.unread_for_member(e.owner).unwrap().len();
        during_stop(&e, &pane, || {
            l.member_change(other.id, "stand", None, None, None, &["pick-up".into()]).unwrap();
        });
        let held = l.task(task.id).unwrap().unwrap();
        assert_eq!((held.assignee, held.blind, held.told), (Some(e.seat), Some(true), false));
        assert_eq!(l.member_block(e.seat).unwrap().unwrap().task_id, Some(task.id));
        assert!(l.pending_handoff_get(task.id).unwrap().is_none());
        assert!(l.latest_stop(e.seat, e.key.task).unwrap().unwrap().proven_at_ms.is_some());
        assert_eq!(l.unread_for_member(e.owner).unwrap().len(), before);
        assert!(l.unread_for_member(other.id).unwrap().is_empty());
        assert!(l.open_task_of(other.id).unwrap().is_none());
        assert!(e.launches().is_empty());
    }

    #[tokio::test]
    async fn a_clean_turn_from_a_retired_attempt_cannot_announce_recovery() {
        let e = Ends::new(MemberRole::Counsel);
        let l = e.rt.board.ledger();
        let original = e.pane(e.key);
        e.queue(e.key, "resume");
        fail(&e, &original);
        let pane = retry(&e);
        let (caller, _link) = e.connect(&pane);
        e.rt.record_report(e.key, &pane.id, Some((ProgramState::Working, None)));
        e.rt.handle_member(&caller, Some(&pane.pass), None, None, Some("read-work"), BoardCall::Inbox).unwrap();
        let end = e.rt.record_report(e.key, &pane.id, Some((ProgramState::Done, None))).unwrap();
        let claim = l.member_block(e.seat).unwrap().unwrap().attempt.unwrap();
        l.member_retry_failed(&claim, None).unwrap();
        let held = l.member_block(e.seat).unwrap().unwrap();
        let chief = l.chief(e.project.id).unwrap().unwrap();
        let notes = l.unread_for_member(chief.id).unwrap();
        assert!(notes.is_empty());
        e.rt.turn_ended_as_known(end, None, Some("late"), None);
        pane.assert_ended();
        assert_eq!(l.member_block(e.seat).unwrap().unwrap(), held);
        assert_eq!(l.unread_for_member(chief.id).unwrap(), notes);
    }
}
