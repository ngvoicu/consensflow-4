//! Projects paused, removed and readied for an update; operation receipts, a retried accept, and
//! the board's clocks.

use super::*;

#[tokio::test]
async fn member_start_refuses_chief_and_guide_while_project_is_paused() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    project_with_chief(&rt, tmp.path(), "p");
    rt.handle(None, Some("p"), None, None, BoardCall::ProjectClose).unwrap();
    rt.handle(None, Some("p"), None, None, hired("guide1", MemberRole::Counsel, "mock", &[])).unwrap();
    let guide = rt.board.ledger().member_by_name(1, "guide1").unwrap().unwrap();
    rt.board.ledger().member_set_stopped(guide.id, true).unwrap();

    for name in ["chief", "guide1"] {
        let err = rt
            .handle(None, Some("p"), None, None, BoardCall::MemberStart { name: name.into() })
            .expect_err("coordinators must not be individually startable while the project is paused");
        assert!(err.to_string().contains("paused"), "{name}: {err}");
    }
    // Stopped flag on guide1 must remain untouched after refusal, and no panes spawned.
    assert!(rt.board.ledger().member(guide.id).unwrap().unwrap().stopped);
    assert!(rt.slots().values().all(|slot| slot.live.is_none()));
}

#[tokio::test]
async fn project_remove_clears_all_rows_and_launches_without_touching_project_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(20_000)));
    let alpha = project_with_chief(&rt, tmp.path(), "alpha");
    let w1 = member_on(&rt, &alpha, "w1", MemberRole::Worker, "mock", None);
    project_with_chief(&rt, tmp.path(), "beta");
    let keep_file = Path::new(&alpha.dir).join("keep.txt");
    std::fs::write(&keep_file, "important code").unwrap();

    rt.handle(None, Some("alpha"), None, None, hired("w2", MemberRole::Worker, "mock", &[])).unwrap();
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
            checks: None,
            specs: None,
            blind: false,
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
            checks: None,
            specs: None,
            blind: false,
        },
    )
    .unwrap();
    let q = rt.board.ask(&Caller::Member(w1.clone()), Some(2), "Question?").unwrap();
    rt.board.answer(&Caller::Person, &alpha, q.id, "Answer.").unwrap();

    // Seed per-project launches folder to confirm host cleans it up.
    let launch_alpha = tmp.path().join("launches").join("alpha").join("w1.T-2");
    std::fs::create_dir_all(&launch_alpha).unwrap();
    std::fs::write(launch_alpha.join("role.md"), "brief").unwrap();

    // A team member (non-person) cannot remove a project.
    let denied = rt.board.project_remove(&Caller::Member(w1.clone()), &alpha);
    assert!(denied.is_err(), "members must not be allowed to remove projects");

    // Person removes `alpha`: succeeds, removes launch dir & all ledger rows, leaves its folder and `beta` intact.
    let reply = rt.handle(None, Some("alpha"), None, None, removal(None, None)).unwrap();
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

/// A folder is looked up where it leads, however it is written, and nothing comes of it: no
/// project, no member and no terminal. One that is not there names nothing, and it is the
/// person's alone to ask.
#[tokio::test]
async fn project_lookup_resolves_the_folder_and_starts_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let root = cf_base::paths::canonical(tmp.path()).unwrap();
    let alpha = project_with_chief(&rt, &root, "alpha");
    let chief = rt.board.ledger().chief(alpha.id).unwrap().unwrap();
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, 10_000).unwrap();
    std::fs::create_dir_all(root.join("alpha/src")).unwrap();
    let look = |caller: Option<&str>, dir: &str| {
        let dir = root.join(dir).to_string_lossy().into_owned();
        rt.handle(caller, None, None, None, BoardCall::ProjectLookup { dir })
    };
    for dir in ["alpha", "alpha/src/.."] {
        let BoardReply::Project { project } = look(None, dir).unwrap() else { panic!("expected a project") };
        assert_eq!((project.slug.as_str(), project.dir.as_str()), ("alpha", alpha.dir.as_str()), "{dir}");
    }
    assert!(matches!(look(None, "alpha/src"), Err(BoardError::NotFound(why)) if why.contains("--harness <harness>")));
    assert!(look(None, "alpha/gone").is_err());
    assert!(matches!(look(Some("rg-chief"), "alpha"), Err(BoardError::NotAllowed(_))));
    assert_eq!(rt.board.ledger().projects().unwrap(), std::slice::from_ref(&alpha));
    assert_eq!(rt.board.ledger().members(alpha.id).unwrap(), [chief]);
    assert!(rt.slots().is_empty());
}

/// `UPD-17`: what a restart of the host would cut, over every project, from live terminals only.
#[cfg(unix)]
#[tokio::test]
async fn update_readiness_lists_busy_live_terminals_and_open_or_live_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    for slug in ["demo", "shut", "shut-live"] {
        project_with_chief(&rt, tmp.path(), slug);
    }
    rt.handle(None, Some("shut"), None, None, BoardCall::ProjectClose).unwrap();
    rt.handle(None, Some("shut-live"), None, None, BoardCall::ProjectClose).unwrap();
    let add = |project: &str, name: &str| {
        rt.handle(None, Some(project), None, None, hired(name, MemberRole::Worker, "mock", &[])).unwrap();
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
pub(super) struct Starts {
    launches: std::sync::Mutex<Vec<Launched>>,
}

impl Starts {
    pub(super) fn launch_dirs(&self) -> Vec<PathBuf> {
        self.launches.lock().unwrap().iter().map(|start| start.launch_dir.clone()).collect()
    }

    /// The start made in `launch_dir`.
    fn in_dir(&self, launch_dir: &Path) -> Launched {
        let starts = self.launches.lock().unwrap();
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
        self.launches.lock().unwrap().push(Launched {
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
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
        let old = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
        let new = member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None);
        ledger.run_grant_issue("rg-chief", chief.id, None, 1, NOW).unwrap();
        let live = dummy_live_pane("chief-pane", "rg-chief", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
        rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });
        let call = |op| rt.handle(Some("rg-chief"), Some("p"), None, None, op).unwrap();
        let create = |title: &str, needs| {
            rt.handle(
                None,
                Some("p"),
                None,
                None,
                BoardCall::TaskNew {
                    title: title.into(),
                    brief: "Build it".into(),
                    assignee: Some("w1".into()),
                    tier: None,
                    role: None,
                    needs,
                    after: None,
                    checks: None,
                    specs: None,
                    blind: false,
                },
            )
            .unwrap()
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
        rt.handle(None, Some("p"), None, None, assign_to("T-2", "w2")).unwrap();
        if needs_a {
            check(TaskState::Lined, new.id);
            pass();
            check(TaskState::Lined, new.id);
            // Only A's original assignment, no assignment for B or notice to anyone.
            let messages = ledger.messages_of(p.id).unwrap();
            assert_eq!(messages.len(), 1);
            assert_eq!((messages[0].kind, messages[0].task_id), (MessageKind::Task, Some(1)));
            assert!(starts.launches.lock().unwrap().is_empty());
            rt.board.task_finish(&Caller::Member(old.clone()), Some(1), "done").unwrap();
            rt.board.inbox(&Caller::Member(chief.clone()), &p).unwrap();
            pass();
            check(TaskState::Lined, new.id);
            assert_eq!(ledger.messages_of(p.id).unwrap().len(), 2, "only A's assignment and result");
            assert!(starts.launches.lock().unwrap().is_empty());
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
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let task_new = BoardCall::TaskNew {
        title: "Build".into(),
        brief: "Go".into(),
        assignee: Some("w1".into()),
        tier: None,
        role: None,
        needs: None,
        after: None,
        checks: None,
        specs: None,
        blind: false,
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
        subject_member_id: None,
    };
    rt.board.ledger().message_add(&note, NOW).unwrap()
}

/// Whether each change of `slug`'s board announced since last asked was one the list of
/// projects shows.
pub(super) fn listed_of(rx: &mut tokio::sync::broadcast::Receiver<(String, u64, bool)>, slug: &str) -> Vec<bool> {
    std::iter::from_fn(|| rx.try_recv().ok()).filter(|(of, _, _)| of == slug).map(|(_, _, listed)| listed).collect()
}

/// What waits for the person in a project (messages unread, Counsel drafts to approve) is shown
/// with the project to the person alone, and not at all where nothing waits.
#[tokio::test]
async fn what_waits_for_the_person_in_a_project_is_shown_to_the_person_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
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
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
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
    let BoardReply::Message { message, .. } = &reply else { panic!("expected the original question") };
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
async fn reading_the_persons_inbox_leaves_failed_starts_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let key = PaneKey::own(worker.id);
    rt.slots().entry(key).or_default().failed_starts = START_TRIES;
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    rt.board.ask(&Caller::Member(chief), None, "Need a start?").unwrap();

    // Passive inbox read by the person must not rearm failed starts.
    let reply = rt.handle(None, Some("p"), None, None, BoardCall::Inbox).unwrap();
    assert!(matches!(reply, BoardReply::Inbox { messages, .. } if messages.len() == 1));
    assert_eq!(rt.slots()[&key].failed_starts, START_TRIES);

    // An actual act of the person's in the project still rearms failed starts.
    rt.handle(None, Some("p"), None, None, BoardCall::ProjectDescribe { description: "Updated.".into() }).unwrap();
    assert_eq!(rt.slots()[&key].failed_starts, 0);
}

#[tokio::test]
async fn question_dismiss_refuses_members_wrong_projects_and_invalid_labels_without_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let _other = project_of(&rt, tmp.path(), "other");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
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
    let _chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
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
    rt.handle(None, Some("q"), None, None, removal(None, None)).unwrap();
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
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let task_new = |title: &str, assignee: Option<&str>, needs: Option<Vec<String>>| BoardCall::TaskNew {
        title: title.into(),
        brief: "Go".into(),
        assignee: assignee.map(str::to_owned),
        tier: None,
        role: None,
        needs,
        after: None,
        checks: None,
        specs: None,
        blind: false,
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
    // What the person gave is its Chief's to decide on.
    assert_eq!((before.owner.as_deref(), before.caller_owns), (Some("chief"), false));
    let chief = rt.board.ledger().chief(p.id).unwrap().unwrap();
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, 10_000).unwrap();
    let call = BoardCall::TaskShow { task_id: Some("T-2".into()) };
    let BoardReply::Task { task } = rt.handle(Some("rg-chief"), Some("p"), None, None, call).unwrap() else {
        panic!("expected Task")
    };
    assert_eq!((task.owner.as_deref(), task.caller_owns), (Some("chief"), true));

    let edit = BoardCall::TaskEdit {
        task_id: "T-2".into(),
        brief: Some("Fixed".into()),
        needs: Some(Vec::new()),
        checks: None,
    };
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
const TEAM: [&str; 5] = ["chief", "reviewer", "w1", "w2", "counsel"];

/// Starts a board named `slug` in `dir` with [`TEAM`] on the mock harness, as New Project does.
fn start_board(rt: &Arc<BoardRuntime>, dir: &Path, slug: &str) -> cf_ledger::Project {
    let members = vec![
        spec("chief", MemberRole::Chief, "mock"),
        spec("reviewer", MemberRole::Reviewer, "mock"),
        spec("w1", MemberRole::Worker, "mock"),
        spec("w2", MemberRole::Worker, "mock"),
        spec("counsel", MemberRole::Counsel, "mock"),
    ];
    let call = BoardCall::ProjectStart {
        sessions: Vec::new(),
        dir: dir.to_string_lossy().into_owned(),
        name: Some(slug.into()),
        members,
        rules: None,
    };
    let reply = rt.handle(None, None, None, None, call).unwrap();
    let BoardReply::ProjectStarted { project, chief_failed, not_started } = reply else { panic!("{reply:?}") };
    assert_eq!((project.slug.as_str(), chief_failed, not_started), (slug, None, Vec::new()));
    rt.board.ledger().project_by_slug(slug).unwrap().unwrap()
}

/// `key`'s terminal at rest under `grant`, standing in for the one started: the run its
/// member's calls come from.
pub(super) fn calls_from(rt: &BoardRuntime, key: PaneKey, grant: &str) {
    let live = dummy_live_pane(grant, grant, Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
}

/// The number of a board label (`T-7`, `m-12`).
fn number(label: &str) -> i64 {
    label.split_once('-').and_then(|(_, n)| n.parse().ok()).unwrap_or_else(|| panic!("{label}"))
}

pub(super) fn project_task(title: &str, assignee: Option<&str>) -> BoardCall {
    BoardCall::TaskNew {
        title: title.into(),
        brief: "Build it.".into(),
        assignee: assignee.map(str::to_owned),
        tier: assignee.is_none().then_some(Tier::Standard),
        role: assignee.is_none().then_some(MemberRole::Worker),
        needs: None,
        after: None,
        checks: None,
        specs: None,
        blind: false,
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
        participant: None,
        dialogue: false,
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
/// member, launch folder, grant, task, message, question, Counsel draft, history or assignment. A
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
    let alpha = start_board(&rt, &dir, "alpha");
    let beta = start_board(&rt, &dir, "beta");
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
    for p in [&alpha, &beta] {
        assert_eq!(of(p, "w2").tier, of(p, "w1").tier);
        assert_eq!(of(p, "w2").role, MemberRole::Worker);
    }
    let launches = tmp.path().join("launches");
    let mut started = starts.launch_dirs();
    started.sort();
    assert_eq!(started, ["alpha/chief", "alpha/counsel", "beta/chief", "beta/counsel"].map(|d| launches.join(d)));
    assert!(started.iter().all(|d| d.is_dir()));
    assert!(
        starts.launches.lock().unwrap().iter().all(|start| start.cwd == folder),
        "every terminal runs in the folder"
    );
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
    let given = |grant: &str, title: &str| match call(Some(grant), Some("beta"), project_task(title, None)).unwrap() {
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
            BoardReply::Message { message, .. } => number(&message.id),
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
            BoardReply::Message { message, .. } => {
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

    // An explicit move in alpha leaves both workers on beta alone.
    rt.slots().remove(&PaneKey { member: of(&alpha, "w1").id, task: Some(task_a) });
    let held = PaneKey { member: of(&alpha, "w1").id, task: Some(task_a) };
    block_on(ledger, held);
    proven_stop(ledger, held);
    let moved = call(None, Some("alpha"), assign_to(task_label(task_a), "w2")).unwrap();
    assert!(matches!(&moved, BoardReply::Task { task } if task.assignee.as_deref() == Some("w2")), "{moved:?}");
    assert_eq!(task(task_a).assignee, Some(of(&alpha, "w2").id));
    assert_eq!(task(task_b).assignee, Some(of(&beta, "w1").id));
    assert!(ledger.open_task_of(of(&beta, "w2").id).unwrap().is_none());

    // By short name, each board is found; a member's call names any folder and stays its own.
    let shown = |grant: Option<&str>, named: &str| match call(grant, Some(named), BoardCall::Show { tasks: None }) {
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
        for refused in [
            call(None, Some(&named), project_task("Unsure", Some("w1"))),
            shown(None, &named).map(|_| BoardReply::Heard),
        ] {
            assert!(
                matches!(&refused, Err(BoardError::Refused(why)) if why.contains("alpha, beta") && why.contains("--project <slug>")),
                "{named}: {refused:?}"
            );
        }
    }
    assert_eq!(tasks_now(), before);

    // A board in a folder inside the shared one is the innermost: found by its folder alone.
    let sub = dir.join("sub");
    start_board(&rt, &sub, "gamma");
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
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "codex", None);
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
    let of = |rt: &BoardRuntime, p: &cf_ledger::Project, name: &str| {
        rt.board.ledger().member_by_name(p.id, name).unwrap().unwrap()
    };
    let chief_pane = |rt: &BoardRuntime, p: &cf_ledger::Project| {
        let key = PaneKey::own(of(rt, p, "chief").id);
        rt.slots().get(&key).and_then(|slot| slot.live.as_ref()).map(|live| live.pane_id.clone())
    };

    let (rt, _) = file_runtime(tmp.path());
    let alpha = start_board(&rt, &dir, "alpha");
    rt.board.ledger().project_specs_set(alpha.id, Some(true), Some("specs-alpha")).unwrap();
    let beta = start_board(&rt, &dir, "beta");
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
    rt.handle(Some(&grant_b), Some("alpha"), None, None, project_task("Beta goes on", None)).unwrap();
    assert!(matches!(rt.handle(Some(&grant_b), None, None, None, BoardCall::Inbox), Ok(BoardReply::Inbox { .. })));

    // Resuming alpha starts alpha's own terminals again; beta's is the one it was.
    let reply = rt.handle(None, Some("alpha"), None, None, BoardCall::ProjectResume).unwrap();
    let BoardReply::ProjectResumed { started, not_started, .. } = reply else { panic!("{reply:?}") };
    assert!(started.contains(&"chief".to_owned()) && not_started.is_empty(), "{started:?} {not_started:?}");
    assert!(!rt.is_paused(alpha.id) && !rt.is_paused(beta.id));
    assert!(chief_pane(&rt, &alpha).is_some_and(|pane| pane != pane_a));
    assert_eq!(chief_pane(&rt, &beta), Some(pane_b.clone()));
    assert!(alive(&pane_b));
    rt.handle(None, Some("alpha"), None, None, project_task("Alpha goes on", Some("w1"))).unwrap();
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
    let specs_of = |p: &cf_ledger::Project| (p.specs_on, p.specs_folder.clone());
    assert_eq!((specs_of(&alpha), specs_of(&beta)), ((Some(true), Some("specs-alpha".to_owned())), (None, None)));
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
    let reply = rt.handle(None, Some("alpha"), None, None, removal(None, None)).unwrap();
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
    rt.handle(None, Some(&dir.to_string_lossy()), None, None, project_task("Beta after alpha", Some("w1"))).unwrap();
    assert_eq!(titles(&beta), ["Beta goes on", "Beta after alpha"]);
}

/// A spec made or changed in one thread is announced in each that shares it, read or refused in none. What
/// it holds and frees there is brought by the delivery pass the change wakes, and to a closed thread not
/// before it is resumed.
#[tokio::test]
async fn a_spec_changed_in_one_thread_is_announced_in_the_others_and_starts_nothing_in_a_closed_one() {
    use cf_proto::{NativeSpecPriority, NativeSpecStatus, TaskState};

    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let source = project_with_chief(&rt, tmp.path(), "site");
    member_on(&rt, &source, "w1", MemberRole::Worker, "mock", None);
    let [open, closed] = ["Open", "Closed"].map(|name| super::threads::forked(&rt, &source, name));
    project_with_chief(&rt, tmp.path(), "apart");
    rt.handle(None, Some(&closed.slug), None, None, BoardCall::ProjectClose).unwrap();

    let mut changes = rt.subscribe();
    let mut told_by = |call: BoardCall| -> Vec<String> {
        let done = rt.handle(None, Some("site"), None, None, call);
        let told: Vec<String> = std::iter::from_fn(|| changes.try_recv().ok()).map(|(slug, _, _)| slug).collect();
        assert!(done.is_ok() || told.is_empty(), "{done:?}: {told:?}");
        told
    };
    let everywhere = ["site", "site-open", "site-closed"];
    let slug = || "auth".to_owned();
    let create = BoardCall::NativeSpecCreate {
        slug: slug(),
        title: "Auth".into(),
        priority: NativeSpecPriority::High,
        objective: String::new(),
        body_md: String::new(),
        milestones: Vec::new(),
        criteria: Vec::new(),
    };
    assert_eq!(told_by(create), everywhere);
    let retitle = |expected_revision| BoardCall::NativeSpecUpdate {
        slug: slug(),
        expected_revision,
        title: Some("Sign in".into()),
        priority: None,
        objective: None,
        body_md: None,
        milestones: None,
        criteria: None,
        recheck_seqs: Vec::new(),
    };
    assert_eq!(told_by(retitle(1)), everywhere);
    for silent in [retitle(1), BoardCall::NativeSpecGet { slug: slug() }, BoardCall::NativeSpecList { status: None }] {
        assert_eq!(told_by(silent), [""; 0]);
    }

    let given = [&open, &closed].map(|thread| {
        let task = rt.board.task_new_given(&Caller::Person, thread, "Build", "Build it.", "w1").unwrap();
        rt.board.native_spec_link_task(&Caller::Person, thread, "auth", task.id).unwrap();
        (PaneKey { member: task.assignee.unwrap(), task: Some(task.id) }, task.id)
    });
    let states = || given.map(|(_, task)| rt.board.ledger().task(task).unwrap().unwrap().state);
    let run = || given.map(|(key, _)| rt.slots().get(&key).is_some_and(|slot| slot.live.is_some()));
    let status = |status| BoardCall::NativeSpecSetStatus { slug: slug(), status };
    assert_eq!(told_by(status(NativeSpecStatus::Paused)), everywhere);
    assert_eq!(states(), [TaskState::Lined; 2]);
    rt.deliver();
    assert_eq!(run(), [false, false]);
    assert_eq!(told_by(status(NativeSpecStatus::Active)), everywhere);
    assert_eq!(states(), [TaskState::Queued, TaskState::Lined]);
    rt.deliver();
    assert_eq!(run(), [true, false]);
    // What was freed in the closed one is given as it is resumed.
    rt.handle(None, Some(&closed.slug), None, None, BoardCall::ProjectResume).unwrap();
    rt.deliver();
    assert_eq!((states()[1], run()), (TaskState::Queued, [true, true]));
}

/// Removed through the host, a thread leaves its memory and its specs to the one that shares them, and the
/// last one takes them with it.
#[tokio::test]
async fn a_thread_removed_leaves_its_memory_and_specs_until_the_last_that_shares_them_goes() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let source = project_with_chief(&rt, tmp.path(), "site");
    let thread = super::threads::forked(&rt, &source, "Billing");
    let call = |slug: &str, call: BoardCall| rt.handle(None, Some(slug), None, None, call).unwrap();
    call("site", spec_made("auth"));
    call("site", memory_saved());
    call("site", BoardCall::NativeSpecLinkMemory { slug: "auth".into(), handle: "M-1".into() });

    call("site", removal(None, None));
    let BoardReply::NativeSpec { spec } = call(&thread.slug, BoardCall::NativeSpecGet { slug: "auth".into() }) else {
        panic!("expected the spec");
    };
    let [entry] = &spec.linked_memory[..] else { panic!("{spec:?}") };
    assert_eq!(entry.summary.as_deref(), Some("The tests are slow."));
    assert_eq!(entry.origin_thread.as_deref(), Some("site"));

    let conn = rusqlite::Connection::open(&db).unwrap();
    let kept = || {
        ["project_stores", "project_specs", "project_memory", "spec_memory_links"].map(|table| {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get::<_, i64>(0)).unwrap()
        })
    };
    assert_eq!(kept(), [1; 4]);
    call(&thread.slug, removal(None, None));
    assert_eq!(kept(), [0; 4]);
}

/// A removal sent with what the person was shown of the store.
fn removal(expected_store_id: Option<i64>, allow_delete_store: Option<bool>) -> BoardCall {
    BoardCall::ProjectRemove { expected_store_id, allow_delete_store }
}

/// `thread`'s Chief at work in a terminal, and whether all a removal ends of it is still as it was.
fn chief_at_work(rt: &Arc<BoardRuntime>, thread: &cf_ledger::Project) -> impl Fn() -> bool {
    let chief = rt.board.ledger().member_by_name(thread.id, "chief").unwrap().unwrap();
    let (key, grant) = (PaneKey::own(chief.id), format!("rg-{}", thread.slug));
    rt.board.ledger().run_grant_issue(&grant, chief.id, None, 2, NOW).unwrap();
    calls_from(rt, key, &grant);
    let (rt, thread) = (Arc::clone(rt), thread.id);
    move || {
        rt.slots().get(&key).is_some_and(|slot| slot.live.as_ref().is_some_and(|live| live.grant == grant))
            && rt.handle(Some(&grant), None, None, None, BoardCall::ProjectList).is_ok()
            && !rt.is_paused(thread)
    }
}

/// How many stores, specs and memories there are.
fn stored(db: &Path) -> [i64; 3] {
    let conn = rusqlite::Connection::open(db).unwrap();
    ["project_stores", "project_specs", "project_memory"]
        .map(|table| conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).unwrap())
}

fn spec_made(slug: &str) -> BoardCall {
    BoardCall::NativeSpecCreate {
        slug: slug.into(),
        title: "Auth".into(),
        priority: cf_proto::NativeSpecPriority::High,
        objective: String::new(),
        body_md: String::new(),
        milestones: Vec::new(),
        criteria: Vec::new(),
    }
}

fn memory_saved() -> BoardCall {
    BoardCall::MemorySave {
        kind: cf_proto::MemoryKind::Finding,
        topic: cf_proto::MemoryTopic::Test,
        summary: Some("The tests are slow.".into()),
        basis: None,
        limitation: None,
        attempt: None,
        verdict: None,
        task_id: None,
        supersedes: None,
    }
}

const WOULD_GO_TOO: &str = "The memory and specs would now be removed too. Close this dialog and review the project \
                            before removing it.";

/// The last two threads of a store, each removed by a person told that the other keeps what they share: only
/// the first goes, and nothing of the second is ended.
#[tokio::test]
async fn of_the_last_two_threads_removed_at_once_the_second_is_refused_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let source = project_with_chief(&rt, tmp.path(), "site");
    let thread = super::threads::forked(&rt, &source, "Billing");
    for made in [spec_made("auth"), memory_saved()] {
        rt.handle(None, Some("site"), None, None, made).unwrap();
    }
    let as_it_was = chief_at_work(&rt, &thread);
    assert!(as_it_was());

    let confirmed = || removal(Some(source.store_id), Some(false));
    rt.handle(None, Some("site"), None, None, confirmed()).unwrap();
    let second = rt.handle(None, Some(&thread.slug), None, None, confirmed());
    assert!(matches!(&second, Err(BoardError::Refused(why)) if why == WOULD_GO_TOO), "{second:?}");
    assert!(as_it_was());
    assert_eq!(stored(&db), [1; 3]);

    // Told that they go too, the person removes it.
    rt.handle(None, Some(&thread.slug), None, None, removal(Some(source.store_id), Some(true))).unwrap();
    assert_eq!(stored(&db), [0; 3]);
}

/// An archived thread keeps the memory and the specs it shares, until it is the last.
#[tokio::test]
async fn an_archived_thread_keeps_what_it_shares_with_one_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let source = project_with_chief(&rt, tmp.path(), "site");
    let thread = super::threads::forked(&rt, &source, "Billing");
    for made in [spec_made("auth"), memory_saved(), BoardCall::ProjectClose, BoardCall::ProjectArchive] {
        rt.handle(None, Some("site"), None, None, made).unwrap();
    }
    rt.handle(None, Some(&thread.slug), None, None, removal(None, Some(false))).unwrap();
    assert_eq!(stored(&db), [1; 3]);

    let last = rt.handle(None, Some("site"), None, None, removal(None, Some(false)));
    assert!(matches!(&last, Err(BoardError::Refused(why)) if why == WOULD_GO_TOO), "{last:?}");
    assert!(rt.board.ledger().project_by_slug("site").unwrap().is_some());
    assert_eq!(stored(&db), [1; 3]);
}

/// Another project that took the short name of the one the person was shown is not removed for it.
#[tokio::test]
async fn a_project_that_took_the_name_of_the_one_shown_is_not_removed_in_its_place() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let shown = project_with_chief(&rt, tmp.path(), "site");
    rt.handle(None, Some("site"), None, None, removal(Some(shown.store_id), None)).unwrap();
    let other = project_with_chief(&rt, tmp.path(), "site");
    let as_it_was = chief_at_work(&rt, &other);
    for allow_delete_store in [None, Some(true)] {
        let refused =
            rt.handle(None, Some("site"), None, None, removal(Some(shown.store_id), allow_delete_store)).unwrap_err();
        assert!(
            matches!(&refused, BoardError::Refused(why) if why == "This thread changed since you opened the dialog. \
                Close this dialog and review the project before removing it."),
            "{refused:?}"
        );
        assert!(as_it_was());
    }
    assert!(rt.board.ledger().project_by_slug("site").unwrap().is_some_and(|kept| kept.id == other.id));
}

/// What one thread changes of the memory and specs it shares is said to the windows of the others, which show
/// it. Nothing is brought or started there for it, and what the others do not show is not said to them.
#[tokio::test]
async fn what_changes_what_threads_share_is_told_to_the_windows_of_the_others_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let source = project_with_chief(&rt, tmp.path(), "site");
    let w1 = member_on(&rt, &source, "w1", MemberRole::Worker, "mock", None);
    let open = super::threads::forked(&rt, &source, "Open");
    project_with_chief(&rt, tmp.path(), "apart");
    // The start of the other thread's Chief was given up: nothing said there may have it tried again.
    let chief = rt.board.ledger().member_by_name(open.id, "chief").unwrap().unwrap();
    rt.slots().entry(PaneKey::own(chief.id)).or_default().failed_starts = START_TRIES;
    let given_up = || rt.slots()[&PaneKey::own(chief.id)].failed_starts == START_TRIES;

    let mut changes = rt.subscribe();
    let mut told_by = |grant: Option<&str>, call: BoardCall| -> Vec<String> {
        let what = format!("{call:?}");
        let to = grant.is_none().then_some("site");
        rt.handle(grant, to, None, None, call).unwrap_or_else(|err| panic!("{what}: {err}"));
        assert!(given_up(), "{what}");
        std::iter::from_fn(|| changes.try_recv().ok()).map(|(slug, _, _)| slug).collect()
    };
    let both = ["site", "site-open"];
    // Whether delivery was woken since last asked: takes the one permit `Notify` keeps.
    let woken = || std::pin::pin!(rt.wake.notified()).as_mut().enable();
    told_by(None, spec_made("auth"));
    woken();
    // The thread it is saved in is not told either, as before: its agents have its memory as they ask.
    for call in [memory_saved(), BoardCall::MemoryWithdraw { handle: "M-1".into() }] {
        assert_eq!(told_by(None, call), ["site-open"]);
        assert!(!woken());
    }

    let linked = |title| {
        let BoardCall::TaskNew { brief, assignee, tier, role, needs, after, checks, blind, .. } =
            project_task(title, Some("w1"))
        else {
            unreachable!()
        };
        let specs = Some(vec!["auth".to_owned()]);
        BoardCall::TaskNew { title: title.into(), brief, assignee, tier, role, needs, after, checks, specs, blind }
    };
    let latest = || rt.board.ledger().tasks(source.id).unwrap().into_iter().map(|task| task.id).max().unwrap();
    let cancel = |id| BoardCall::TaskCancel { task_id: cf_proto::board::task_label(id), reason: None };
    assert_eq!(told_by(None, linked("Dropped")), both);
    assert_eq!(told_by(None, cancel(latest())), both);
    assert_eq!(told_by(None, BoardCall::TaskDelete { task_id: cf_proto::board::task_label(latest()) }), both);
    assert_eq!(told_by(None, project_task("Apart", Some("w1"))), ["site"]);
    assert_eq!(told_by(None, cancel(latest())), ["site"]);

    // Linked to no spec, a task is told of for the memory saved with it alone.
    assert_eq!(told_by(None, project_task("Build", Some("w1"))), ["site"]);
    let build = latest();
    rt.board.ledger().run_grant_issue("rg-w1", w1.id, Some(build), 2, NOW).unwrap();
    calls_from(&rt, PaneKey { member: w1.id, task: Some(build) }, "rg-w1");
    told_by(Some("rg-w1"), BoardCall::Inbox);
    let finish = BoardCall::TaskFinish {
        task_id: None,
        result: "Built.".into(),
        outcome: None,
        memory: Some(cf_proto::MemoryContribution {
            kind: cf_proto::MemoryKind::Finding,
            topic: cf_proto::MemoryTopic::Test,
            summary: Some("It builds.".into()),
            basis: None,
            limitation: None,
            attempt: None,
            verdict: None,
            supersedes: None,
        }),
    };
    assert_eq!(told_by(Some("rg-w1"), finish), both);
    let accept = BoardCall::TaskAccept { task_id: cf_proto::board::task_label(build), outcome: None };
    assert_eq!(told_by(None, accept), both);
    assert_eq!(told_by(None, BoardCall::TasksDeleteFinished), both);

    told_by(None, BoardCall::ProjectClose);
    for call in [BoardCall::ProjectArchive, BoardCall::ProjectRestore, removal(None, Some(false))] {
        let told = told_by(None, call);
        assert!(both.iter().all(|slug| told.iter().any(|one| one == slug)), "{told:?}");
        assert!(!told.iter().any(|slug| slug == "apart"), "{told:?}");
    }
    rt.deliver();
    assert!(rt.slots().values().all(|slot| slot.live.is_none()));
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
    let alpha = start_board(&rt, &dir, "alpha");
    let beta = start_board(&rt, &dir, "beta");
    start_board(&rt, &elsewhere, "gamma");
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
        session_id: None,
        name: name.into(),
        role,
        tier: role.takes_tasks().then_some(Tier::Standard),
        harness: harness.into(),
        model: None,
        effort: None,
        read: None,
        args: args_of(args),
        is_consensus_coordinator: false,
        in_consensus: false,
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
    let alpha = start_board(&rt, &dir, "alpha");
    in_alpha(hired("guide2", MemberRole::Counsel, "claude", &["--continue"])).unwrap();

    // A second board started in the folder with them is refused whole.
    let chief = cf_proto::board::MemberSpec { args: args_of(&["-c"]), ..spec("chief", MemberRole::Chief, "claude") };
    let call = BoardCall::ProjectStart {
        sessions: Vec::new(),
        dir: dir.to_string_lossy().into_owned(),
        name: Some("beta".into()),
        members: vec![chief],
        rules: None,
    };
    let why = refused(rt.handle(None, None, None, None, call), "alpha", "--resume <id>");
    assert!(why.starts_with("chief: "), "{why}");
    assert!(ledger.project_by_slug("beta").unwrap().is_none());
    let beta = start_board(&rt, &dir, "beta");

    // Wherever they are set on either board: a hire, a change, a Switch that reads the
    // arguments kept under the harness it goes to.
    refused(in_alpha(hired("guide9", MemberRole::Counsel, "claude", &["-r"])), "beta", "--resume <id>");
    refused(in_alpha(hired("w9", MemberRole::Worker, "codex", &["resume", "--last"])), "beta", "resume <id>");
    assert!(ledger.member_by_name(alpha.id, "guide9").unwrap().is_none());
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
    let add_worker = |args: &[&str]| hired("w7", MemberRole::Worker, "codex", args);
    refused(in_alpha(add_worker(&["-a", "never", "resume"])), "beta", "resume <id>");
    let switch = |name: &str| BoardCall::MemberSwitch {
        name: name.into(),
        harness: "claude".into(),
        model: None,
        effort: None,
        read: None,
        now: true,
        skip_history: false,
    };
    refused(in_alpha(switch("guide2")), "beta", "--resume <id>");
    // Codex's `--continue` is none of its own; it goes along to Claude Code, which reads it so.
    in_alpha(hired("guide5", MemberRole::Counsel, "codex", &["--continue"])).unwrap();
    refused(in_alpha(switch("guide5")), "beta", "--resume <id>");
    assert_eq!(ledger.member_by_name(alpha.id, "guide5").unwrap().unwrap().harness, "codex");
    let in_beta = rt.handle(None, Some("beta"), None, None, hired("guide2", MemberRole::Counsel, "claude", &["-c"]));
    refused(in_beta, "alpha", "--resume <id>");
    assert!(ledger.member_by_name(beta.id, "guide2").unwrap().is_none());

    // One named by its id, one kept by none, and a harness's own setting that is no "continue".
    in_alpha(hired("worker3", MemberRole::Worker, "claude", &["--resume", "4f1c2d3e"])).unwrap();
    in_alpha(hired("w8", MemberRole::Worker, "codex", &["-c", "model=\"o3\"", "resume", "4f1c2d3e"])).unwrap();
    in_alpha(change(&["--session-id", "4f1c2d3e"])).unwrap();
    assert_eq!(ledger.member_by_name(alpha.id, "w1").unwrap().unwrap().args, ["--session-id", "4f1c2d3e"]);
    in_alpha(add_worker(&["resume", "4f1c2d3e"])).unwrap();
    in_alpha(hired("tester", MemberRole::Tester, "claude", &["--no-session-persistence"])).unwrap();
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
    let alpha = start_board(&rt, &dir, "alpha");
    rt.set_paused(alpha.id, true);
    rt.handle(None, Some("alpha"), None, None, BoardCall::MemberRemove { name: "counsel".into() }).unwrap();
    for (name, args) in [("guide2", &["--continue"][..]), ("guide3", &["-c"]), ("guide4", &["--resume", "4f1c2d3e"])] {
        rt.handle(None, Some("alpha"), None, None, hired(name, MemberRole::Counsel, "claude", args)).unwrap();
    }
    rt.set_paused(alpha.id, false);
    let started = |name: &str| {
        let guide = ledger.member_by_name(alpha.id, name).unwrap().unwrap();
        rt.start_pane(&guide, PaneKey::own(guide.id));
        let slots = rt.slots();
        let slot = slots.get(&PaneKey::own(guide.id)).unwrap();
        (slot.live.is_some(), slot.start_error.clone())
    };

    // Alone in its folder: it starts.
    assert_eq!(started("guide2"), (true, None));

    start_board(&rt, &dir, "beta");
    let (live, why) = started("guide3");
    assert!(!live, "{why:?}");
    let why = why.unwrap();
    assert!(why.contains("another board works in that folder too (beta)") && why.contains("--resume <id>"), "{why}");
    assert_eq!(started("guide4"), (true, None));
}

/// Pausing or archiving supplies one status without a duplicate terminal reason.
fn assert_paused(rt: &BoardRuntime, p: &cf_ledger::Project, caller: &Caller, archived: bool) {
    let p = rt.board.ledger().project(p.id).unwrap().unwrap();
    let board = rt.view(&p, caller).unwrap();
    assert_eq!((board.project.paused, board.project.archived), (true, archived));
    let chief = board.members.into_iter().find(|m| m.name == "chief").unwrap();
    assert_eq!(chief.availability, cf_proto::Availability::Paused);
    assert_eq!(chief.held, None);
}

/// `m-4335`: a project is archived only once closed, none of its terminals running. Archived, it
/// is kept whole and closed over a restart of the host (its team, tasks, history, launch folder
/// and files); nothing resumes it or starts a member of it, what waits unread included, and
/// closing it again keeps it archived. Restored, it is closed with none of its terminals started,
/// and the person's Resume starts it. Each is done once for its `op_id`, and archived again it
/// keeps when it was first archived.
#[tokio::test]
async fn a_closed_project_archived_is_kept_whole_over_a_restart_and_restored_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let (rt, db) = file_runtime_at(tmp.path(), clock.clone());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let chief = rt.board.ledger().chief(p.id).unwrap().unwrap();
    rt.handle(None, Some("p"), None, None, project_task("Kept", Some("w1"))).unwrap();
    said_in(rt.board.ledger(), &chief, None, "sess-chief", "Chief said this.");
    let launched = tmp.path().join("launches").join("p").join("chief").join("role.md");
    std::fs::create_dir_all(launched.parent().unwrap()).unwrap();
    std::fs::write(&launched, "brief").unwrap();
    let kept = Path::new(&p.dir).join("keep.txt");
    std::fs::write(&kept, "work").unwrap();
    let archive = |rt: &Arc<BoardRuntime>, op| rt.handle(None, Some("p"), None, op, BoardCall::ProjectArchive);
    let restore = |rt: &Arc<BoardRuntime>, op| rt.handle(None, Some("p"), None, op, BoardCall::ProjectRestore);
    let archived_at = || -> Option<i64> {
        let sql = rusqlite::Connection::open(&db).unwrap();
        sql.query_row("SELECT archived_at_ms FROM projects WHERE slug = 'p'", [], |row| row.get(0)).unwrap()
    };
    let nothing_runs = |rt: &BoardRuntime| rt.slots().values().all(|slot| slot.live.is_none());

    // Active: refused. Closed, but with a terminal of it still running: refused as well.
    let active = archive(&rt, None).unwrap_err().to_string();
    assert!(active.contains("p is active; close it first before archiving (cf4 project close)"), "{active}");
    rt.handle(None, Some("p"), None, None, BoardCall::ProjectClose).unwrap();
    calls_from(&rt, PaneKey { member: w1.id, task: Some(1) }, "rg-w1");
    let running = archive(&rt, None).unwrap_err().to_string();
    assert!(running.contains("p is active; close it first"), "{running}");
    rt.slots().clear();
    assert_eq!(archived_at(), None);

    let BoardReply::ProjectArchived { project } = archive(&rt, Some("op-archive")).unwrap() else { panic!() };
    assert!(project.archived && project.paused, "{project:?}");
    assert_eq!(archived_at(), Some(i64::try_from(NOW).unwrap()));
    clock.advance(5_000);
    assert!(matches!(archive(&rt, None).unwrap(), BoardReply::ProjectArchived { project } if project.archived));
    assert_eq!(archived_at(), Some(i64::try_from(NOW).unwrap()), "archived again, as of when it first was");

    // Nothing starts it.
    let resume = rt.handle(None, Some("p"), None, None, BoardCall::ProjectResume).unwrap_err().to_string();
    assert!(resume.contains("p is archived; restore it first before resuming (cf4 project restore)"), "{resume}");
    for name in ["chief", "w1"] {
        let start = rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: name.into() });
        let why = start.unwrap_err().to_string();
        assert!(why.contains(&format!("p is archived; restore it first before starting {name}")), "{why}");
    }
    rt.deliver();
    assert!(nothing_runs(&rt) && rt.is_paused(p.id));
    let closed = rt.handle(None, Some("p"), None, None, BoardCall::ProjectClose).unwrap();
    assert!(
        matches!(&closed, BoardReply::ProjectClosed { project, ended, all_ended: true }
        if project.archived && project.paused && ended.is_empty()),
        "{closed:?}"
    );
    assert_paused(&rt, &p, &Caller::Person, true);
    let team: Vec<i64> = rt.board.ledger().members(p.id).unwrap().into_iter().map(|m| m.id).collect();
    drop(rt);

    // A restart of the host: archived, closed, and whole.
    let (rt, _) = file_runtime_at(tmp.path(), clock.clone());
    let ledger = rt.board.ledger();
    assert!(ledger.project(p.id).unwrap().unwrap().archived && rt.is_paused(p.id));
    let BoardReply::Projects { projects } = rt.handle(None, None, None, None, BoardCall::ProjectList).unwrap() else {
        panic!()
    };
    assert!(projects[0].archived && projects[0].paused, "{projects:?}");
    assert_eq!(ledger.members(p.id).unwrap().into_iter().map(|m| m.id).collect::<Vec<_>>(), team);
    assert_eq!(ledger.tasks(p.id).unwrap().into_iter().map(|task| task.title).collect::<Vec<_>>(), ["Kept"]);
    assert!(history_of(&rt, "p", "chief").contains("Chief said this."));
    assert!(launched.is_file());
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "work");
    rt.deliver();
    assert!(nothing_runs(&rt));

    // Restored: closed, with nothing started. The first archive's op_id has its first reply, and
    // archives nothing again.
    let BoardReply::ProjectRestored { project } = restore(&rt, Some("op-restore")).unwrap() else { panic!() };
    assert!(!project.archived && project.paused, "{project:?}");
    assert_eq!(archived_at(), None);
    assert!(nothing_runs(&rt) && rt.is_paused(p.id));
    assert!(
        matches!(archive(&rt, Some("op-archive")).unwrap(), BoardReply::ProjectArchived { project } if project.archived)
    );
    assert_eq!(archived_at(), None);
    assert!(matches!(restore(&rt, None).unwrap(), BoardReply::ProjectRestored { project } if project.paused));
    assert_paused(&rt, &p, &Caller::Person, false);

    // The person resumes it; restoring a project that is not archived leaves it running.
    let resumed = rt.handle(None, Some("p"), None, None, BoardCall::ProjectResume).unwrap();
    assert!(matches!(&resumed, BoardReply::ProjectResumed { started, .. } if started.contains(&"chief".to_owned())));
    assert!(!rt.is_paused(p.id));
    let again = restore(&rt, None).unwrap();
    assert!(matches!(&again, BoardReply::ProjectRestored { project } if !project.archived && !project.paused));
    assert!(!rt.is_paused(p.id));
}

/// `m-4335`: archiving and restoring are the person's alone; no member of an archived project is
/// started, whatever its role, a worker with a task in hand included, and its members are told
/// only the user restores it.
#[tokio::test]
async fn only_the_person_archives_or_restores_and_no_member_of_an_archived_project_starts() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    for (name, role) in [("guide1", MemberRole::Counsel), ("counsel", MemberRole::Counsel), ("w1", MemberRole::Worker)]
    {
        member_on(&rt, &p, name, role, "mock", None);
    }
    rt.handle(None, Some("p"), None, None, project_task("In hand", Some("w1"))).unwrap();
    let chief = rt.board.ledger().chief(p.id).unwrap().unwrap();
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, NOW).unwrap();
    calls_from(&rt, PaneKey::own(chief.id), "rg-chief");
    for call in [BoardCall::ProjectArchive, BoardCall::ProjectRestore] {
        let refused = rt.handle(Some("rg-chief"), Some("p"), None, Some("op-member"), call.clone()).unwrap_err();
        assert!(matches!(refused, BoardError::NotAllowed(_)), "{call:?}: {refused}");
    }
    rt.slots().clear();
    rt.handle(None, Some("p"), None, None, BoardCall::ProjectClose).unwrap();
    rt.handle(None, Some("p"), None, None, BoardCall::ProjectArchive).unwrap();
    for name in ["chief", "guide1", "counsel", "w1"] {
        let start = rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: name.into() });
        let why = start.unwrap_err().to_string();
        assert!(
            why.contains(&format!("p is archived; restore it first before starting {name} (cf4 project restore)")),
            "{name}: {why}"
        );
    }
    assert!(rt.slots().values().all(|slot| slot.live.is_none()));
    assert!(rt.board.ledger().project(p.id).unwrap().unwrap().archived);
    assert_paused(&rt, &p, &Caller::Member(chief), true);
}

/// `m-4335`, `MPSF`: archiving a board leaves another in its folder as it was, its terminal
/// running; and the archived one is still a board of that folder: the latest conversation there is
/// still refused to the other's members, and a lookup of the folder names both. Restored, it
/// leaves the other as it was again.
#[tokio::test]
async fn a_board_archived_leaves_the_other_in_its_folder_running_and_still_shares_the_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = runtime_of_named_harnesses(tmp.path());
    let dir = cf_base::paths::canonical(tmp.path()).unwrap().join("shared");
    std::fs::create_dir_all(&dir).unwrap();
    let board_in = |slug: &str| {
        let p = rt.board.ledger().project_add(slug, slug, &dir.to_string_lossy(), 1).unwrap();
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
        (p, chief)
    };
    let ((alpha, _), (beta, beta_chief)) = (board_in("alpha"), board_in("beta"));
    rt.board.ledger().run_grant_issue("rg-beta-chief", beta_chief.id, None, 1, NOW).unwrap();
    calls_from(&rt, PaneKey::own(beta_chief.id), "rg-beta-chief");
    let beta_runs = || {
        let slots = rt.slots();
        let live = slots.get(&PaneKey::own(beta_chief.id)).and_then(|slot| slot.live.as_ref());
        live.map(|live| live.pane_id.clone())
    };
    let listed = |grant: Option<&str>| match rt.handle(grant, None, None, None, BoardCall::ProjectList).unwrap() {
        BoardReply::Projects { projects } => projects.into_iter().map(|p| (p.slug, p.archived)).collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };

    rt.handle(None, Some("alpha"), None, None, BoardCall::ProjectClose).unwrap();
    rt.handle(None, Some("alpha"), None, None, BoardCall::ProjectArchive).unwrap();
    assert_eq!(beta_runs().as_deref(), Some("rg-beta-chief"));
    assert!(rt.is_paused(alpha.id) && !rt.is_paused(beta.id));
    assert!(!rt.board.ledger().project(beta.id).unwrap().unwrap().archived);
    assert_eq!(listed(None), [("alpha".to_owned(), true), ("beta".to_owned(), false)]);
    assert_eq!(listed(Some("rg-beta-chief")), [("beta".to_owned(), false)]);
    // Still a board of the folder: beta is told so, and a lookup of the folder names both.
    let latest = rt.check_latest_in_shared_folder(&beta.dir, Some(beta.id), "claude", &args_of(&["--continue"]));
    assert!(latest.is_err_and(|why| why.contains("(alpha)")));
    let lookup = BoardCall::ProjectLookup { dir: dir.to_string_lossy().into_owned() };
    let why = rt.handle(None, None, None, None, lookup).unwrap_err().to_string();
    assert!(why.contains("multiple projects already share") && why.contains("alpha, beta"), "{why}");
    // Beta's Chief goes on working.
    assert!(matches!(
        rt.handle(Some("rg-beta-chief"), None, None, None, BoardCall::Inbox),
        Ok(BoardReply::Inbox { .. })
    ));

    rt.handle(None, Some("alpha"), None, None, BoardCall::ProjectRestore).unwrap();
    assert_eq!(beta_runs().as_deref(), Some("rg-beta-chief"));
    assert!(rt.is_paused(alpha.id) && !rt.is_paused(beta.id));
    assert_eq!(listed(None), [("alpha".to_owned(), false), ("beta".to_owned(), false)]);
}

/// How many run grants the board has issued: one for each terminal it has launched.
fn grants_issued(db: &Path) -> i64 {
    let sql = rusqlite::Connection::open(db).unwrap();
    sql.query_row("SELECT COUNT(*) FROM run_grants", [], |row| row.get(0)).unwrap()
}

/// `T-1397` #1: a start on a new conversation still owed to a closed project's terminal is not
/// made once the project is archived, nor once it is restored: nothing of it starts until the
/// person resumes it. One owed in a closed project that is not archived is still made.
#[tokio::test]
async fn a_start_on_a_new_conversation_owed_to_an_archived_project_is_never_made() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let chief = PaneKey::own(rt.board.ledger().chief(p.id).unwrap().unwrap().id);
    let owe_a_new_start = |key: PaneKey| {
        let mut slots = rt.slots();
        let slot = slots.entry(key).or_default();
        slot.start_as_new = true;
        slot.note = Some(NEW_CONVERSATION.to_owned());
    };
    let in_p = |call| rt.handle(None, Some("p"), None, None, call);

    owe_a_new_start(chief);
    in_p(BoardCall::ProjectClose).unwrap();
    assert!(rt.slots()[&chief].start_as_new, "closing keeps it");
    in_p(BoardCall::ProjectArchive).unwrap();
    assert!(!rt.slots()[&chief].start_as_new && rt.slots()[&chief].note.is_none());
    rt.deliver();
    assert_eq!(grants_issued(&db), 0);
    // Owed again however late (a retry published after the archive is not, `watchers`): still
    // not made, by the retry or by any start.
    owe_a_new_start(chief);
    rt.deliver();
    assert!(rt.slots()[&chief].start_as_new, "the board's retry leaves an archived project's alone");
    rt.start_as_new(chief);
    let member = rt.board.ledger().member(chief.member).unwrap().unwrap();
    rt.start_pane(&member, chief);
    assert_eq!(grants_issued(&db), 0);
    assert!(rt.slots().values().all(|slot| slot.live.is_none()));
    rt.slots().get_mut(&chief).unwrap().start_as_new = false;

    in_p(BoardCall::ProjectRestore).unwrap();
    rt.deliver();
    assert_eq!(grants_issued(&db), 0, "restored, it is closed still");
    assert!(rt.slots().values().all(|slot| slot.live.is_none()));
    let resumed = in_p(BoardCall::ProjectResume).unwrap();
    assert!(matches!(&resumed, BoardReply::ProjectResumed { started, .. } if started == &["chief".to_owned()]));
    assert_eq!(grants_issued(&db), 1);

    // A closed project also keeps the start owed to a worker until Resume.
    let q = project_with_chief(&rt, tmp.path(), "q");
    let w1 = member_on(&rt, &q, "w1", MemberRole::Worker, "mock", None);
    rt.handle(None, Some("q"), None, None, project_task("Owed", Some("w1"))).unwrap();
    let task = rt.board.ledger().open_task_of(w1.id).unwrap().unwrap();
    let w1_task = PaneKey { member: w1.id, task: Some(task.id) };
    rt.handle(None, Some("q"), None, None, BoardCall::ProjectClose).unwrap();
    let before = grants_issued(&db);
    owe_a_new_start(w1_task);
    rt.deliver();
    assert!(rt.slots()[&w1_task].live.is_none());
    assert_eq!(grants_issued(&db), before);
    rt.handle(None, Some("q"), None, None, BoardCall::ProjectResume).unwrap();
    rt.deliver();
    assert!(rt.slots()[&w1_task].live.is_some() && !rt.slots()[&w1_task].start_as_new);
    assert_eq!(grants_issued(&db), before + 2, "the Chief and the worker start once");
}

/// `T-1397` #2: archiving an active project, refused, and restoring one that is not archived
/// change nothing: a terminal that failed to start as many times as it is tried is not tried
/// again, though something waits for it to read.
#[tokio::test]
async fn archiving_refused_or_restoring_nothing_tries_no_failed_start_again() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let chief = PaneKey::own(rt.board.ledger().chief(p.id).unwrap().unwrap().id);
    rt.board.say_about(&Caller::Person, &p, "chief", "Waiting for you.", None).unwrap();
    rt.slots().entry(chief).or_default().failed_starts = START_TRIES;

    let refused = rt.handle(None, Some("p"), None, None, BoardCall::ProjectArchive).unwrap_err();
    assert!(refused.to_string().contains("p is active"), "{refused}");
    assert!(matches!(
        rt.handle(None, Some("p"), None, None, BoardCall::ProjectRestore).unwrap(),
        BoardReply::ProjectRestored { project } if !project.archived && !project.paused
    ));
    assert_eq!(rt.slots()[&chief].failed_starts, START_TRIES);
    rt.deliver();
    assert_eq!(grants_issued(&db), 0);
    assert!(rt.slots()[&chief].live.is_none());
}

/// `T-1407`: a terminal that took its conversation up and ended before idle owes a start on a new
/// one. Whatever the person does as that conversation is retired (here an Archive, then a
/// Restore) comes after the start is owed, never between: so the Archive lets it go, and nothing
/// of the project starts once it is archived, nor once it is restored, until the person resumes
/// it.
#[tokio::test]
async fn a_start_owed_by_an_exit_before_idle_is_let_go_by_an_archive_made_as_it_ends() {
    use super::sessions::{live_mut, standing_resume};
    use std::sync::atomic::Ordering;
    use std::sync::mpsc;
    const PATIENCE: Duration = Duration::from_secs(90);

    let tmp = tempfile::tempdir().unwrap();
    let (rt, key, _) = standing_resume::standing(tmp.path(), &[], None);
    let in_p = |call| rt.handle(None, Some("p"), None, None, call);
    standing_resume::start(&rt);
    let pane = live_mut(&rt, key, |live| {
        assert!(live.took_up.is_some() && !live.telling.idle_seen());
        live.pane_id.clone()
    });
    let grants = || rt.run_gen.load(Ordering::SeqCst);
    let started = grants();

    // It ends before idle; as its conversation is retired, the person closes and archives the
    // project from elsewhere.
    let (paused, at_the_pause) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let (archived, archive_done) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let held = move || {
                paused.send(()).unwrap();
                let _ = released.recv_timeout(PATIENCE);
            };
            super::watchers::retired_before_owed::pausing(held, || rt.pane_ended(key, &pane));
        });
        at_the_pause.recv_timeout(PATIENCE).unwrap();
        scope.spawn(|| {
            in_p(BoardCall::ProjectClose).unwrap();
            archived.send(in_p(BoardCall::ProjectArchive)).unwrap();
        });
        // Held off by the board's turn until the start is owed.
        assert!(rt.turn.try_lock().is_err());
        assert!(archive_done.recv_timeout(Duration::from_millis(300)).is_err());
        release.send(()).unwrap();
        let archived = archive_done.recv_timeout(PATIENCE).unwrap();
        assert!(matches!(archived, Ok(BoardReply::ProjectArchived { project }) if project.archived));
    });
    let slot = |of: fn(&TerminalSlot) -> bool| of(&rt.slots()[&key]);
    assert!(slot(|slot| !slot.start_as_new && slot.ended_pane.is_none() && slot.note.is_none()));
    rt.deliver();
    assert_eq!(grants(), started);
    in_p(BoardCall::ProjectRestore).unwrap();
    rt.deliver();
    assert_eq!(grants(), started, "restored, it is closed still");
    assert!(slot(|slot| slot.live.is_none()));
    let resumed = in_p(BoardCall::ProjectResume).unwrap();
    assert!(matches!(&resumed, BoardReply::ProjectResumed { started, .. } if started == &["chief".to_owned()]));
    assert_eq!(grants(), started + 1);
}

/// `T-1907` / `T-1903`: count-only SQL badge paths preserve exact badge transitions, actual
/// approval message display in `BoardView`, and subsequent delivery after reading/closing inbox.
#[tokio::test]
async fn count_only_badges_track_transitions_approval_display_and_delivery_after_read_close() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
    let ledger = rt.board.ledger();
    ledger.run_grant_issue("rg-chief", chief.id, None, 1, NOW + 60_000).unwrap();
    ledger.run_grant_issue("rg-counsel", counsel.id, None, 1, NOW + 60_000).unwrap();
    for (member_id, pane, grant) in [(chief.id, "p-chief", "rg-chief"), (counsel.id, "p-counsel", "rg-counsel")] {
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 300 }, 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        rt.slots().insert(
            PaneKey::own(member_id),
            TerminalSlot { live: Some(dummy_live_pane(pane, grant, telling)), ..Default::default() },
        );
    }

    // 0 -> empty badges, no pending approvals.
    let initial = rt.view(&p, &Caller::Person).unwrap();
    assert_eq!((initial.unread_for_you, initial.project.inbox_for_you, initial.pending_approvals), (0, None, None));
    let mut rx = rt.subscribe();

    // 1. Chief writes a note to person -> badge transitions 0 -> 1 (`listed: true`).
    rt.handle(
        Some("rg-chief"),
        Some("p"),
        None,
        None,
        BoardCall::Say { to: "you".into(), body: "First status update.".into(), task_id: None },
    )
    .unwrap();
    assert_eq!(listed_of(&mut rx, "p"), [true]);
    let after_note = rt.view(&p, &Caller::Person).unwrap();
    assert_eq!((after_note.unread_for_you, after_note.project.inbox_for_you), (1, Some(1)));
    assert_eq!(after_note.pending_approvals, None);

    // 2. Counsel drafts a message to Chief -> badge transitions 1 -> 2 (`listed: true`),
    //    and `BoardView.pending_approvals` displays the full approval body & metadata!
    let draft_body = "Review the SQL badge COUNT(*) transition carefully.";
    let BoardReply::Message { message: draft, .. } = rt
        .handle(
            Some("rg-counsel"),
            Some("p"),
            None,
            None,
            BoardCall::Say { to: "chief".into(), body: draft_body.into(), task_id: None },
        )
        .unwrap()
    else {
        panic!("expected pending Message reply");
    };
    assert_eq!(listed_of(&mut rx, "p"), [true]);
    let with_draft = rt.view(&p, &Caller::Person).unwrap();
    assert_eq!((with_draft.unread_for_you, with_draft.project.inbox_for_you), (1, Some(2)));
    let pending = with_draft.pending_approvals.expect("pending approval must be displayed");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, draft.id);
    assert_eq!(pending[0].from, "counsel1");
    assert_eq!(pending[0].to, "chief");
    assert_eq!(pending[0].body, draft_body);

    // 3. Person approves Counsel's draft -> badge transitions 2 -> 1 (`listed: true`),
    //    `pending_approvals` clears, and Chief receives the approved message!
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::MessageApprove { message_id: draft.id.clone(), body: None, reviewed: Some(0) },
    )
    .unwrap();
    assert_eq!(listed_of(&mut rx, "p"), [true]);
    let after_approve = rt.view(&p, &Caller::Person).unwrap();
    assert_eq!((after_approve.unread_for_you, after_approve.project.inbox_for_you), (1, Some(1)));
    assert_eq!(after_approve.pending_approvals, None);
    let BoardReply::Inbox { messages: chief_inbox, .. } =
        rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Inbox).unwrap()
    else {
        panic!("expected Chief Inbox");
    };
    assert_eq!(chief_inbox.len(), 1);
    assert_eq!(chief_inbox[0].body, draft_body);
    assert_eq!(listed_of(&mut rx, "p"), [false]);
    // End Chief's turn so a subsequent inbox read starts a fresh turn.
    rt.record_report(PaneKey::own(chief.id), "p-chief", Some((ProgramState::Working, None)));
    rt.record_report(PaneKey::own(chief.id), "p-chief", Some((ProgramState::Idle, None)));
    let _ = listed_of(&mut rx, "p");

    // 4. Person reads/closes inbox -> badge transitions 1 -> None (`listed: true`).
    let BoardReply::Inbox { messages: person_inbox, .. } =
        rt.handle(None, Some("p"), None, None, BoardCall::Inbox).unwrap()
    else {
        panic!("expected Person Inbox");
    };
    assert_eq!(person_inbox.len(), 1);
    assert_eq!(listed_of(&mut rx, "p"), [true]);
    let after_read = rt.view(&p, &Caller::Person).unwrap();
    assert_eq!((after_read.unread_for_you, after_read.project.inbox_for_you), (0, None));

    // 5. Delivery after read/close: another message to person transitions None -> Some(1)
    //    (`listed: true`), and a follow-up message to Chief is delivered cleanly.
    rt.handle(
        Some("rg-chief"),
        Some("p"),
        None,
        None,
        BoardCall::Say { to: "you".into(), body: "Follow-up after inbox read.".into(), task_id: None },
    )
    .unwrap();
    assert_eq!(listed_of(&mut rx, "p"), [true]);
    let after_followup = rt.view(&p, &Caller::Person).unwrap();
    assert_eq!((after_followup.unread_for_you, after_followup.project.inbox_for_you), (1, Some(1)));
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::Say { to: "chief".into(), body: "Proceed after read.".into(), task_id: None },
    )
    .unwrap();
    let BoardReply::Inbox { messages: chief_next, .. } =
        rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Inbox).unwrap()
    else {
        panic!("expected Chief Inbox after read/close");
    };
    assert_eq!(chief_next.len(), 1);
    assert_eq!(chief_next[0].body, "Proceed after read.");
}
