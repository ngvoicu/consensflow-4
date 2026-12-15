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
        BoardCall::ProjectAdd {
            dir: project_dir.to_string_lossy().into_owned(),
            name: Some("p".into()),
            new_project: false,
        },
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
        BoardCall::ProjectAdd {
            dir: dir_a.to_string_lossy().into_owned(),
            name: Some("alpha".into()),
            new_project: false,
        },
    )
    .unwrap();
    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd {
            dir: dir_b.to_string_lossy().into_owned(),
            name: Some("beta".into()),
            new_project: false,
        },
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
            BoardCall::ProjectAdd {
                dir: dir.to_string_lossy().into_owned(),
                name: Some(slug.into()),
                new_project: false,
            },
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
        live.set_command_running(command_running);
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

/// What a start of a terminal was given: the folder it runs in, its own launch folder, and the
/// grant its agent calls the board with.
#[derive(Debug, Clone)]
struct Launched {
    cwd: PathBuf,
    launch_dir: PathBuf,
    grant: String,
}

/// The mock harness, keeping what each of its starts was given.
#[derive(Default)]
struct Starts(std::sync::Mutex<Vec<Launched>>);

impl Starts {
    fn launch_dirs(&self) -> Vec<PathBuf> {
        self.0.lock().unwrap().iter().map(|start| start.launch_dir.clone()).collect()
    }

    /// The start made in `launch_dir`.
    fn in_dir(&self, launch_dir: &Path) -> Launched {
        let starts = self.0.lock().unwrap();
        starts.iter().find(|start| start.launch_dir == launch_dir).cloned().unwrap_or_else(|| panic!("{starts:?}"))
    }
}

impl Harness for Starts {
    fn id(&self) -> &'static str {
        "mock"
    }
    fn flags(&self) -> &'static [Flag] {
        &[]
    }
    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let grant = member.agent_env.iter().find(|(name, _)| name == "CF4_MEMBER").map(|(_, grant)| grant.clone());
        self.0.lock().unwrap().push(Launched {
            cwd: member.cwd.to_owned(),
            launch_dir: member.launch_dir.to_owned(),
            grant: grant.unwrap_or_default(),
        });
        MockHarness("mock").launch(member)
    }
}

#[tokio::test]
async fn reassigning_a_lined_task_starts_it_once_when_its_needs_are_met() {
    use cf_ledger::Party;
    use cf_proto::{MessageKind, TaskState};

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
            call(BoardCall::TaskAccept { task_id: "T-1".into(), outcome: None });
            assert!(ledger.open_task_of(old.id).unwrap().is_none());
        }
        // With no need, the move itself must give B out even while w1 holds A.
        check(TaskState::Queued, new.id);
        rt.deliver();
        let dir = rt.launch_dir(&p, &new, PaneKey { member: new.id, task: Some(2) });
        assert_eq!(starts.launch_dirs(), std::slice::from_ref(&dir));
        rt.board.inbox(&Caller::Member(new.clone()), &p).unwrap();
        pass();
        let messages = ledger.messages_of(p.id).unwrap();
        let given = messages.iter().filter(|m| m.kind == cf_proto::MessageKind::Task && m.task_id == Some(2));
        assert_eq!(given.map(|m| m.to).collect::<Vec<_>>(), [Party::Member(new.id)]);
        assert_eq!(starts.launch_dirs(), [dir]);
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
    let accept = BoardCall::TaskAccept { task_id: "T-1".into(), outcome: None };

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

/// `BCC-03`: an edit is a durable change kept with its receipt: sent again with its `op_id`, it is
/// given its first reply and done once, though the task it let go is given out by then; without
/// it, the same edit is refused, as the task is no longer before dispatch. `task show` alone
/// names who owns the task, and whether its caller does (`BCC-04`).
#[tokio::test]
async fn a_task_edit_retried_with_its_op_id_is_done_once_and_task_show_names_its_owner() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let w = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let task_new = |title: &str, assignee: Option<&str>, needs: Option<Vec<String>>| BoardCall::TaskNew {
        title: title.into(),
        brief: "Go".into(),
        assignee: assignee.map(str::to_owned),
        tier: None,
        role: None,
        needs,
        after: None,
        for_feature: None,
    };
    rt.handle(None, Some("p"), None, None, task_new("Need", None, None)).unwrap();
    rt.handle(None, Some("p"), None, None, task_new("Dep", Some("w1"), Some(vec!["T-1".into()]))).unwrap();
    rt.handle(None, Some("p"), None, None, BoardCall::TaskCancel { task_id: "T-1".into(), reason: None }).unwrap();
    let show = || match rt.handle(None, Some("p"), None, None, BoardCall::TaskShow { task_id: Some("T-2".into()) }) {
        Ok(BoardReply::Task { task }) => task,
        other => panic!("{other:?}"),
    };
    let before = show();
    assert_eq!(
        (before.state, before.cancelled_needs.as_slice()),
        (cf_proto::TaskState::Lined, ["T-1".to_owned()].as_slice())
    );
    assert_eq!((before.owner.as_deref(), before.caller_owns), (Some(cf_proto::board::PERSON), true));

    let edit = BoardCall::TaskEdit { task_id: "T-2".into(), brief: Some("Fixed".into()), needs: Some(Vec::new()) };
    let first = rt.handle(None, Some("p"), None, Some("op-edit"), edit.clone()).unwrap();
    let BoardReply::Task { task } = &first else { panic!("{first:?}") };
    assert_eq!((task.state, task.brief.as_str(), task.needs.as_ref()), (cf_proto::TaskState::Queued, "Fixed", None));
    assert_eq!((task.owner.as_ref(), task.cancelled_needs.len()), (None, 0), "only task show names its owner");
    assert_eq!(rt.handle(None, Some("p"), None, Some("op-edit"), edit.clone()).unwrap(), first);
    let again = rt.handle(None, Some("p"), None, None, edit);
    assert!(matches!(&again, Err(BoardError::Refused(why)) if why.contains("T-2 is not read yet")), "{again:?}");
    let given: Vec<_> = rt
        .board
        .ledger()
        .messages_of(p.id)
        .unwrap()
        .into_iter()
        .filter(|m| m.kind == cf_proto::MessageKind::Task && m.task_id == Some(2))
        .map(|m| m.to)
        .collect();
    assert_eq!(given, [Party::Member(w.id)]);
}

/// The team each board in a shared folder is started with: the same names on every board.
const TEAM: [&str; 5] = ["chief", "lead1", "w1", "w1-backup", "counsel"];

/// Starts a board named `slug` in `dir` with [`TEAM`] on the mock harness, as New Project does.
fn start_board(
    rt: &Arc<BoardRuntime>,
    dir: &Path,
    slug: &str,
    specs: Option<cf_proto::SpecsOverride>,
) -> cf_ledger::Project {
    let spec = |name: &str, role, backup_of: Option<&str>| cf_proto::board::MemberSpec {
        name: name.into(),
        role,
        harness: "mock".into(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        own_hands: false,
        tier: None,
        backup_of: backup_of.map(str::to_owned),
    };
    let members = vec![
        spec("chief", MemberRole::Chief, None),
        spec("lead1", MemberRole::Lead, None),
        spec("w1", MemberRole::Worker, None),
        spec("w1-backup", MemberRole::Worker, Some("w1")),
        spec("counsel", MemberRole::Counsel, None),
    ];
    let call =
        BoardCall::ProjectStart { dir: dir.to_string_lossy().into_owned(), name: Some(slug.into()), members, specs };
    let reply = rt.handle(None, None, None, None, call).unwrap();
    let BoardReply::ProjectStarted { project, chief_failed, not_started } = reply else { panic!("{reply:?}") };
    assert_eq!((project.slug.as_str(), chief_failed, not_started), (slug, None, Vec::new()));
    rt.board.ledger().project_by_slug(slug).unwrap().unwrap()
}

/// `key`'s terminal at rest under `grant`, standing in for the one started: the run its
/// member's calls come from.
fn calls_from(rt: &BoardRuntime, key: PaneKey, grant: &str) {
    let live = dummy_live_pane(grant, grant, Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
}

/// The number of a board label (`T-7`, `m-12`).
fn number(label: &str) -> i64 {
    label.split_once('-').and_then(|(_, n)| n.parse().ok()).unwrap_or_else(|| panic!("{label}"))
}

fn task_for_w1(title: &str) -> BoardCall {
    BoardCall::TaskNew {
        title: title.into(),
        brief: "Build it.".into(),
        assignee: Some("w1".into()),
        tier: None,
        role: None,
        needs: None,
        after: None,
        for_feature: None,
    }
}

fn history_of(rt: &Arc<BoardRuntime>, project: &str, member: &str) -> String {
    let call = BoardCall::History {
        message_id: None,
        of: Some(member.into()),
        page: None,
        find: None,
        tools: false,
        before: None,
        limit: None,
    };
    match rt.handle(None, Some(project), None, None, call).unwrap() {
        BoardReply::History { text, .. } => text,
        other => panic!("{other:?}"),
    }
}

/// `words` said in `member`'s conversation `name`, as the board copies it from its record.
fn said_in(ledger: &Ledger, member: &cf_ledger::Member, task: Option<i64>, name: &str, words: &str) {
    ledger.conversation_set(member.id, task, "mock", name, NOW).unwrap();
    let lines = [cf_ledger::SaidLine { id: 0, who: cf_ledger::Sayer::Agent, text: words.into(), at_ms: Some(NOW) }];
    let copy = cf_ledger::SaidCopy {
        member_id: member.id,
        harness: "mock",
        conversation: name,
        lines: Some(&lines),
        from_start: true,
        missing: None,
    };
    ledger.said_copy(&copy, NOW).unwrap();
}

/// `MPSF-A2`, `MPSF-A3`: two boards started in one folder with the same team names share no
/// member, launch folder, grant, task, message, question, Counsel draft, history or backup. A
/// member's call is its own board's, whichever board it names. The person names a board by its
/// short name; by the shared folder, or a folder inside it, neither is guessed and nothing is
/// done, while a board in a folder deeper in is still found by it.
#[tokio::test]
async fn two_boards_in_one_folder_with_the_same_team_names_share_nothing() {
    use cf_proto::board::{message_label, task_label};
    use cf_proto::Withheld;

    let tmp = tempfile::tempdir().unwrap();
    let starts = Arc::new(Starts::default());
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![starts.clone()]);
    let ledger = rt.board.ledger();
    let dir = tmp.path().join("shared");
    std::fs::create_dir_all(dir.join("sub").join("deep")).unwrap();
    let alpha = start_board(&rt, &dir, "alpha", None);
    let beta = start_board(&rt, &dir, "beta", None);
    let call =
        |grant: Option<&str>, project: Option<&str>, call: BoardCall| rt.handle(grant, project, None, None, call);
    let of = |p: &cf_ledger::Project, name: &str| ledger.member_by_name(p.id, name).unwrap().unwrap();

    // One folder, two boards, the same names: members, launch folders and grants of their own.
    let folder = cf_base::paths::canonical(&dir).unwrap();
    assert_eq!((Path::new(&alpha.dir), Path::new(&beta.dir)), (folder.as_path(), folder.as_path()));
    for name in TEAM {
        let (a, b) = (of(&alpha, name), of(&beta, name));
        assert_eq!((a.project_id, b.project_id), (alpha.id, beta.id), "{name}");
        assert_ne!(a.id, b.id, "{name}");
    }
    assert_eq!(of(&alpha, "w1-backup").backup_of, Some(of(&alpha, "w1").id));
    assert_eq!(of(&beta, "w1-backup").backup_of, Some(of(&beta, "w1").id));
    let launches = tmp.path().join("launches");
    let mut started = starts.launch_dirs();
    started.sort();
    assert_eq!(started, ["alpha/chief", "alpha/counsel", "beta/chief", "beta/counsel"].map(|d| launches.join(d)));
    assert!(started.iter().all(|d| d.is_dir()));
    assert!(starts.0.lock().unwrap().iter().all(|start| start.cwd == folder), "every terminal runs in the folder");
    let grant_of = |p: &cf_ledger::Project, name: &str| starts.in_dir(&launches.join(&p.slug).join(name)).grant;
    let (chief_a, chief_b) = (grant_of(&alpha, "chief"), grant_of(&beta, "chief"));
    let (counsel_a, counsel_b) = (grant_of(&alpha, "counsel"), grant_of(&beta, "counsel"));
    let (w1_a, w1_b) = ("rg-alpha-w1".to_owned(), "rg-beta-w1".to_owned());
    let grants: HashSet<&String> = [&chief_a, &chief_b, &counsel_a, &counsel_b].into_iter().collect();
    assert_eq!(grants.len(), 4, "{grants:?}");
    for (p, name, grant) in [
        (&alpha, "chief", &chief_a),
        (&beta, "chief", &chief_b),
        (&alpha, "counsel", &counsel_a),
        (&beta, "counsel", &counsel_b),
    ] {
        let member = of(p, name);
        assert_eq!(ledger.run_grant_lookup(grant).unwrap().map(|run| run.member_id), Some(member.id));
        calls_from(&rt, PaneKey::own(member.id), grant);
    }

    // Each Chief gives its own w1 a task while naming the other board: a member's call stays on
    // its own board.
    let given = |grant: &str, title: &str| match call(Some(grant), Some("beta"), task_for_w1(title)).unwrap() {
        BoardReply::Task { task } => number(&task.id),
        other => panic!("{other:?}"),
    };
    let task_a = given(&chief_a, "Alpha work");
    let task_b = given(&chief_b, "Beta work");
    let task = |id| ledger.task(id).unwrap().unwrap();
    assert_eq!((task(task_a).project_id, task(task_a).assignee), (alpha.id, Some(of(&alpha, "w1").id)));
    assert_eq!((task(task_b).project_id, task(task_b).assignee), (beta.id, Some(of(&beta, "w1").id)));
    for (p, id, grant) in [(&alpha, task_a, &w1_a), (&beta, task_b, &w1_b)] {
        let w1 = of(p, "w1");
        ledger.run_grant_issue(grant, w1.id, Some(id), 1, NOW).unwrap();
        let key = PaneKey { member: w1.id, task: Some(id) };
        assert_eq!(rt.launch_dir(p, &w1, key), launches.join(&p.slug).join(format!("w1.{}", task_label(id))));
        calls_from(&rt, key, grant);
    }

    // Each w1 reads its own board's task alone, naming the other board.
    let ids_of = |p: &cf_ledger::Project| -> HashSet<String> {
        ledger.messages_of(p.id).unwrap().iter().map(|m| message_label(m.id)).collect()
    };
    for (p, grant, id) in [(&alpha, &w1_a, task_a), (&beta, &w1_b, task_b)] {
        let other = if p.id == alpha.id { "beta" } else { "alpha" };
        let BoardReply::Inbox { messages, .. } = call(Some(grant), Some(other), BoardCall::Inbox).unwrap() else {
            panic!("expected its inbox");
        };
        assert!(messages.iter().any(|m| m.task_id == Some(task_label(id))), "{messages:?}");
        assert!(messages.iter().all(|m| ids_of(p).contains(&m.id)), "{messages:?}");
    }

    // A question goes to its own board's Chief; neither the other Chief nor the person on the
    // other board can answer it.
    let asked = |grant: &str, question: &str| {
        let ask = BoardCall::Ask { question: question.into(), task_id: None };
        match call(Some(grant), Some("beta"), ask).unwrap() {
            BoardReply::Message { message } => number(&message.id),
            other => panic!("{other:?}"),
        }
    };
    let question_a = asked(&w1_a, "Alpha question?");
    let question_b = asked(&w1_b, "Beta question?");
    let unread = |p: &cf_ledger::Project, name: &str| -> Vec<i64> {
        ledger.unread_for_member(of(p, name).id).unwrap().iter().map(|m| m.id).collect()
    };
    assert!(unread(&alpha, "chief").contains(&question_a) && !unread(&alpha, "chief").contains(&question_b));
    assert!(unread(&beta, "chief").contains(&question_b) && !unread(&beta, "chief").contains(&question_a));
    let answer = |id| BoardCall::Answer { message_id: message_label(id), body: "Answered.".into() };
    let messages_a = ledger.messages_of(alpha.id).unwrap();
    for (grant, project) in [(Some(chief_b.as_str()), "alpha"), (None, "beta")] {
        let refused = call(grant, Some(project), answer(question_a));
        assert!(matches!(refused, Err(BoardError::NotFound(_))), "{refused:?}");
    }
    assert_eq!(ledger.messages_of(alpha.id).unwrap(), messages_a);
    call(Some(&chief_a), Some("beta"), answer(question_a)).unwrap();
    let answered = |p: &cf_ledger::Project| {
        ledger.unread_for_member(of(p, "w1").id).unwrap().iter().any(|m| m.reply_to == Some(question_a))
    };
    assert!(answered(&alpha) && !answered(&beta));

    // Each Counsel's draft waits on its own board: approved or declined only there.
    let draft = |grant: &str, body: &str| {
        let say = BoardCall::Say { to: "chief".into(), body: body.into(), task_id: None };
        match call(Some(grant), Some("beta"), say).unwrap() {
            BoardReply::Message { message } => {
                assert_eq!(message.withheld, Some(Withheld::Pending));
                number(&message.id)
            }
            other => panic!("{other:?}"),
        }
    };
    let draft_a = draft(&counsel_a, "Alpha counsel.");
    let draft_b = draft(&counsel_b, "Beta counsel.");
    let approve = |id| BoardCall::MessageApprove { message_id: message_label(id), body: None, reviewed: None };
    let decline = |id| BoardCall::MessageDecline { message_id: message_label(id), reason: None };
    for (project, refused) in [
        ("beta", approve(draft_a)),
        ("beta", decline(draft_a)),
        ("alpha", approve(draft_b)),
        ("alpha", decline(draft_b)),
    ] {
        let refused = call(None, Some(project), refused);
        assert!(matches!(refused, Err(BoardError::NotFound(_))), "{refused:?}");
    }
    let withheld = |id| ledger.message(id).unwrap().unwrap().withheld;
    assert_eq!([withheld(draft_a), withheld(draft_b)], [Some(Withheld::Pending); 2]);
    call(None, Some("alpha"), approve(draft_a)).unwrap();
    call(None, Some("beta"), decline(draft_b)).unwrap();
    assert_eq!([withheld(draft_a), withheld(draft_b)], [None, Some(Withheld::Declined)]);
    assert!(unread(&alpha, "chief").contains(&draft_a));
    assert!(!unread(&beta, "chief").contains(&draft_a) && !unread(&beta, "chief").contains(&draft_b));

    // What each w1 said is told on its own board alone.
    said_in(ledger, &of(&alpha, "w1"), Some(task_a), "sess-alpha", "Alpha words.");
    said_in(ledger, &of(&beta, "w1"), Some(task_b), "sess-beta", "Beta words.");
    let (told_a, told_b) = (history_of(&rt, "alpha", "w1"), history_of(&rt, "beta", "w1"));
    assert!(told_a.contains("Alpha words.") && !told_a.contains("Beta words."), "{told_a}");
    assert!(told_b.contains("Beta words.") && !told_b.contains("Alpha words."), "{told_b}");

    // A task of one board is not found from the other, by its Chief or by the person.
    let state_a = task(task_a).state;
    for (grant, project, other_board) in [
        (Some(chief_b.as_str()), "alpha", BoardCall::TaskShow { task_id: Some(task_label(task_a)) }),
        (None, "beta", BoardCall::TaskShow { task_id: Some(task_label(task_a)) }),
        (None, "beta", BoardCall::TaskCancel { task_id: task_label(task_a), reason: None }),
    ] {
        let refused = call(grant, Some(project), other_board);
        assert!(
            matches!(&refused, Err(BoardError::NotFound(why)) if why.contains("is not on this board")),
            "{refused:?}"
        );
    }
    assert_eq!(task(task_a).state, state_a);

    // Alpha's w1 is moved onto alpha's backup: beta's w1 keeps its task, beta's backup has none.
    rt.slots().remove(&PaneKey { member: of(&alpha, "w1").id, task: Some(task_a) });
    let moved = call(None, Some("alpha"), BoardCall::MemberToBackup { name: "w1".into(), now: true }).unwrap();
    assert!(matches!(&moved, BoardReply::MemberSwitched { moves, .. } if moves.len() == 1), "{moved:?}");
    assert_eq!(task(task_a).assignee, Some(of(&alpha, "w1-backup").id));
    assert_eq!(task(task_b).assignee, Some(of(&beta, "w1").id));
    assert!(ledger.open_task_of(of(&beta, "w1-backup").id).unwrap().is_none());

    // By short name, each board is found; a member's call names any folder and stays its own.
    let shown = |grant: Option<&str>, named: &str| match call(grant, Some(named), BoardCall::Show) {
        Ok(BoardReply::Board { board }) => Ok(board.project.slug),
        Ok(other) => panic!("{other:?}"),
        Err(err) => Err(err),
    };
    assert_eq!(shown(None, "alpha").unwrap(), "alpha");
    assert_eq!(shown(None, "beta").unwrap(), "beta");
    assert_eq!(shown(Some(&chief_a), &dir.to_string_lossy()).unwrap(), "alpha");
    assert_eq!(shown(Some(&chief_b), &dir.to_string_lossy()).unwrap(), "beta");

    // By the folder, its canonical path or a folder inside it, the person is refused before
    // anything is done, with both short names and how to name one.
    let tasks_now = || (ledger.tasks(alpha.id).unwrap(), ledger.tasks(beta.id).unwrap());
    let before = tasks_now();
    for named in [dir.clone(), folder.clone(), dir.join("sub").join("deep")] {
        let named = named.to_string_lossy().into_owned();
        for refused in [call(None, Some(&named), task_for_w1("Unsure")), shown(None, &named).map(|_| BoardReply::Heard)]
        {
            assert!(
                matches!(&refused, Err(BoardError::Refused(why)) if why.contains("alpha, beta") && why.contains("--project <slug>")),
                "{named}: {refused:?}"
            );
        }
    }
    assert_eq!(tasks_now(), before);

    // A board in a folder inside the shared one is the innermost: found by its folder alone.
    let sub = dir.join("sub");
    let add = BoardCall::ProjectAdd {
        dir: sub.to_string_lossy().into_owned(),
        name: Some("gamma".into()),
        new_project: false,
    };
    let BoardReply::Project { project: gamma } = call(None, None, add).unwrap() else { panic!("expected a project") };
    assert_eq!(gamma.slug, "gamma");
    for named in [sub.clone(), sub.join("deep")] {
        assert_eq!(shown(None, &named.to_string_lossy()).unwrap(), "gamma");
    }
    assert!(matches!(shown(None, &dir.to_string_lossy()), Err(BoardError::Refused(_))));
}

/// `MPSF-03`: a Codex session on disk is told apart by the folder its terminal runs in, and
/// every board in that folder is within reach. While an unnamed terminal of each runs, neither
/// claims the session found there; once the other's is named, the one left claims only its own,
/// never the other's. A board in another folder is out of reach.
#[tokio::test]
async fn an_unnamed_codex_terminal_never_claims_a_session_of_another_board_in_its_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(cf_harness::Codex)]);
    let ledger = rt.board.ledger();
    let folder_of = |name: &str| {
        let dir = tmp.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        cf_base::paths::canonical(&dir).unwrap()
    };
    let (shared, elsewhere) = (folder_of("shared"), folder_of("elsewhere"));
    let launched = EpochMs::from_raw(cf_base::time::Clock::now_ms(&cf_base::time::SystemClock));
    // Each board's Chief, in a terminal of its own that has not named its session yet.
    let unnamed_chief_in = |slug: &str, dir: &Path| {
        let p = ledger.project_add(slug, slug, &dir.to_string_lossy(), 1).unwrap();
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "codex", None, None);
        let telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        let mut live = dummy_live_pane(&format!("pane-{slug}"), &format!("rg-{slug}"), telling);
        live.named_by_the_agent = Some((None, "codex".to_owned()));
        live.launched_at_ms = launched;
        rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });
        PaneKey::own(chief.id)
    };
    // Beta's folder as a store may hold it, written through a link: the same folder all the same.
    #[cfg(unix)]
    let beta_dir = {
        let link = tmp.path().join("link-to-shared");
        std::os::unix::fs::symlink(&shared, &link).unwrap();
        link
    };
    #[cfg(not(unix))]
    let beta_dir = shared.clone();
    let (alpha, beta) = (unnamed_chief_in("alpha", &shared), unnamed_chief_in("beta", &beta_dir));
    unnamed_chief_in("gamma", &elsewhere);
    let (year, month, day) = cf_engine::history::utc_ymd(launched.as_u64());
    let day = tmp.path().join(".codex").join("sessions").join(format!("{year:04}/{month:02}/{day:02}"));
    std::fs::create_dir_all(&day).unwrap();
    let rollout = |id: &str| {
        let meta = serde_json::json!({
            "timestamp": "2099-01-01T00:00:00Z",
            "type": "session_meta",
            "payload": { "id": id, "cwd": shared.to_string_lossy() },
        });
        std::fs::write(day.join(format!("rollout-2026-12-14T12-00-00-{id}.jsonl")), format!("{meta}\n")).unwrap();
    };
    let discover = |key: PaneKey| rt.discover_session(key, None, "codex", launched, &(None, None));
    let named = |key: PaneKey| ledger.conversation_of(key.member, None).unwrap().map(|(_, name)| name);

    // Beta's session is on disk while both boards' terminals are unnamed: neither claims it.
    rollout("t-beta");
    assert!(!discover(alpha), "alpha must not claim a session while beta's terminal in its folder is unnamed");
    assert!(!discover(beta));
    assert_eq!((named(alpha), named(beta)), (None, None));

    // Beta's agent names its own: alpha, alone unnamed in the folder now, never takes it.
    ledger.conversation_set(beta.member, None, "codex", "t-beta", NOW).unwrap();
    assert!(!discover(alpha));
    assert_eq!(named(alpha), None);

    // Alpha's own session begins: alpha claims it, and beta keeps its own. Gamma's unnamed
    // terminal, in another folder, never held alpha back.
    rollout("t-alpha");
    assert!(discover(alpha));
    assert_eq!((named(alpha).as_deref(), named(beta).as_deref()), (Some("t-alpha"), Some("t-beta")));
}

/// `MPSF-A2`: two boards in one folder are closed, resumed, reopened after a restart of the host
/// and removed each on its own. Closing alpha ends alpha's terminals alone while beta's runs on
/// and goes on working; a reopened host keeps both boards whole and paused, each resumed apart;
/// removing alpha deletes alpha's rows and launch folders alone, never the folder they share.
#[cfg(unix)]
#[tokio::test]
async fn a_board_closed_resumed_reopened_and_removed_leaves_the_other_in_its_folder_running() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("shared");
    std::fs::create_dir_all(&dir).unwrap();
    let kept = dir.join("keep.txt");
    std::fs::write(&kept, "shared work").unwrap();
    let launches = tmp.path().join("launches");
    let specs_of_its_own =
        cf_proto::SpecsOverride { on: Some(true), folder: Some("specs-alpha".into()), variant: None };
    let of = |rt: &BoardRuntime, p: &cf_ledger::Project, name: &str| {
        rt.board.ledger().member_by_name(p.id, name).unwrap().unwrap()
    };
    let chief_pane = |rt: &BoardRuntime, p: &cf_ledger::Project| {
        let key = PaneKey::own(of(rt, p, "chief").id);
        rt.slots().get(&key).and_then(|slot| slot.live.as_ref()).map(|live| live.pane_id.clone())
    };

    let (rt, _) = file_runtime(tmp.path());
    let alpha = start_board(&rt, &dir, "alpha", Some(specs_of_its_own.clone()));
    let beta = start_board(&rt, &dir, "beta", None);
    // Each Chief in a real terminal of its own, under a grant of its own.
    let sleeping_chief = |p: &cf_ledger::Project| {
        let grant = format!("rg-{}-chief", p.slug);
        rt.board.ledger().run_grant_issue(&grant, of(&rt, p, "chief").id, None, 2, NOW).unwrap();
        let mut config = PaneConfig::new("/bin/sleep", p.dir.clone());
        config.args = vec!["30".to_owned()];
        config.inherit = Some(Vec::new());
        let pane = rt.panes.spawn(config).unwrap();
        let live = dummy_live_pane(&pane, &grant, Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
        rt.slots()
            .insert(PaneKey::own(of(&rt, p, "chief").id), TerminalSlot { live: Some(live), ..Default::default() });
        (pane, grant)
    };
    let (pane_a, _) = sleeping_chief(&alpha);
    let (pane_b, grant_b) = sleeping_chief(&beta);
    let alive = |pane: &str| rt.panes.get(pane).is_some_and(|pane| pane.snapshot().alive);
    assert!(alive(&pane_a) && alive(&pane_b));

    // Closing alpha ends alpha's terminals and pauses alpha alone.
    let reply = rt.handle(None, Some("alpha"), None, None, BoardCall::ProjectClose).unwrap();
    let BoardReply::ProjectClosed { ended, all_ended, .. } = reply else { panic!("{reply:?}") };
    assert!(ended.contains(&"chief".to_owned()) && all_ended, "{ended:?}");
    assert_eq!(chief_pane(&rt, &alpha), None);
    assert!(!alive(&pane_a));
    assert!(rt.is_paused(alpha.id) && !rt.is_paused(beta.id));
    // Beta's terminal runs on, and beta goes on working: its Chief gives a task and reads.
    assert_eq!(chief_pane(&rt, &beta), Some(pane_b.clone()));
    assert!(alive(&pane_b));
    rt.handle(Some(&grant_b), Some("alpha"), None, None, task_for_w1("Beta goes on")).unwrap();
    assert!(matches!(rt.handle(Some(&grant_b), None, None, None, BoardCall::Inbox), Ok(BoardReply::Inbox { .. })));

    // Resuming alpha starts alpha's own terminals again; beta's is the one it was.
    let reply = rt.handle(None, Some("alpha"), None, None, BoardCall::ProjectResume).unwrap();
    let BoardReply::ProjectResumed { started, not_started, .. } = reply else { panic!("{reply:?}") };
    assert!(started.contains(&"chief".to_owned()) && not_started.is_empty(), "{started:?} {not_started:?}");
    assert!(!rt.is_paused(alpha.id) && !rt.is_paused(beta.id));
    assert!(chief_pane(&rt, &alpha).is_some_and(|pane| pane != pane_a));
    assert_eq!(chief_pane(&rt, &beta), Some(pane_b.clone()));
    assert!(alive(&pane_b));
    rt.handle(None, Some("alpha"), None, None, task_for_w1("Alpha goes on")).unwrap();
    said_in(rt.board.ledger(), &of(&rt, &alpha, "chief"), None, "sess-alpha", "Alpha said this.");
    said_in(rt.board.ledger(), &of(&rt, &beta, "chief"), None, "sess-beta", "Beta said this.");
    let members_of =
        |rt: &BoardRuntime, p: &cf_ledger::Project| rt.board.ledger().members(p.id).unwrap().into_iter().map(|m| m.id);
    let before: Vec<Vec<i64>> = [&alpha, &beta].map(|p| members_of(&rt, p).collect()).into();
    assert!(rt.panes.kill(&pane_b));
    drop(rt);

    // A restart of the host: both boards are there, whole and apart, and both paused.
    let (rt, _) = file_runtime(tmp.path());
    let ledger = rt.board.ledger();
    let boards: Vec<(String, String)> = ledger.projects().unwrap().into_iter().map(|p| (p.slug, p.dir)).collect();
    assert_eq!(boards, [("alpha".to_owned(), alpha.dir.clone()), ("beta".to_owned(), alpha.dir.clone())]);
    let (alpha, beta) =
        (ledger.project_by_slug("alpha").unwrap().unwrap(), ledger.project_by_slug("beta").unwrap().unwrap());
    assert_eq!((alpha.specs_override(), beta.specs_override()), (Some(specs_of_its_own), None));
    assert_eq!([&alpha, &beta].map(|p| members_of(&rt, p).collect::<Vec<_>>()).to_vec(), before);
    let titles = |p: &cf_ledger::Project| -> Vec<String> {
        ledger.tasks(p.id).unwrap().into_iter().map(|task| task.title).collect()
    };
    assert_eq!((titles(&alpha), titles(&beta)), (vec!["Alpha goes on".to_owned()], vec!["Beta goes on".to_owned()]));
    let (told_a, told_b) = (history_of(&rt, "alpha", "chief"), history_of(&rt, "beta", "chief"));
    assert!(told_a.contains("Alpha said this.") && !told_a.contains("Beta said this."), "{told_a}");
    assert!(told_b.contains("Beta said this.") && !told_b.contains("Alpha said this."), "{told_b}");
    assert!(rt.is_paused(alpha.id) && rt.is_paused(beta.id), "a reopened host opens every board paused");
    rt.handle(None, Some("beta"), None, None, BoardCall::ProjectResume).unwrap();
    assert!(rt.is_paused(alpha.id) && !rt.is_paused(beta.id));
    let beta_pane = chief_pane(&rt, &beta);
    assert!(beta_pane.is_some());

    // Removing alpha deletes alpha alone: its rows and its launch folders. The folder they share
    // and beta's launch folders stay, and beta runs on, the one board left in the folder.
    assert!(launches.join("alpha").is_dir() && launches.join("beta").is_dir());
    let alpha_members: Vec<i64> = members_of(&rt, &alpha).collect();
    let reply = rt.handle(None, Some("alpha"), None, None, BoardCall::ProjectRemove).unwrap();
    assert!(matches!(&reply, BoardReply::ProjectRemoved { project, .. } if project.slug == "alpha"), "{reply:?}");
    assert!(ledger.project_by_slug("alpha").unwrap().is_none());
    assert!(alpha_members.iter().all(|id| ledger.member(*id).unwrap().is_none()));
    assert!(ledger.tasks(alpha.id).unwrap().is_empty() && ledger.messages_of(alpha.id).unwrap().is_empty());
    assert!(!launches.join("alpha").exists());
    assert!(launches.join("beta").is_dir());
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "shared work");
    assert_eq!(members_of(&rt, &beta).count(), TEAM.len());
    assert_eq!(chief_pane(&rt, &beta), beta_pane);
    assert!(!rt.is_paused(beta.id));
    rt.handle(None, Some(&dir.to_string_lossy()), None, None, task_for_w1("Beta after alpha")).unwrap();
    assert_eq!(titles(&beta), ["Beta goes on", "Beta after alpha"]);
}

/// `m-3505`: the person is shown every board on the host; a team member its own alone, not
/// another board in its very folder, nor one elsewhere.
#[tokio::test]
async fn a_team_member_is_shown_its_own_board_alone_in_the_list_of_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(MockHarness("mock"))]);
    let (dir, elsewhere) = (tmp.path().join("shared"), tmp.path().join("elsewhere"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    let alpha = start_board(&rt, &dir, "alpha", None);
    let beta = start_board(&rt, &dir, "beta", None);
    start_board(&rt, &elsewhere, "gamma", None);
    let listed = |grant: Option<&str>| match rt.handle(grant, None, None, None, BoardCall::ProjectList).unwrap() {
        BoardReply::Projects { projects } => projects.into_iter().map(|shown| shown.slug).collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    assert_eq!(listed(None), ["alpha", "beta", "gamma"]);
    for (p, name) in [(&alpha, "chief"), (&beta, "counsel")] {
        let member = rt.board.ledger().member_by_name(p.id, name).unwrap().unwrap();
        let grant = format!("rg-{}-{name}", p.slug);
        rt.board.ledger().run_grant_issue(&grant, member.id, None, 2, NOW).unwrap();
        calls_from(&rt, PaneKey::own(member.id), &grant);
        assert_eq!(listed(Some(&grant)), [p.slug.as_str()], "{name} of {}", p.slug);
    }
}

fn args_of(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

fn hired(name: &str, role: MemberRole, harness: &str, args: &[&str]) -> BoardCall {
    BoardCall::MemberAdd {
        name: name.into(),
        role,
        tier: (role == MemberRole::Worker).then_some(Tier::Standard),
        harness: harness.into(),
        model: None,
        effort: None,
        read: None,
        args: args_of(args),
        own_hands: None,
    }
}

/// A runtime whose harnesses are the mock under the names of those whose own arguments say
/// which conversation they take up.
fn runtime_of_named_harnesses(tmp: &Path) -> Arc<BoardRuntime> {
    let harnesses = ["mock", "claude", "codex"].map(|id| Arc::new(MockHarness(id)) as Arc<dyn Harness>);
    make_runtime_with(tmp, Arc::new(ManualClock::at(NOW)), harnesses.to_vec())
}

/// `m-3505`: where another board works in the same folder, a member's own arguments that have
/// its harness take up the latest conversation there, or offer a pick of those, are refused
/// wherever they are set, and nothing is changed; a conversation named by its id is not. A board
/// alone in its folder keeps them.
#[tokio::test]
async fn the_latest_conversation_in_a_shared_folder_is_refused_and_one_named_by_its_id_is_not() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = runtime_of_named_harnesses(tmp.path());
    let ledger = rt.board.ledger();
    let dir = tmp.path().join("shared");
    std::fs::create_dir_all(&dir).unwrap();
    let in_alpha = |call| rt.handle(None, Some("alpha"), None, None, call);
    let refused = |done: Result<BoardReply, BoardError>, others: &str, named_by: &str| {
        let why = done.unwrap_err().to_string();
        assert!(why.contains(&format!("another board works in that folder too ({others})")), "{why}");
        assert!(why.contains(&format!("Name the one to take up ({named_by}")), "{why}");
        why
    };

    // Alone in its folder, a board keeps them.
    let alpha = start_board(&rt, &dir, "alpha", None);
    in_alpha(hired("lead2", MemberRole::Lead, "claude", &["--continue"])).unwrap();

    // A second board started in the folder with them is refused whole.
    let spec = cf_proto::board::MemberSpec {
        name: "chief".into(),
        role: MemberRole::Chief,
        harness: "claude".into(),
        model: None,
        effort: None,
        read: None,
        args: args_of(&["-c"]),
        own_hands: false,
        tier: None,
        backup_of: None,
    };
    let call = BoardCall::ProjectStart {
        dir: dir.to_string_lossy().into_owned(),
        name: Some("beta".into()),
        members: vec![spec],
        specs: None,
    };
    let why = refused(rt.handle(None, None, None, None, call), "alpha", "--resume <id>");
    assert!(why.starts_with("chief: "), "{why}");
    assert!(ledger.project_by_slug("beta").unwrap().is_none());
    let beta = start_board(&rt, &dir, "beta", None);

    // Wherever they are set on either board: a hire, a change, a backup, a Switch that reads the
    // arguments kept under the harness it goes to.
    refused(in_alpha(hired("lead9", MemberRole::Lead, "claude", &["-r"])), "beta", "--resume <id>");
    refused(in_alpha(hired("w9", MemberRole::Worker, "codex", &["resume", "--last"])), "beta", "resume <id>");
    assert!(ledger.member_by_name(alpha.id, "lead9").unwrap().is_none());
    assert!(ledger.member_by_name(alpha.id, "w9").unwrap().is_none());
    let change = |args: &[&str]| BoardCall::MemberChange {
        name: "w1".into(),
        new_name: None,
        harness: "claude".into(),
        model: None,
        effort: None,
        read: None,
        args: args_of(args),
    };
    refused(in_alpha(change(&["--continue"])), "beta", "--resume <id>");
    assert_eq!(ledger.member_by_name(alpha.id, "w1").unwrap().unwrap().harness, "mock");
    let backup = |args: &[&str]| BoardCall::MemberBackup {
        of: "lead2".into(),
        name: None,
        harness: "codex".into(),
        model: None,
        effort: None,
        read: None,
        args: args_of(args),
    };
    refused(in_alpha(backup(&["-a", "never", "resume"])), "beta", "resume <id>");
    let switch = |name: &str| BoardCall::MemberSwitch {
        name: name.into(),
        harness: "claude".into(),
        model: None,
        effort: None,
        read: None,
        now: true,
        skip_history: false,
    };
    refused(in_alpha(switch("lead2")), "beta", "--resume <id>");
    // Codex's `--continue` is none of its own; it goes along to Claude Code, which reads it so.
    in_alpha(hired("lead5", MemberRole::Lead, "codex", &["--continue"])).unwrap();
    refused(in_alpha(switch("lead5")), "beta", "--resume <id>");
    assert_eq!(ledger.member_by_name(alpha.id, "lead5").unwrap().unwrap().harness, "codex");
    let in_beta = rt.handle(None, Some("beta"), None, None, hired("lead2", MemberRole::Lead, "claude", &["-c"]));
    refused(in_beta, "alpha", "--resume <id>");
    assert!(ledger.member_by_name(beta.id, "lead2").unwrap().is_none());

    // One named by its id, one kept by none, and a harness's own setting that is no "continue".
    in_alpha(hired("lead3", MemberRole::Lead, "claude", &["--resume", "4f1c2d3e"])).unwrap();
    in_alpha(hired("w8", MemberRole::Worker, "codex", &["-c", "model=\"o3\"", "resume", "4f1c2d3e"])).unwrap();
    in_alpha(change(&["--session-id", "4f1c2d3e"])).unwrap();
    assert_eq!(ledger.member_by_name(alpha.id, "w1").unwrap().unwrap().args, ["--session-id", "4f1c2d3e"]);
    in_alpha(backup(&["resume", "4f1c2d3e"])).unwrap();
    in_alpha(hired("lead4", MemberRole::Lead, "claude", &["--no-session-persistence"])).unwrap();
}

/// `m-3505`: arguments set while a board was alone in its folder are kept, and its terminal
/// starts with them. Once another board comes to the folder, a terminal that would take up the
/// latest conversation there is not started, and says why; one named by its id still starts.
#[tokio::test]
async fn a_terminal_set_to_take_up_the_latest_is_not_started_once_another_board_shares_its_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = runtime_of_named_harnesses(tmp.path());
    let ledger = rt.board.ledger();
    let dir = tmp.path().join("shared");
    std::fs::create_dir_all(&dir).unwrap();
    let alpha = start_board(&rt, &dir, "alpha", None);
    for (name, args) in [("lead2", &["--continue"][..]), ("lead3", &["-c"]), ("lead4", &["--resume", "4f1c2d3e"])] {
        rt.handle(None, Some("alpha"), None, None, hired(name, MemberRole::Lead, "claude", args)).unwrap();
    }
    let started = |name: &str| {
        let lead = ledger.member_by_name(alpha.id, name).unwrap().unwrap();
        rt.start_pane(&lead, PaneKey::own(lead.id));
        let slots = rt.slots();
        let slot = slots.get(&PaneKey::own(lead.id)).unwrap();
        (slot.live.is_some(), slot.start_error.clone())
    };

    // Alone in its folder: it starts.
    assert_eq!(started("lead2"), (true, None));

    start_board(&rt, &dir, "beta", None);
    let (live, why) = started("lead3");
    assert!(!live, "{why:?}");
    let why = why.unwrap();
    assert!(why.contains("another board works in that folder too (beta)") && why.contains("--resume <id>"), "{why}");
    assert_eq!(started("lead4"), (true, None));
}
