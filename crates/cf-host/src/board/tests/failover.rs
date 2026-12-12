//! Rests and failover: a refused model's or a spent quota's rest, which members share it, and
//! work moved onto a backup.

use super::*;

#[tokio::test]
async fn stop_confirmed_failover_moves_task_to_backup_and_revokes_old_grant() {
    let tmp = tempfile::tempdir().unwrap();
    let project_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    let clock = Arc::new(ManualClock::at(50_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));

    let project = match rt
        .handle(
            None,
            None,
            None,
            None,
            BoardCall::ProjectAdd { dir: project_dir.to_string_lossy().into_owned(), name: Some("Demo".into()) },
        )
        .unwrap()
    {
        BoardReply::Project { project } => project,
        other => panic!("unexpected reply: {other:?}"),
    };
    rt.handle(
        None,
        Some(&project.slug),
        None,
        None,
        BoardCall::MemberAdd {
            name: "chief".into(),
            role: MemberRole::Chief,
            tier: None,
            harness: "mock".into(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            own_hands: None,
        },
    )
    .unwrap();
    rt.handle(
        None,
        Some(&project.slug),
        None,
        None,
        BoardCall::MemberAdd {
            name: "w1".into(),
            role: MemberRole::Worker,
            tier: Some(Tier::Standard),
            harness: "mock".into(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            own_hands: None,
        },
    )
    .unwrap();
    rt.handle(
        None,
        Some(&project.slug),
        None,
        None,
        BoardCall::MemberBackup {
            of: "w1".into(),
            name: Some("w1-backup".into()),
            harness: "mock".into(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
        },
    )
    .unwrap();

    let proj_row = rt.board.ledger().project_by_slug(&project.slug).unwrap().unwrap();
    let chief = rt.board.ledger().member_by_name(proj_row.id, "chief").unwrap().unwrap();
    let w1 = rt.board.ledger().member_by_name(proj_row.id, "w1").unwrap().unwrap();
    let backup = rt.board.ledger().member_by_name(proj_row.id, "w1-backup").unwrap().unwrap();

    // Give chief a live slot so member-scoped calls from chief are accepted by dispatch, and
    // the grant its terminal calls with: the host takes no bare member pass (`A11-08`).
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, 50_000).unwrap();
    assert!(matches!(
        rt.handle(Some(&chief.pass), Some(&project.slug), None, None, BoardCall::Show),
        Err(BoardError::NotAllowed(_))
    ));
    rt.slots().insert(
        PaneKey::own(chief.id),
        TerminalSlot {
            live: Some(dummy_live_pane(
                "chief-pane",
                "rg-chief",
                Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0),
            )),
            ..Default::default()
        },
    );

    let task = match rt
        .handle(
            Some("rg-chief"),
            Some(&project.slug),
            None,
            None,
            BoardCall::TaskNew {
                title: "Build".into(),
                brief: "Do the thing".into(),
                role: Some(MemberRole::Worker),
                tier: Some(Tier::Standard),
                assignee: None,
                needs: None,
                after: None,
                for_feature: None,
            },
        )
        .unwrap()
    {
        BoardReply::Task { task } => task,
        other => panic!("unexpected reply: {other:?}"),
    };
    let task_id = parse_label('T', &task.id).unwrap();

    // Issue a per-run grant for w1's live slot (no OS process running -> end_pane confirms stopped).
    let grant = "rg-test-failover-1";
    rt.board.ledger().run_grant_issue(grant, w1.id, Some(task_id), 1, 50_000).unwrap();
    let key = PaneKey { member: w1.id, task: Some(task_id) };
    rt.slots().insert(
        key,
        TerminalSlot {
            live: Some(dummy_live_pane("dead-pane", grant, Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0))),
            ..Default::default()
        },
    );

    let outcome = rt.moved_to_backup(key, "quota ran out");
    assert_eq!(outcome, FailoverOutcome::Moved);

    // Old grant must be revoked, pending handoff cleared, and task now owned by backup.
    assert!(rt.board.ledger().run_grant_lookup(grant).unwrap().unwrap().revoked_at_ms.is_some());
    assert!(rt.board.ledger().pending_handoff_get(task_id).unwrap().is_none());
    assert_eq!(rt.board.ledger().task(task_id).unwrap().unwrap().assignee, Some(backup.id));
}

#[tokio::test]
async fn unavailable_model_refusal_records_cooldown_shown_in_member_view_and_cleared_on_start() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));

    let project_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd { dir: project_dir.to_string_lossy().into_owned(), name: Some("p".to_owned()) },
    )
    .unwrap();
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::MemberAdd {
            name: "w1".to_owned(),
            role: MemberRole::Worker,
            tier: Some(Tier::Standard),
            harness: "mock".to_owned(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            own_hands: None,
        },
    )
    .unwrap();
    let w1 = rt.board.ledger().member_by_name(1, "w1").unwrap().unwrap();
    let refusal = cf_harness::record::Refusal {
        refused: cf_harness::record::Refused::ModelUnavailable,
        said: "404 model_not_found: gpt-retired".to_owned(),
        at_ms: Some(10_000),
        resets_at_ms: None,
    };
    let refused = Refused::of(&refusal, EpochMs::from_raw(10_000), QuotaScope::Bucket);
    assert!(refused.reason.contains("unavailable or moved"), "{}", refused.reason);
    let until = Refused::cooldown_until(&refusal, EpochMs::from_raw(10_000)).as_u64();
    assert_eq!(until, 10_000 + MANUAL_COOLDOWN_MS);
    rt.board.record_cooldown(w1.id, until, &refused.reason).unwrap();

    // BoardView exposes cooldown_reason and cooldown_until_ms on MemberView.
    let BoardReply::Board { board } = rt.handle(None, Some("p"), None, None, BoardCall::Show).unwrap() else {
        panic!("expected Board");
    };
    let view = board.members.iter().find(|m| m.name == "w1").unwrap();
    assert_eq!(view.cooldown_reason.as_deref(), Some("model unavailable or moved"));
    assert_eq!(view.cooldown_until_ms, Some(until));

    // "Try again now" (MemberStart) clears the cooldown immediately.
    rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "w1".to_owned() }).unwrap();
    let BoardReply::Board { board } = rt.handle(None, Some("p"), None, None, BoardCall::Show).unwrap() else {
        panic!("expected Board");
    };
    let view = board.members.iter().find(|m| m.name == "w1").unwrap();
    assert_eq!(view.cooldown_reason, None);
    assert_eq!(view.cooldown_until_ms, None);
}

fn rest_of(rt: &BoardRuntime, member: &cf_ledger::Member) -> Option<(u64, String)> {
    rt.board.active_cooldown(member.id).unwrap().map(|c| (c.until_ms, c.reason))
}

fn bucket_rest<'a>(refusal: &cf_harness::record::Refusal, now: EpochMs, reason: &'a str) -> Cooldown<'a> {
    let refused = Refused::of(refusal, now, QuotaScope::Bucket);
    Cooldown { until_ms: refused.until_ms, reason, scope: refused.scope }
}

#[test]
fn only_a_spent_quota_or_credit_is_shared_with_the_bucket() {
    use cf_harness::record::Refused as R;
    for (refused, shared) in [(R::Quota, true), (R::Credits, true), (R::ModelUnavailable, false)] {
        let refusal = refusal(refused);
        let cooldown = bucket_rest(&refusal, NOW_EPOCH, "why");
        assert_eq!(cooldown.scope == QuotaScope::Bucket, shared, "{refused:?}");
        assert_eq!(cooldown.until_ms, Refused::cooldown_until(&refusal, NOW_EPOCH), "{refused:?}");
    }
}

#[tokio::test]
async fn a_spent_quota_rests_every_member_that_holds_work_on_the_same_harness_and_bucket_and_no_other() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = bucket_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let elsewhere = project_of(&rt, tmp.path(), "q");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "shared", None, None);
    let counsel = member_on(&rt, &p, "counsel", MemberRole::Counsel, "shared", None, None);
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "shared", None, None);
    let lead_backup = member_on(&rt, &p, "lead1-b", MemberRole::Lead, "shared", None, Some(lead.id));
    let source = member_on(&rt, &p, "w2", MemberRole::Worker, "shared", None, None);
    let source_backup = member_on(&rt, &p, "w2-b", MemberRole::Worker, "shared", None, Some(source.id));
    let idle = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let fe = member_on(&rt, &p, "fe1", MemberRole::Frontend, "shared", None, None);
    let longer = member_on(&rt, &p, "w3", MemberRole::Worker, "shared", None, None);
    let gone = member_on(&rt, &p, "w4", MemberRole::Worker, "shared", None, None);
    let other_harness = member_on(&rt, &p, "w5", MemberRole::Worker, "other", None, None);
    let other_backup = member_on(&rt, &p, "w1-b", MemberRole::Worker, "other", None, Some(idle.id));
    let other_project = member_on(&rt, &elsewhere, "w1", MemberRole::Worker, "shared", None, None);
    rt.board.ledger().member_leave(gone.id, 2).unwrap();
    // A longer rest already on a sibling (a weekly limit, say) is kept, with its reason.
    let weekly = NOW + 7 * MANUAL_COOLDOWN_MS;
    rt.board.record_cooldown(longer.id, weekly, "weekly limit").unwrap();

    for refused in [cf_harness::record::Refused::Quota, cf_harness::record::Refused::Credits] {
        let refusal = refusal(refused);
        let until = Refused::cooldown_until(&refusal, NOW_EPOCH).as_u64();
        rt.record_refusal_cooldown(source.id, bucket_rest(&refusal, NOW_EPOCH, "spent"));
        for rests in [&source, &source_backup, &idle, &fe, &lead, &lead_backup] {
            assert_eq!(rest_of(&rt, rests), Some((until, "spent".to_owned())), "{} on {refused:?}", rests.name);
        }
        assert_eq!(rest_of(&rt, &longer), Some((weekly, "weekly limit".to_owned())));
        for free in [&chief, &counsel, &gone, &other_harness, &other_backup, &other_project] {
            assert_eq!(rest_of(&rt, free), None, "{} on {refused:?}", free.name);
        }
        for member in [&source, &source_backup, &idle, &fe, &lead, &lead_backup] {
            rt.board.clear_cooldown(member.id).unwrap();
        }
    }
}

#[tokio::test]
async fn a_spent_gemini_quota_on_agy_rests_its_gemini_siblings_and_no_member_on_another_bucket() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = bucket_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let gemini = member_on(&rt, &p, "g1", MemberRole::Worker, "agy", Some("gemini-3.1-pro-high"), None);
    let gemini_too = member_on(&rt, &p, "g2", MemberRole::Reviewer, "agy", Some("gemini-3-flash"), None);
    let on_claude = member_on(&rt, &p, "c1", MemberRole::Worker, "agy", Some("claude-opus-4-6"), None);
    let on_default = member_on(&rt, &p, "d1", MemberRole::Worker, "agy", None, None);
    let quota = refusal(cf_harness::record::Refused::Quota);

    rt.record_refusal_cooldown(
        gemini.id,
        Cooldown { until_ms: NOW_EPOCH.saturating_add_ms(1_000), reason: "gemini spent", scope: QuotaScope::Bucket },
    );
    assert_eq!(rest_of(&rt, &gemini_too), Some((NOW + 1_000, "gemini spent".to_owned())));
    assert_eq!(rest_of(&rt, &on_claude), None);
    assert_eq!(rest_of(&rt, &on_default), None);

    // On the harness's own default model the bucket is not known: the rest is the member's.
    rt.record_refusal_cooldown(on_default.id, bucket_rest(&quota, NOW_EPOCH, "spent"));
    assert!(rest_of(&rt, &on_default).is_some());
    assert_eq!(rest_of(&rt, &gemini_too), Some((NOW + 1_000, "gemini spent".to_owned())));
    assert_eq!(rest_of(&rt, &on_claude), None);
}

#[tokio::test]
async fn a_rest_with_no_bucket_an_unavailable_model_or_the_persons_use_backup_is_the_members_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = bucket_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let byok = member_on(&rt, &p, "pi1", MemberRole::Worker, "byok", None, None);
    let byok_too = member_on(&rt, &p, "pi2", MemberRole::Worker, "byok", None, None);
    let source = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let backup = member_on(&rt, &p, "w1-b", MemberRole::Worker, "shared", None, Some(source.id));
    let sibling = member_on(&rt, &p, "w2", MemberRole::Worker, "shared", None, None);

    rt.record_refusal_cooldown(byok.id, bucket_rest(&refusal(cf_harness::record::Refused::Quota), NOW_EPOCH, "spent"));
    assert!(rest_of(&rt, &byok).is_some());
    assert_eq!(rest_of(&rt, &byok_too), None);

    let gone_model = refusal(cf_harness::record::Refused::ModelUnavailable);
    rt.record_refusal_cooldown(source.id, bucket_rest(&gone_model, NOW_EPOCH, "model unavailable or moved"));
    assert_eq!(rest_of(&rt, &source).map(|(until, _)| until), Some(NOW + MANUAL_COOLDOWN_MS));
    assert_eq!(rest_of(&rt, &sibling), None);
    assert_eq!(rest_of(&rt, &backup), None);
    rt.board.clear_cooldown(source.id).unwrap();

    // The person's `use-backup`: the primary rests, its backup is cleared, nobody else rests.
    rt.board.record_cooldown(backup.id, NOW + 5_000, "spent").unwrap();
    rt.handle(None, Some("p"), None, None, BoardCall::MemberToBackup { name: "w1".to_owned(), now: true }).unwrap();
    assert_eq!(rest_of(&rt, &source), Some((NOW + MANUAL_COOLDOWN_MS, "switched to backup by you".to_owned())));
    assert_eq!(rest_of(&rt, &backup), None);
    assert_eq!(rest_of(&rt, &sibling), None);
}

/// A spent quota with its record's reset `resets_at_ms`, refused at `now`.
fn quota_at(now: u64, resets_at_ms: Option<u64>) -> cf_harness::record::Refusal {
    cf_harness::record::Refusal { at_ms: Some(now), resets_at_ms, ..refusal(cf_harness::record::Refused::Quota) }
}

#[test]
fn a_spent_quota_or_credit_rests_routed_work_at_most_an_hour_and_a_terminal_in_its_error_waits_for_the_reset() {
    use cf_harness::record::Refused as R;
    const HOUR: u64 = 60 * 60 * 1000;
    let until = |refusal: &cf_harness::record::Refusal| Refused::cooldown_until(refusal, NOW_EPOCH).as_u64();
    // A reset two days on: routed work tries the member again in an hour, while a terminal left
    // in its error (no backup took its work) is started again only at the reset.
    let two_days = quota_at(NOW, Some(NOW + 48 * HOUR));
    assert_eq!(until(&two_days), NOW + MAX_ACCOUNT_COOLDOWN_MS);
    let rest = bucket_rest(&two_days, NOW_EPOCH, "spent");
    assert_eq!(rest.until_ms.as_u64(), NOW + HOUR);
    assert_eq!(quota_recovery_at(Some(&two_days), Some(rest), NOW_EPOCH), Some(EpochMs::from_raw(NOW + 48 * HOUR)));
    // A reset within the hour is kept as said; none said, or one already past, is the fallback.
    assert_eq!(until(&quota_at(NOW, Some(NOW + 20 * 60_000))), NOW + 20 * 60_000);
    assert_eq!(until(&quota_at(NOW, None)), NOW + DEFAULT_QUOTA_COOLDOWN_MS);
    assert_eq!(until(&quota_at(NOW, Some(NOW - 1))), NOW + DEFAULT_QUOTA_COOLDOWN_MS);
    // Credit spent is tried again in an hour too; a model gone waits for the person.
    assert_eq!(until(&refusal(R::Credits)), NOW + HOUR);
    assert_eq!(until(&refusal(R::ModelUnavailable)), NOW + MANUAL_COOLDOWN_MS);
}

#[tokio::test]
async fn a_member_on_a_long_quota_reset_is_tried_again_by_the_next_task_after_an_hour_and_rests_an_hour_more() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = make_runtime_with(
        tmp.path(),
        Arc::clone(&clock),
        vec![Arc::new(BucketHarness("shared", Some("default"))), Arc::new(BucketHarness("other", Some("default")))],
    );
    let p = project_of(&rt, tmp.path(), "p");
    let primary = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let backup = member_on(&rt, &p, "w1-b", MemberRole::Worker, "other", None, Some(primary.id));
    let sibling = member_on(&rt, &p, "w2", MemberRole::Worker, "shared", None, None);
    let sibling_backup = member_on(&rt, &p, "w2-b", MemberRole::Worker, "shared", None, Some(sibling.id));
    let assignee = |key: PaneKey| rt.board.ledger().task(key.task.unwrap()).unwrap().unwrap().assignee;

    // Twice, an hour apart: the weekly limit refuses the member's task, which moves to its
    // backup once; the member and its bucket rest an hour from then, not a week.
    let mut now = NOW;
    for round in 0..2 {
        let at = EpochMs::from_raw(now);
        let weekly = quota_at(now, Some(now + 7 * MANUAL_COOLDOWN_MS));
        let key = routed_task_on(&rt, &p, &primary);
        let cooldown = bucket_rest(&weekly, at, "spent");
        assert_eq!(rt.moved_to_backup_for(key, "quota reached", None, Some(cooldown)), FailoverOutcome::Moved);
        assert_eq!(assignee(key), Some(backup.id), "round {round}");
        assert_eq!(rt.moved_to_backup_for(key, "quota reached", None, Some(cooldown)), FailoverOutcome::NotEligible);
        let rested = Some((now + MAX_ACCOUNT_COOLDOWN_MS, "spent".to_owned()));
        for rests in [&primary, &sibling, &sibling_backup] {
            assert_eq!(rest_of(&rt, rests), rested, "{} in round {round}", rests.name);
        }
        assert_eq!(rest_of(&rt, &backup), None);
        rt.board.ledger().task_set_state(key.task.unwrap(), cf_proto::TaskState::Finished, now).unwrap();
        clock.advance(MAX_ACCOUNT_COOLDOWN_MS);
        now += MAX_ACCOUNT_COOLDOWN_MS;
        assert_eq!(rest_of(&rt, &primary), None, "round {round}");
    }

    // Its backup still holds the task it took an hour ago: the next task, refused again,
    // stays with the member, which rests an hour more.
    let taken = routed_task_on(&rt, &p, &primary);
    let weekly = quota_at(now, Some(now + 7 * MANUAL_COOLDOWN_MS));
    let cooldown = bucket_rest(&weekly, EpochMs::from_raw(now), "spent");
    assert_eq!(rt.moved_to_backup_for(taken, "quota reached", None, Some(cooldown)), FailoverOutcome::Moved);
    clock.advance(MAX_ACCOUNT_COOLDOWN_MS);
    now += MAX_ACCOUNT_COOLDOWN_MS;
    let key = routed_task_on(&rt, &p, &primary);
    let weekly = quota_at(now, Some(now + 7 * MANUAL_COOLDOWN_MS));
    let cooldown = bucket_rest(&weekly, EpochMs::from_raw(now), "spent");
    assert_eq!(rt.moved_to_backup_for(key, "quota reached", None, Some(cooldown)), FailoverOutcome::NotEligible);
    assert_eq!((assignee(taken), assignee(key)), (Some(backup.id), Some(primary.id)));
    assert_eq!(rest_of(&rt, &primary), Some((now + MAX_ACCOUNT_COOLDOWN_MS, "spent".to_owned())));

    // With no backup it can be moved to (its own is on the same spent bucket), the next task
    // stays with it, and it and its bucket rest an hour more: nothing is tried meanwhile.
    let at = EpochMs::from_raw(now);
    let weekly = quota_at(now, Some(now + 7 * MANUAL_COOLDOWN_MS));
    let key = routed_task_on(&rt, &p, &sibling);
    let cooldown = bucket_rest(&weekly, at, "spent");
    assert_eq!(rt.moved_to_backup_for(key, "quota reached", None, Some(cooldown)), FailoverOutcome::NotEligible);
    assert_eq!(assignee(key), Some(sibling.id));
    for rests in [&sibling, &sibling_backup, &primary] {
        assert_eq!(rest_of(&rt, rests), Some((now + MAX_ACCOUNT_COOLDOWN_MS, "spent".to_owned())), "{}", rests.name);
    }
}

#[tokio::test]
async fn a_spent_quota_moves_a_task_to_a_backup_on_another_bucket_and_not_onto_the_same_spent_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = bucket_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let same = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let same_backup = member_on(&rt, &p, "w1-b", MemberRole::Worker, "shared", None, Some(same.id));
    let apart = member_on(&rt, &p, "w2", MemberRole::Researcher, "shared", None, None);
    let apart_backup = member_on(&rt, &p, "w2-b", MemberRole::Researcher, "other", None, Some(apart.id));
    let quota = refusal(cf_harness::record::Refused::Quota);
    let until = Refused::cooldown_until(&quota, NOW_EPOCH).as_u64();

    // Its backup runs on the same spent bucket: it rests too, and the task stays.
    let key = routed_task_on(&rt, &p, &same);
    let outcome = rt.moved_to_backup_for(key, "quota reached", None, Some(bucket_rest(&quota, NOW_EPOCH, "spent")));
    assert_eq!(outcome, FailoverOutcome::NotEligible);
    assert_eq!(rest_of(&rt, &same_backup), Some((until, "spent".to_owned())));
    assert_eq!(rt.board.ledger().task(key.task.unwrap()).unwrap().unwrap().assignee, Some(same.id));
    // The sibling on the same bucket rested with it; its backup on another harness did not.
    assert_eq!(rest_of(&rt, &apart), Some((until, "spent".to_owned())));
    assert_eq!(rest_of(&rt, &apart_backup), None);

    // Its backup runs on another harness: the task moves to it, and the backup does not rest.
    let key = routed_task_on(&rt, &p, &apart);
    let outcome = rt.moved_to_backup_for(key, "quota reached", None, Some(bucket_rest(&quota, NOW_EPOCH, "spent")));
    assert_eq!(outcome, FailoverOutcome::Moved);
    assert_eq!(rt.board.ledger().task(key.task.unwrap()).unwrap().unwrap().assignee, Some(apart_backup.id));
    assert_eq!(rest_of(&rt, &apart_backup), None);
    assert_eq!(rest_of(&rt, &apart), Some((until, "spent".to_owned())));
}

#[tokio::test]
async fn a_lead_on_a_spent_quota_is_not_exchanged_onto_a_backup_on_the_same_bucket() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = bucket_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let same = member_on(&rt, &p, "lead1", MemberRole::Lead, "shared", None, None);
    let same_backup = member_on(&rt, &p, "lead1-b", MemberRole::Lead, "shared", None, Some(same.id));
    let apart = member_on(&rt, &p, "lead2", MemberRole::Lead, "shared", None, None);
    let apart_backup = member_on(&rt, &p, "lead2-b", MemberRole::Lead, "other", None, Some(apart.id));
    let quota = refusal(cf_harness::record::Refused::Quota);
    let until = Refused::cooldown_until(&quota, NOW_EPOCH).as_u64();
    let cooldown = bucket_rest(&quota, NOW_EPOCH, "spent");

    let outcome = rt.moved_to_backup_for(PaneKey::own(same.id), "quota reached", None, Some(cooldown));
    assert_eq!(outcome, FailoverOutcome::NotEligible);
    assert_eq!(rest_of(&rt, &same), Some((until, "spent".to_owned())));
    assert_eq!(rest_of(&rt, &same_backup), Some((until, "spent".to_owned())));
    assert_eq!(rt.board.ledger().member(same.id).unwrap().unwrap().harness, "shared");
    // The other lead on the bucket rested with it, before its own turn was refused.
    assert_eq!(rest_of(&rt, &apart), Some((until, "spent".to_owned())));

    // Its backup on another harness: the runs are exchanged in place, and the backup row, now
    // on the spent runs, rests; the lead runs on the backup's and rests no more.
    let outcome = rt.moved_to_backup_for(PaneKey::own(apart.id), "quota reached", None, Some(cooldown));
    assert_eq!(outcome, FailoverOutcome::Moved);
    let ledger = rt.board.ledger();
    assert_eq!(ledger.member(apart.id).unwrap().unwrap().harness, "other");
    assert_eq!(ledger.member(apart_backup.id).unwrap().unwrap().harness, "shared");
    assert_eq!(rest_of(&rt, &apart), None);
    assert_eq!(rest_of(&rt, &apart_backup).map(|(until_ms, _)| until_ms), Some(until));
}

#[tokio::test]
async fn a_lead_exchanged_onto_its_backup_passes_on_the_longer_rest_it_already_had() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = bucket_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "shared", None, None);
    let backup = member_on(&rt, &p, "lead1-b", MemberRole::Lead, "other", None, Some(lead.id));
    // A weekly limit already rests the lead longer than the refusal's reset.
    let weekly = NOW + 7 * MANUAL_COOLDOWN_MS;
    rt.board.record_cooldown(lead.id, weekly, "weekly limit").unwrap();
    let quota = refusal(cf_harness::record::Refused::Quota);
    assert!(Refused::cooldown_until(&quota, NOW_EPOCH).as_u64() < weekly);

    let cooldown = bucket_rest(&quota, NOW_EPOCH, "spent");
    let outcome = rt.moved_to_backup_for(PaneKey::own(lead.id), "quota reached", None, Some(cooldown));
    assert_eq!(outcome, FailoverOutcome::Moved);
    // The backup row holds the spent runs now, and the longer rest with them.
    assert_eq!(rt.board.ledger().member(backup.id).unwrap().unwrap().harness, "shared");
    assert_eq!(rest_of(&rt, &backup).map(|(until, _)| until), Some(weekly));
    assert_eq!(rest_of(&rt, &lead), None);
}

#[tokio::test]
async fn try_again_now_clears_the_rest_of_each_member_on_the_same_harness_and_bucket_and_no_other() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = bucket_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let elsewhere = project_of(&rt, tmp.path(), "q");
    let source = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let sibling = member_on(&rt, &p, "w2", MemberRole::Worker, "shared", None, None);
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "shared", None, None);
    let backup = member_on(&rt, &p, "w1-b", MemberRole::Worker, "shared", None, Some(source.id));
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "shared", None, None);
    let other_harness = member_on(&rt, &p, "w3", MemberRole::Worker, "other", None, None);
    let byok = member_on(&rt, &p, "pi1", MemberRole::Worker, "byok", None, None);
    let byok_too = member_on(&rt, &p, "pi2", MemberRole::Worker, "byok", None, None);
    let gemini = member_on(&rt, &p, "g1", MemberRole::Worker, "agy", Some("gemini-3.1-pro-high"), None);
    let gemini_too = member_on(&rt, &p, "g2", MemberRole::Reviewer, "agy", Some("gemini-3-flash"), None);
    let on_claude = member_on(&rt, &p, "c1", MemberRole::Worker, "agy", Some("claude-opus-4-6"), None);
    let other_project = member_on(&rt, &elsewhere, "w1", MemberRole::Worker, "shared", None, None);
    let calm_chief = member_on(&rt, &elsewhere, "chief", MemberRole::Chief, "shared", None, None);
    let everyone = [
        &source,
        &sibling,
        &lead,
        &backup,
        &chief,
        &other_harness,
        &byok,
        &byok_too,
        &gemini,
        &gemini_too,
        &on_claude,
        &other_project,
    ];
    for member in everyone {
        rt.board.record_cooldown(member.id, NOW + 3_600_000, "spent").unwrap();
    }
    let start = |name: &str| {
        rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: name.to_owned() }).unwrap();
    };
    let resting = |members: &[&cf_ledger::Member]| -> Vec<String> {
        members.iter().filter(|m| rest_of(&rt, m).is_some()).map(|m| m.name.clone()).collect()
    };

    // The member, and those on its harness and bucket that rest with it, whatever their role:
    // the Chief too, which a refusal of its own rested there.
    start("w1");
    assert_eq!(resting(&[&source, &sibling, &lead, &backup, &chief]), Vec::<String>::new());
    assert_eq!(resting(&everyone), ["w3", "pi1", "pi2", "g1", "g2", "c1", "w1"]);
    // agy's buckets are by model: Gemini's members, not the one on Claude.
    start("g1");
    assert_eq!(resting(&[&gemini, &gemini_too, &on_claude]), ["c1"]);
    // No bucket: the member alone.
    start("pi1");
    assert_eq!(resting(&[&byok, &byok_too]), ["pi2"]);
    assert_eq!(resting(&[&chief, &other_harness, &other_project]), ["w3", "w1"]);
    // A Chief that does not rest is not one cleared.
    assert_eq!(rt.clear_bucket_cooldown(other_project.id), [other_project.id]);
    assert_eq!(rest_of(&rt, &calm_chief), None);
}

/// A coordinator's own `use-backup --now` is answered by its reply: the move's note is not
/// echoed back to its inbox. The owner is told all the same of a task another coordinator owns,
/// of the person's `use-backup`, of a move made once at rest, and of an automatic failover.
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
    rt.member_to_backup_call(&by_chief, &p, "w1", true).unwrap();
    assert_ne!(held_by(keys[0]), Some(keys[0].member));
    assert!(moved_notes(&chief).is_empty());
    // The Chief moves a lead's task at once: the lead is told.
    rt.member_to_backup_call(&by_chief, &p, "w2", true).unwrap();
    assert_eq!(moved_notes(&lead), [keys[1].task]);
    // The person's `use-backup`: the Chief is told.
    rt.member_to_backup_call(&Caller::Person, &p, "w3", true).unwrap();
    assert_eq!(moved_notes(&chief), [keys[2].task]);
    // Moved once at rest, after the Chief's turn: the Chief is told.
    rt.slots().entry(keys[3]).or_default().move_to_backup_at_rest = Some("switched to backup by @chief".to_owned());
    rt.move_worker_to_backup_at_rest(keys[3]);
    assert_eq!(moved_notes(&chief), [keys[2].task, keys[3].task]);
    // An automatic failover: the Chief is told.
    assert_eq!(rt.moved_to_backup(keys[4], "quota ran out"), FailoverOutcome::Moved);
    assert_eq!(moved_notes(&chief), [keys[2].task, keys[3].task, keys[4].task]);
}

#[tokio::test]
async fn claude_limits_keep_the_other_family_available_for_work_and_try_again_now() {
    for (family, pick, alias, other) in [
        ("Fable", "claude-fable-5-2", "fable", "claude-opus-5-5"),
        ("Opus", "claude-opus-5-5", "opus", "claude-fable-5-2"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
        let p = project_of(&rt, tmp.path(), "p");
        let source = member_on(&rt, &p, "fe2", MemberRole::Frontend, "claude", Some(pick), None);
        let same = member_on(&rt, &p, "w2", MemberRole::Worker, "claude", Some(alias), None);
        let free = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", Some(other), None);
        let hold = member_on(&rt, &p, "w3", MemberRole::Worker, "claude", Some(alias), None);
        rt.board.record_cooldown(hold.id, NOW + MANUAL_COOLDOWN_MS, "switched to backup by you").unwrap();
        let text = serde_json::json!({
            "type":"assistant", "isApiErrorMessage":true, "error":"rate_limit",
            "message":{"content":[{"type":"text","text":format!("You've hit your {family} limit · private details|245800")}]}
        }).to_string();
        let raw = cf_harness::Claude.record_refusal(&text).unwrap();
        let refused = rt.refused(source.id, &raw, NOW_EPOCH);
        rt.record_refusal_cooldown(source.id, refused.cooldown());
        let reason =
            format!("{family} limit reached · routing pause 60 min · provider reset about 68 h 0 min after refusal");
        assert_eq!(refused.why(), reason);
        let BoardReply::Board { board } = rt.handle(None, Some("p"), None, None, BoardCall::Show).unwrap() else {
            panic!("expected Board");
        };
        for member in [&source, &same] {
            let view = board.members.iter().find(|m| m.name == member.name).unwrap();
            assert_eq!(view.cooldown_reason.as_deref(), Some(reason.as_str()));
            assert_eq!(view.cooldown_until_ms, Some(NOW + MAX_ACCOUNT_COOLDOWN_MS));
        }
        assert_eq!(rest_of(&rt, &free), None);
        let task = rt
            .board
            .task_new_routed(&Caller::Person, &p, "Next", "Take this.", MemberRole::Worker, Tier::Standard)
            .unwrap();
        assert_eq!(task.assignee, Some(free.id));
        // A separate refusal on the other model, with the same deadline, must survive.
        let other_limit = rt.refused(free.id, &quota_at(NOW, raw.resets_at_ms), NOW_EPOCH);
        rt.record_refusal_cooldown(free.id, other_limit.cooldown());
        let before = rest_of(&rt, &free).unwrap();
        rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: source.name.clone() }).unwrap();
        assert_eq!(rest_of(&rt, &source), None);
        assert_eq!(rest_of(&rt, &same), None);
        assert_eq!(rest_of(&rt, &free), Some(before));
        assert_eq!(rest_of(&rt, &hold), Some((NOW + MANUAL_COOLDOWN_MS, "switched to backup by you".into())));
    }
}

#[tokio::test]
async fn claude_generic_quota_respects_model_arguments_and_only_moves_to_an_unspent_backup() {
    for (source_model, backup_model, moves) in [
        ("claude-opus-5-5", "fable", true),
        ("claude-fable-5-2", "opus", true),
        ("claude-opus-5-5", "opus", false),
        ("claude-fable-5-2", "claude-fable-5-1", false),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
        let p = project_of(&rt, tmp.path(), "p");
        let source = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None, None);
        rt.board
            .ledger()
            .member_change(source.id, "claude", None, Some("high"), None, &["--model".into(), source_model.into()])
            .unwrap();
        let backup = member_on(&rt, &p, "w1-b", MemberRole::Worker, "claude", Some(backup_model), Some(source.id));
        let key = routed_task_on(&rt, &p, &source);
        let raw = cf_harness::Claude.status_refusal("API Error: 429", NOW).unwrap();
        let refused = rt.refused(source.id, &raw, NOW_EPOCH);
        let outcome = rt.moved_to_backup_for(key, &refused.why(), None, Some(refused.cooldown()));
        assert_eq!(outcome, if moves { FailoverOutcome::Moved } else { FailoverOutcome::NotEligible });
        let task = rt.board.ledger().task(key.task.unwrap()).unwrap().unwrap();
        assert_eq!(task.assignee, Some(if moves { backup.id } else { source.id }));
        assert_eq!(rest_of(&rt, &backup).is_none(), moves);
    }
}

#[tokio::test]
async fn claude_account_credit_and_shared_limits_cross_model_buckets_but_unknown_picks_do_not() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let opus = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", Some("opus"), None);
    let fable = member_on(&rt, &p, "w2", MemberRole::Worker, "claude", Some("fable"), None);
    let unknown = member_on(&rt, &p, "w3", MemberRole::Worker, "claude", None, None);
    let ambiguous = member_on(&rt, &p, "w4", MemberRole::Worker, "claude", Some("opusplan"), None);
    for member in [&unknown, &ambiguous] {
        let refused = rt.refused(member.id, &quota_at(NOW, None), NOW_EPOCH);
        rt.record_refusal_cooldown(member.id, refused.cooldown());
        assert_eq!(rt.clear_bucket_cooldown(member.id), [member.id]);
        assert_eq!(rest_of(&rt, &opus), None);
        assert_eq!(rest_of(&rt, &fable), None);
    }
    for words in ["Your credit balance is too low", "You've hit your weekly limit", "You've hit your session limit"] {
        let raw = cf_harness::Claude.status_refusal(words, NOW).unwrap();
        let refused = rt.refused(opus.id, &raw, NOW_EPOCH);
        assert_eq!(refused.scope, QuotaScope::Account);
        rt.record_refusal_cooldown(opus.id, refused.cooldown());
        for member in [&opus, &fable, &unknown, &ambiguous] {
            assert_eq!(rest_of(&rt, member).unwrap().1, refused.reason);
        }
        assert_eq!(rt.clear_bucket_cooldown(fable.id).len(), 4);
    }
}

#[tokio::test]
async fn claude_legacy_long_rests_are_neither_shortened_nor_cleared_across_models() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let opus = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", Some("opus"), None);
    let fable = member_on(&rt, &p, "fe2", MemberRole::Frontend, "claude", Some("fable"), None);
    let manual = member_on(&rt, &p, "w2", MemberRole::Worker, "claude", Some("opus"), None);
    let account = member_on(&rt, &p, "w3", MemberRole::Worker, "claude", Some("opus"), None);
    rt.board.record_cooldown(manual.id, NOW + MANUAL_COOLDOWN_MS, "switched to backup by you").unwrap();
    rt.board.record_cooldown(account.id, NOW + MAX_ACCOUNT_COOLDOWN_MS, "account out of credit").unwrap();
    let legacy = (NOW + 68 * MAX_ACCOUNT_COOLDOWN_MS, "quota reached; resets in about 68 h 0 min".to_owned());
    for member in [&opus, &fable] {
        rt.board.record_cooldown(member.id, legacy.0, &legacy.1).unwrap();
    }
    let refused = rt.refused(fable.id, &quota_at(NOW, None), NOW_EPOCH);
    rt.record_refusal_cooldown(fable.id, refused.cooldown());
    assert_eq!(rest_of(&rt, &opus), Some(legacy.clone()));
    assert_eq!(rt.clear_bucket_cooldown(opus.id), [opus.id]);
    assert_eq!(rest_of(&rt, &fable), Some(legacy));
    assert_eq!(rest_of(&rt, &account).unwrap().1, "account out of credit");
    assert_eq!(rest_of(&rt, &manual).unwrap().1, "switched to backup by you");
}
