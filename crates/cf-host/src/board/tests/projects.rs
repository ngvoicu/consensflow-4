//! Projects paused, removed and readied for an update; operation receipts, a retried accept, and
//! the board's clocks.

use super::*;

#[tokio::test]
async fn member_start_refuses_chief_and_lead_while_project_is_paused() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let project_dir = tmp.path().join("paused-proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd { dir: project_dir.to_string_lossy().into_owned(), name: Some("p".into()) },
    )
    .unwrap();
    rt.handle(None, Some("p"), None, None, BoardCall::ProjectClose).unwrap();
    for (name, role) in [("chief", MemberRole::Chief), ("lead1", MemberRole::Lead)] {
        rt.handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::MemberAdd {
                name: name.into(),
                role,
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
    }
    let lead = rt.board.ledger().member_by_name(1, "lead1").unwrap().unwrap();
    rt.board.ledger().member_set_stopped(lead.id, true).unwrap();

    for name in ["chief", "lead1"] {
        let err = rt
            .handle(None, Some("p"), None, None, BoardCall::MemberStart { name: name.into() })
            .expect_err("coordinators must not be individually startable while the project is paused");
        assert!(err.to_string().contains("paused"), "{name}: {err}");
    }
    // Stopped flag on lead1 must remain untouched after refusal, and no panes spawned.
    assert!(rt.board.ledger().member(lead.id).unwrap().unwrap().stopped);
    assert!(rt.slots().values().all(|slot| slot.live.is_none()));
}

#[tokio::test]
async fn project_remove_clears_all_rows_and_launches_without_touching_project_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(20_000)));
    let dir_a = tmp.path().join("proj-a");
    let dir_b = tmp.path().join("proj-b");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    let keep_file = dir_a.join("keep.txt");
    std::fs::write(&keep_file, "important code").unwrap();

    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd { dir: dir_a.to_string_lossy().into_owned(), name: Some("alpha".into()) },
    )
    .unwrap();
    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd { dir: dir_b.to_string_lossy().into_owned(), name: Some("beta".into()) },
    )
    .unwrap();
    for (name, role, tier) in [("chief", MemberRole::Chief, None), ("w1", MemberRole::Worker, Some(Tier::Standard))] {
        rt.handle(
            None,
            Some("alpha"),
            None,
            None,
            BoardCall::MemberAdd {
                name: name.into(),
                role,
                tier,
                harness: "mock".into(),
                model: None,
                effort: None,
                read: None,
                args: Vec::new(),
                own_hands: None,
            },
        )
        .unwrap();
    }
    rt.handle(
        None,
        Some("alpha"),
        None,
        None,
        BoardCall::MemberBackup {
            of: "w1".into(),
            name: Some("w1-bak".into()),
            harness: "mock".into(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
        },
    )
    .unwrap();
    let w1 = rt.board.ledger().member_by_name(1, "w1").unwrap().unwrap();
    // Create T-1, archive conversation + said line, create continued T-2 (--after T-1), plus a threaded message.
    rt.handle(
        None,
        Some("alpha"),
        None,
        None,
        BoardCall::TaskNew {
            title: "First".into(),
            brief: "Do first".into(),
            assignee: Some("w1".into()),
            tier: None,
            role: None,
            needs: None,
            after: None,
            for_feature: None,
        },
    )
    .unwrap();
    rt.board.ledger().conversation_set(w1.id, Some(1), "mock", "sess-a1", 20_100).unwrap();
    rt.board
        .ledger()
        .said_copy(
            &cf_ledger::SaidCopy {
                member_id: w1.id,
                harness: "mock",
                conversation: "sess-a1",
                lines: Some(&[cf_ledger::SaidLine {
                    id: 0,
                    who: cf_ledger::Sayer::Agent,
                    text: "hello".into(),
                    at_ms: Some(20_150),
                }]),
                from_start: true,
                missing: None,
            },
            20_160,
        )
        .unwrap();
    rt.board.task_finish(&Caller::Member(w1.clone()), Some(1), "done 1").unwrap();
    rt.board.accepted(1).unwrap();
    rt.handle(
        None,
        Some("alpha"),
        None,
        None,
        BoardCall::TaskNew {
            title: "Second".into(),
            brief: "Continue".into(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: Some("T-1".into()),
            for_feature: None,
        },
    )
    .unwrap();
    let q = rt.board.ask(&Caller::Member(w1.clone()), Some(2), "Question?").unwrap();
    let alpha = rt.board.ledger().project_by_slug("alpha").unwrap().unwrap();
    rt.board.answer(&Caller::Person, &alpha, q.id, "Answer.").unwrap();

    // Seed per-project launches folder to confirm host cleans it up.
    let launch_alpha = tmp.path().join("launches").join("alpha").join("w1.T-2");
    std::fs::create_dir_all(&launch_alpha).unwrap();
    std::fs::write(launch_alpha.join("role.md"), "brief").unwrap();

    // A team member (non-person) cannot remove a project.
    let denied = rt.board.project_remove(&Caller::Member(w1.clone()), &alpha);
    assert!(denied.is_err(), "members must not be allowed to remove projects");

    // Person removes `alpha`: succeeds, removes launch dir & all ledger rows, leaves `dir_a` and `beta` intact.
    let reply = rt.handle(None, Some("alpha"), None, None, BoardCall::ProjectRemove).unwrap();
    let BoardReply::ProjectRemoved { project, all_ended, .. } = reply else {
        panic!("expected ProjectRemoved, got {reply:?}");
    };
    assert_eq!(project.slug, "alpha");
    assert!(all_ended);
    let remaining: Vec<String> = rt.board.ledger().projects().unwrap().into_iter().map(|p| p.slug).collect();
    assert_eq!(remaining, vec!["beta"]);
    assert!(!tmp.path().join("launches").join("alpha").exists(), "host launch folder should be removed");
    assert_eq!(std::fs::read_to_string(&keep_file).unwrap(), "important code", "project folder on disk untouched");
}

/// `UPD-17`: what a restart of the host would cut, over every project, from live terminals only.
#[cfg(unix)]
#[tokio::test]
async fn update_readiness_lists_busy_live_terminals_and_open_or_live_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    for slug in ["demo", "shut", "shut-live"] {
        let dir = tmp.path().join(slug);
        std::fs::create_dir_all(&dir).unwrap();
        rt.handle(
            None,
            None,
            None,
            None,
            BoardCall::ProjectAdd { dir: dir.to_string_lossy().into_owned(), name: Some(slug.into()) },
        )
        .unwrap();
    }
    rt.handle(None, Some("shut"), None, None, BoardCall::ProjectClose).unwrap();
    rt.handle(None, Some("shut-live"), None, None, BoardCall::ProjectClose).unwrap();
    let add = |project: &str, name: &str| {
        rt.handle(
            None,
            Some(project),
            None,
            None,
            BoardCall::MemberAdd {
                name: name.into(),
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
        let project = rt.board.ledger().project_by_slug(project).unwrap().unwrap();
        rt.board.ledger().member_by_name(project.id, name).unwrap().unwrap()
    };
    let members: Vec<Member> = ["idle", "turn", "cmd", "settling", "dead"].iter().map(|n| add("demo", n)).collect();
    let parked = add("shut-live", "parked");

    // Nothing live yet: no blockers; only the projects that are not paused are open.
    let ready = rt.update_readiness().unwrap();
    assert_eq!(ready, UpdateReadiness { active_turns: 0, blockers: Vec::new(), open_projects: vec!["demo".into()] });

    let alive_pane = || {
        let mut cfg = PaneConfig::new("/bin/sleep", tmp.path().to_string_lossy().into_owned());
        cfg.args = vec!["30".to_owned()];
        cfg.inherit = Some(Vec::new());
        rt.panes.spawn(cfg).unwrap()
    };
    let at_rest = || {
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        telling
    };
    let mut in_turn = at_rest();
    in_turn.status(0, Some(ProgramState::Working));
    let settling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
    let now = rt.uptime_ms().as_u64();
    assert!(at_rest().at_rest(now) && !settling.at_rest(now) && in_turn.in_turn());

    let mut spawned = Vec::new();
    let mut put = |member: &Member, task: Option<i64>, telling: Telling, command_running: bool, alive: bool| {
        let pane_id = if alive { alive_pane() } else { format!("gone-{}", member.name) };
        spawned.push(pane_id.clone());
        let mut live = dummy_live_pane(&pane_id, &format!("g-{}", member.name), telling);
        live.command_running = command_running;
        rt.slots().insert(PaneKey { member: member.id, task }, TerminalSlot { live: Some(live), ..Default::default() });
    };
    put(&members[0], Some(1), at_rest(), false, true);
    put(&members[1], Some(2), in_turn, false, true);
    put(&members[2], Some(3), at_rest(), true, true);
    put(&members[3], Some(4), settling, false, true);
    // A terminal whose pane is no longer held: nothing of it is cut by a restart.
    put(&members[4], Some(5), Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0), false, false);
    // A paused project's terminal still runs, at rest: the project is still open.
    put(&parked, None, at_rest(), false, true);

    let ready = rt.update_readiness().unwrap();
    let blocker = |member: &str, task: &str, reason: &str| cf_proto::UpdateBlocker {
        project_slug: "demo".into(),
        project_name: "demo".into(),
        member: member.into(),
        task: Some(task.into()),
        reason: reason.into(),
    };
    assert_eq!(
        ready,
        UpdateReadiness {
            active_turns: 3,
            blockers: vec![
                blocker("cmd", "T-3", "command running"),
                blocker("settling", "T-4", "settling / not at rest"),
                blocker("turn", "T-2", "turn in progress"),
            ],
            open_projects: vec!["demo".into(), "shut-live".into()],
        }
    );
    assert_eq!(ready.active_turns as usize, ready.blockers.len());

    // Its pane ended: the paused project is no longer open.
    let parked_pane = spawned.last().unwrap().clone();
    assert!(rt.panes.kill(&parked_pane));
    let ready = rt.update_readiness().unwrap();
    assert_eq!(ready.open_projects, vec!["demo".to_owned()]);
    for pane_id in spawned {
        rt.panes.kill(&pane_id);
    }
}

/// Operation receipts are kept for `RECEIPT_TTL_MS` by the board clock: older ones are
/// deleted, on the first delivery pass of a host and then at most once an hour.
#[tokio::test]
async fn operation_receipts_older_than_their_ttl_are_pruned_by_the_board_clock() {
    let tmp = tempfile::tempdir().unwrap();
    let now = RECEIPT_TTL_MS + 1_000_000;
    let clock = Arc::new(ManualClock::at(now));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let ledger = rt.board.ledger();
    let put = |op: &str, at: u64| ledger.operation_receipt_put("scope", op, "digest", "{}", at).unwrap();
    let kept = |op: &str| ledger.operation_receipt_get("scope", op).unwrap().is_some();
    let cutoff = now - RECEIPT_TTL_MS;
    put("older", cutoff - 1);
    put("at-the-ttl", cutoff);
    put("new", now);

    assert_eq!(rt.prune_expired_receipts(), 1);
    assert!(!kept("older"));
    assert!(kept("at-the-ttl") && kept("new"));
    clock.advance(1);
    assert_eq!(rt.prune_expired_receipts(), 1);
    assert!(!kept("at-the-ttl") && kept("new"));

    // The first pass of this host prunes; the next, within the hour, does not.
    put("old-1", 1);
    rt.prune_receipts_when_due();
    assert!(!kept("old-1"));
    put("old-2", 1);
    rt.prune_receipts_when_due();
    assert!(kept("old-2"));
}

/// The board's two clocks saturate rather than wrap: a span from a later time is none, and a time
/// pushed past the end stays at it.
#[test]
fn epoch_and_uptime_ms_saturate_at_both_ends() {
    let (early, late) = (EpochMs::from_raw(1_000), EpochMs::from_raw(4_000));
    assert_eq!(late.saturating_sub(early), 3_000);
    assert_eq!(early.saturating_sub(late), 0);
    assert_eq!(early.saturating_sub_ms(5_000), EpochMs::from_raw(0));
    assert_eq!(EpochMs::from_raw(u64::MAX - 1).saturating_add_ms(10).as_u64(), u64::MAX);
    assert!(early < late && EpochMs::default() == EpochMs::from_raw(0));

    let (early, late) = (UptimeMs::from_raw(10), UptimeMs::from_raw(25));
    assert_eq!(late.saturating_sub(early), 15);
    assert_eq!(early.saturating_sub(late), 0);
    assert_eq!(early.saturating_sub_ms(11), UptimeMs::from_raw(0));
    assert_eq!(late.saturating_add_ms(u64::MAX), UptimeMs::from_raw(u64::MAX));
}

#[tokio::test]
async fn reassigning_a_lined_task_starts_it_once_when_its_needs_are_met() {
    use cf_ledger::Party;
    use cf_proto::{MessageKind, TaskState};

    #[derive(Default)]
    struct Starts(std::sync::Mutex<Vec<PathBuf>>);
    impl Harness for Starts {
        fn id(&self) -> &'static str {
            "mock"
        }
        fn flags(&self) -> &'static [Flag] {
            &[]
        }
        fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
            self.0.lock().unwrap().push(member.launch_dir.to_owned());
            MockHarness("mock").launch(member)
        }
    }

    for needs_a in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let starts = Arc::new(Starts::default());
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![starts.clone()]);
        let p = project_of(&rt, tmp.path(), "p");
        let ledger = rt.board.ledger();
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
        let old = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
        let new = member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None, None);
        ledger.run_grant_issue("rg-chief", chief.id, None, 1, NOW).unwrap();
        let live = dummy_live_pane("chief-pane", "rg-chief", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
        rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });
        let call = |op| rt.handle(Some("rg-chief"), Some("p"), None, None, op).unwrap();
        let create = |title: &str, needs| {
            call(BoardCall::TaskNew {
                title: title.into(),
                brief: "Build it".into(),
                assignee: Some("w1".into()),
                tier: None,
                role: None,
                needs,
                after: None,
                for_feature: None,
            })
        };
        create("A", None);
        // Consume A's assignment so that delivery below can only start B.
        rt.board.inbox(&Caller::Member(old.clone()), &p).unwrap();
        create("B", needs_a.then(|| vec!["T-1".into()]));
        let check = |state, member| {
            let b = ledger.task(2).unwrap().unwrap();
            assert_eq!((b.id, b.state, b.assignee), (2, state, Some(member)));
            assert_eq!(ledger.task_dependencies_of(2).unwrap(), if needs_a { vec![1] } else { vec![] });
        };
        check(TaskState::Lined, old.id);
        assert!(ledger.open_task_of(new.id).unwrap().is_none());
        let pass = || {
            rt.board.give_all_in_line().unwrap();
            rt.deliver();
        };
        call(BoardCall::TaskAssign { task_id: "T-2".into(), member: "w2".into() });
        if needs_a {
            check(TaskState::Lined, new.id);
            pass();
            check(TaskState::Lined, new.id);
            // Only A's original assignment, no assignment for B or notice to anyone.
            let messages = ledger.messages_of(p.id).unwrap();
            assert_eq!(messages.len(), 1);
            assert_eq!((messages[0].kind, messages[0].task_id), (MessageKind::Task, Some(1)));
            assert!(starts.0.lock().unwrap().is_empty());
            rt.board.task_finish(&Caller::Member(old.clone()), Some(1), "done").unwrap();
            rt.board.inbox(&Caller::Member(chief.clone()), &p).unwrap();
            pass();
            check(TaskState::Lined, new.id);
            assert_eq!(ledger.messages_of(p.id).unwrap().len(), 2, "only A's assignment and result");
            assert!(starts.0.lock().unwrap().is_empty());
            call(BoardCall::TaskAccept { task_id: "T-1".into() });
            assert!(ledger.open_task_of(old.id).unwrap().is_none());
        }
        // With no need, the move itself must give B out even while w1 holds A.
        check(TaskState::Queued, new.id);
        rt.deliver();
        let dir = rt.launch_dir(&p, &new, PaneKey { member: new.id, task: Some(2) });
        assert_eq!(starts.0.lock().unwrap().as_slice(), std::slice::from_ref(&dir));
        rt.board.inbox(&Caller::Member(new.clone()), &p).unwrap();
        pass();
        let messages = ledger.messages_of(p.id).unwrap();
        let given = messages.iter().filter(|m| m.kind == MessageKind::Task && m.task_id == Some(2));
        assert_eq!(given.map(|m| m.to).collect::<Vec<_>>(), [Party::Member(new.id)]);
        assert_eq!(starts.0.lock().unwrap().as_slice(), [dir]);
    }
}

/// An accept retried with its `op_id` while the first try still holds the board's turn (the task
/// finished, its terminal being ended, its receipt not yet written) waits for that turn and is
/// given the first try's reply, where the look before the turn alone would refuse it as finished.
/// Without an `op_id`, or with another, it is refused.
#[tokio::test]
async fn an_accept_retried_with_its_op_id_while_the_first_holds_the_turn_gets_the_first_reply() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let w = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let task_new = BoardCall::TaskNew {
        title: "Build".into(),
        brief: "Go".into(),
        assignee: Some("w1".into()),
        tier: None,
        role: None,
        needs: None,
        after: None,
        for_feature: None,
    };
    rt.handle(None, Some("p"), None, None, task_new).unwrap();
    rt.board.task_finish(&Caller::Member(w.clone()), Some(1), "done").unwrap();
    let accept = BoardCall::TaskAccept { task_id: "T-1".into() };

    // The first try, under the board's turn: the task is finished, and its terminal is being ended.
    let turn = rt.turn.lock().unwrap();
    let finished = rt.board.accepted(1).unwrap();
    let retried = {
        let (rt, accept) = (Arc::clone(&rt), accept.clone());
        std::thread::spawn(move || rt.handle(None, Some("p"), None, Some("op-1"), accept))
    };
    std::thread::sleep(Duration::from_millis(200));
    assert!(!retried.is_finished(), "the retry waits for the first try's turn, not refused as finished");
    // The first try's receipt, written before it lets the turn go.
    let first = BoardReply::Accept { task: rt.board.task_view(&finished).unwrap() };
    rt.board
        .ledger()
        .operation_receipt_put(
            &dispatch::caller_scope(&Caller::Person),
            "op-1",
            &dispatch::request_digest(Some("p"), &accept),
            &serde_json::to_string(&first).unwrap(),
            rt.board.now(),
        )
        .unwrap();
    drop(turn);
    assert_eq!(retried.join().unwrap().unwrap(), first);

    for op_id in [None, Some("op-2")] {
        let again = rt.handle(None, Some("p"), None, op_id, accept.clone());
        assert!(matches!(&again, Err(BoardError::Refused(why)) if why.contains("is finished")), "{op_id:?}: {again:?}");
    }
}

/// A note from the board to the person in `p`, unread.
fn note_for_person(rt: &BoardRuntime, p: &cf_ledger::Project, body: &str) -> cf_ledger::Message {
    let note = cf_ledger::NewMessage {
        project_id: p.id,
        to: Party::Person,
        from: Party::Board,
        task_id: None,
        kind: cf_proto::MessageKind::Note,
        body,
        reply_to: None,
    };
    rt.board.ledger().message_add(&note, NOW).unwrap()
}

/// Whether each change of `slug`'s board announced since last asked was one the list of
/// projects shows.
fn listed_of(rx: &mut tokio::sync::broadcast::Receiver<(String, u64, bool)>, slug: &str) -> Vec<bool> {
    std::iter::from_fn(|| rx.try_recv().ok()).filter(|(of, _, _)| of == slug).map(|(_, _, listed)| listed).collect()
}

/// What waits for the person in a project (messages unread, Counsel drafts to approve) is shown
/// with the project to the person alone, and not at all where nothing waits.
#[tokio::test]
async fn what_waits_for_the_person_in_a_project_is_shown_to_the_person_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None, None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let members = [&chief, &counsel, &w1].map(|member| Caller::Member(member.clone()));
    assert_eq!(rt.project_shown(&p, &Caller::Person).inbox_for_you, None);

    note_for_person(&rt, &p, "One for you.");
    let draft = rt.board.say(&Caller::Member(counsel.clone()), &p, "chief", "A draft.").unwrap();
    assert_eq!(draft.withheld, Some(cf_proto::Withheld::Pending));
    assert_eq!(rt.project_shown(&p, &Caller::Person).inbox_for_you, Some(2));
    for member in &members {
        assert_eq!(rt.project_shown(&p, member).inbox_for_you, None, "{member:?}");
    }
    let BoardReply::Projects { projects } = rt.handle(None, None, None, None, BoardCall::ProjectList).unwrap() else {
        panic!("expected Projects");
    };
    assert_eq!(projects.iter().map(|shown| shown.inbox_for_you).collect::<Vec<_>>(), vec![Some(2)]);
}

#[tokio::test]
async fn dismissing_one_question_refreshes_both_counts_and_replays_after_reopening() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let key = PaneKey::own(chief.id);
    rt.slots().entry(key).or_default().failed_starts = START_TRIES;
    let asker = Caller::Member(chief);
    let one = rt.board.ask(&asker, None, "First?").unwrap();
    let two = rt.board.ask(&asker, None, "Second?").unwrap();
    let before = rt.view(&p, &Caller::Person).unwrap();
    assert_eq!((before.unread_for_you, before.project.inbox_for_you), (2, Some(2)));
    let mut rx = rt.subscribe();
    let dismiss = |id| BoardCall::QuestionDismiss { message_id: cf_proto::board::message_label(id) };
    let op = Some("dismiss-one");
    let project = Some("p");

    // A failed receipt rolls back the read and publishes no change to the project list.
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch(
        "CREATE TRIGGER no_receipt BEFORE INSERT ON operation_receipts BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    )
    .unwrap();
    assert!(rt.handle(None, project, None, op, dismiss(one.id)).is_err());
    assert_eq!(rt.view(&p, &Caller::Person).unwrap(), before);
    assert!(listed_of(&mut rx, "p").is_empty());
    sql.execute_batch("DROP TRIGGER no_receipt;").unwrap();
    drop(sql);

    let reply = rt.handle(None, project, None, op, dismiss(one.id)).unwrap();
    let BoardReply::Message { message } = &reply else { panic!("expected the original question") };
    assert_eq!(message.id, cf_proto::board::message_label(one.id));
    assert!(message.read_at_ms.is_some());
    assert_eq!(listed_of(&mut rx, "p"), [true]);
    assert_eq!(rt.slots()[&key].failed_starts, START_TRIES);
    drop(rt);

    let (rt, _) = file_runtime(tmp.path());
    let mut rx = rt.subscribe();
    assert_eq!(rt.handle(None, project, None, op, dismiss(one.id)).unwrap(), reply);
    assert!(rt.handle(None, project, None, op, dismiss(two.id)).is_err());
    assert!(rt.handle(None, project, None, Some("fresh"), dismiss(one.id)).is_err());
    assert!(listed_of(&mut rx, "p").is_empty());
    let after = rt.view(&p, &Caller::Person).unwrap();
    assert_eq!((after.unread_for_you, after.project.inbox_for_you), (1, Some(1)));
    assert_eq!(rt.board.inbox(&Caller::Person, &p).unwrap(), std::slice::from_ref(&two));
    let history = rt.board.for_you(&Caller::Person, &p).unwrap();
    assert_eq!(history, [cf_ledger::Message { read_at_ms: message.read_at_ms, ..one }, two]);
}

#[tokio::test]
async fn question_dismiss_refuses_members_wrong_projects_and_invalid_labels_without_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let _other = project_of(&rt, tmp.path(), "other");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let ledger = rt.board.ledger();
    ledger.run_grant_issue("rg-chief", chief.id, None, 1, NOW).unwrap();
    let question = rt.board.ask(&Caller::Member(chief), None, "Private?").unwrap();
    let dismiss = BoardCall::QuestionDismiss { message_id: cf_proto::board::message_label(question.id) };
    let mut rx = rt.subscribe();
    let op = Some("refused");
    let member = rt.handle(Some("rg-chief"), Some("p"), None, op, dismiss.clone());
    assert!(matches!(member, Err(BoardError::NotAllowed(_))));
    for (project, call) in [
        (None, dismiss.clone()),
        (Some("other"), dismiss),
        (Some("p"), BoardCall::QuestionDismiss { message_id: "T-1".to_owned() }),
    ] {
        let err = rt.handle(None, project, None, op, call).unwrap_err();
        assert!(matches!(err, BoardError::NotFound(_)), "{err}");
        assert!(!err.to_string().contains(&question.body));
    }
    assert!(rx.try_recv().is_err());
    assert!(ledger.operation_receipt_get("person", "refused").unwrap().is_none());
    assert_eq!(ledger.messages_of(p.id).unwrap(), [question]);
}

/// A change of what waits for the person in a project is announced as one the list of projects
/// shows, both ways; a change that leaves it as it was is not. A count shown first (as after the
/// host starts) is no change, and a look between a change and its announcement does not swallow
/// it. A project removed is forgotten.
#[tokio::test]
async fn a_change_of_what_waits_for_the_person_is_one_the_list_of_projects_shows() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let _chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None, None);
    let mut rx = rt.subscribe();
    let unchanged = |rx: &mut tokio::sync::broadcast::Receiver<(String, u64, bool)>| {
        rt.touched(&p);
        let listed = listed_of(rx, "p");
        assert!(!listed.is_empty() && listed.iter().all(|listed| !listed), "{listed:?}");
    };
    let changed = |rx: &mut tokio::sync::broadcast::Receiver<(String, u64, bool)>| {
        let listed = listed_of(rx, "p");
        assert!(listed.iter().any(|listed| *listed), "{listed:?}");
    };

    // Nothing waits, as before: 0 -> 0.
    unchanged(&mut rx);
    // 0 -> 1: a note for the person.
    note_for_person(&rt, &p, "One for you.");
    rt.touched(&p);
    changed(&mut rx);
    unchanged(&mut rx);
    // 1 -> 2: a Counsel draft to approve.
    let draft = rt.board.say(&Caller::Member(counsel.clone()), &p, "chief", "A draft.").unwrap();
    rt.touched(&p);
    changed(&mut rx);
    // 2 -> 1: the person reads; 1 -> 0: the person declines the draft.
    rt.handle(None, Some("p"), None, None, BoardCall::Inbox).unwrap();
    changed(&mut rx);
    let decline = BoardCall::MessageDecline { message_id: cf_proto::board::message_label(draft.id), reason: None };
    rt.handle(None, Some("p"), None, None, decline).unwrap();
    changed(&mut rx);
    unchanged(&mut rx);
    // 0 -> 2 -> 0 in one change each.
    note_for_person(&rt, &p, "Two.");
    note_for_person(&rt, &p, "Three.");
    rt.touched(&p);
    changed(&mut rx);
    rt.handle(None, Some("p"), None, None, BoardCall::Inbox).unwrap();
    changed(&mut rx);

    // A count shown first is kept: no change at the next announcement.
    rt.last_inbox_for_you.lock().unwrap().clear();
    note_for_person(&rt, &p, "Four.");
    assert_eq!(rt.project_shown(&p, &Caller::Person).inbox_for_you, Some(1));
    unchanged(&mut rx);
    // A look between a change and its announcement shows it, and leaves it to be announced.
    note_for_person(&rt, &p, "Five.");
    assert_eq!(rt.project_shown(&p, &Caller::Person).inbox_for_you, Some(2));
    rt.touched(&p);
    changed(&mut rx);

    // A project removed is forgotten.
    let q = project_of(&rt, tmp.path(), "q");
    note_for_person(&rt, &q, "For q.");
    rt.touched(&q);
    assert_eq!(rt.last_inbox_for_you.lock().unwrap().get(&q.id), Some(&1));
    rt.handle(None, Some("q"), None, None, BoardCall::ProjectRemove).unwrap();
    assert!(!rt.last_inbox_for_you.lock().unwrap().contains_key(&q.id));
    assert_eq!(rt.last_inbox_for_you.lock().unwrap().get(&p.id), Some(&2));
}
