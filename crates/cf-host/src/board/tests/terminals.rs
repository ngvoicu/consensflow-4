//! Members' terminals starting and reporting: status under heavy output, folder trust, a
//! coordinator's own start, and which harnesses a designer may run on.

use super::*;

#[cfg(unix)]
#[tokio::test]
async fn lifecycle_channel_never_drops_status_transitions_under_heavy_pty_output_flood() {
    let tmp = tempfile::tempdir().unwrap();
    let script = concat!(
        "printf '\\033]7501;state=idle\\007'; ",
        "printf '\\033]7501;state=working\\007'; ",
        "i=0; while [ $i -lt 1000 ]; do printf 'flood-line-%04d-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\\n' $i; i=$((i+1)); done; ",
        "printf '\\033]7501;state=done\\007'; ",
        "exit 0"
    );
    let mut cfg = PaneConfig::new("/bin/sh", tmp.path().to_string_lossy().into_owned());
    cfg.args = vec!["-c".to_owned(), script.to_owned()];
    cfg.inherit = Some(Vec::new());
    let pane = cf_panes::PaneHandle::spawn(cfg).unwrap();
    let mut lifecycle = pane.subscribe_lifecycle();
    // Intentionally leave the raw output channel unconsumed so it overflows while lifecycle stays lossless.
    let _unconsumed_output = pane.subscribe();

    let mut states = Vec::new();
    let mut exited = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !exited {
        match tokio::time::timeout_at(deadline, lifecycle.recv()).await {
            Ok(Ok(PaneLifecycleEvent::StatusChanged { root: Some(root), .. })) => states.push(root.state),
            Ok(Ok(PaneLifecycleEvent::Exited { .. })) => exited = true,
            Ok(Ok(PaneLifecycleEvent::StatusChanged { root: None, .. })) => {}
            Ok(Err(broadcast::error::RecvError::Lagged(n))) => panic!("lifecycle channel lagged by {n} events"),
            Ok(Err(broadcast::error::RecvError::Closed)) => exited = true,
            Err(_) => panic!("timed out waiting for pane lifecycle events; saw states={states:?}"),
        }
    }
    let snap = pane.snapshot();
    assert!(!snap.alive);
    assert!(
        states.contains(&ProgramState::Done)
            || snap.root_status.as_ref().is_some_and(|r| r.state == ProgramState::Done),
        "expected Done state across output flood; observed states={states:?}, snap={:?}",
        snap.root_status
    );
    if let Some(work_pos) = states.iter().position(|s| *s == ProgramState::Working) {
        assert!(
            states[work_pos..].contains(&ProgramState::Done),
            "Working transition observed without subsequent Done: {states:?}"
        );
    }
}

#[tokio::test]
async fn claude_folder_trust_osc_notifies_person_once_without_screen_scraping() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));

    let project_dir = tmp.path().join("claude-proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd { dir: project_dir.to_string_lossy().into_owned(), name: Some("cp".to_owned()) },
    )
    .unwrap();
    rt.handle(
        None,
        Some("cp"),
        None,
        None,
        BoardCall::MemberAdd {
            name: "chief".to_owned(),
            role: MemberRole::Chief,
            tier: None,
            harness: "mock".to_owned(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            own_hands: None,
        },
    )
    .unwrap();
    let chief = rt.board.ledger().member_by_name(1, "chief").unwrap().unwrap();
    let key = PaneKey::own(chief.id);
    let mut live = dummy_live_pane("p-claude", "rg-claude", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    live.started_on.0 = "claude".to_owned();
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });

    let perm_block = cf_proto::Osc7501Record {
        state: ProgramState::Blocked,
        kind: Some(cf_proto::BlockedKind::Permission),
        app: None,
        id: None,
        progress: None,
        msg: Some("Do you trust the files in this folder?".to_owned()),
    };
    assert!(BoardRuntime::is_folder_trust_block(&perm_block, rt.folder_trust_eligible(key, "p-claude")));
    // A harness that does not ask, and auth blocks, are never misclassified as folder trust.
    assert!(!BoardRuntime::is_folder_trust_block(&perm_block, (false, true, false)));
    let auth_block = cf_proto::Osc7501Record {
        state: ProgramState::Blocked,
        kind: Some(cf_proto::BlockedKind::Auth),
        app: None,
        id: None,
        progress: None,
        msg: None,
    };
    assert!(!BoardRuntime::is_folder_trust_block(&auth_block, (true, true, false)));

    // First call sends exactly one board note to the person naming the project directory; second is a no-op.
    assert!(rt.notify_folder_trust_once(key, "p-claude"));
    assert!(!rt.notify_folder_trust_once(key, "p-claude"));
    let for_you = rt.board.ledger().unread_for_person(1).unwrap();
    assert_eq!(for_you.len(), 1);
    assert!(for_you[0].body.contains("one-time folder trust"), "{}", for_you[0].body);
    assert!(for_you[0].body.contains("claude-proj"), "{}", for_you[0].body);
    assert!(for_you[0].body.contains("cf4 screen chief"), "{}", for_you[0].body);
}

#[tokio::test]
async fn a2_03_post_creation_coordinator_own_hands_auto_start() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));

    let project_dir = tmp.path().join("a203-proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd { dir: project_dir.to_string_lossy().into_owned(), name: Some("p".into()) },
    )
    .unwrap();

    // Hiring a Chief with `own_hands: Some(true)` and an `op_id` commits `own_hands = true` with
    // zero extra notes, and attempts post-commit auto-start outside `ledger.atomic` (mock fails
    // with start_error, proving `start_pane` ran after commit).
    let reply = rt
        .handle(
            None,
            Some("p"),
            None,
            Some("op-hire-chief"),
            BoardCall::MemberAdd {
                name: "chief".into(),
                role: MemberRole::Chief,
                tier: None,
                harness: "mock".into(),
                model: None,
                effort: None,
                read: None,
                args: Vec::new(),
                own_hands: Some(true),
            },
        )
        .unwrap();
    let BoardReply::Member { member: chief_view } = reply else {
        panic!("expected Member");
    };
    assert!(chief_view.own_hands);
    let chief = rt.board.ledger().member_by_name(1, "chief").unwrap().unwrap();
    assert!(chief.own_hands);
    assert!(rt.board.ledger().unread_for_member(chief.id).unwrap().is_empty());
    // Post-commit `start_pane` automatically launched the hired coordinator's pane!
    assert!(
        rt.slots().get(&PaneKey::own(chief.id)).is_some_and(|s| s.live.is_some() || s.ended_pane.is_some()),
        "hired Chief terminal should auto-start after SQLite commit"
    );
}

/// A team change writes no message and wakes nobody (`BFR-08`): a coordinator that has read is
/// told what changed with its next read, beside what it reads, a line a member (`+` joined, `~`
/// changed, `-` left), and the roles staffed now where its role brief changed with them. Asked
/// again in the same turn, it is given the same again; read once more, nothing is repeated.
#[tokio::test]
async fn a_team_change_is_told_with_a_coordinators_next_read_and_writes_no_message() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    member_on(&rt, &p, "r1", MemberRole::Reviewer, "mock", None, None);
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, 10_000).unwrap();
    let (brief, _) = rt.role_brief_for(&p, &chief, MemberRole::Chief, &rt.roles_held(p.id), text::Channel::Cli, false);
    let mut live = dummy_live_pane("p-chief", "rg-chief", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    live.has_read = true;
    live.brief_revision = fnv1a_64(brief.as_bytes());
    live.roster_snapshot = rt.roster_of(p.id, &chief);
    rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });
    let messages = || rt.board.ledger().messages_of(p.id).unwrap().len();
    let read = || match rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Inbox).unwrap() {
        BoardReply::Inbox { standing, again, messages, .. } => (standing, again, messages.len()),
        other => panic!("expected Inbox, got {other:?}"),
    };
    let live =
        |f: &dyn Fn(&mut LivePane)| f(rt.slots().get_mut(&PaneKey::own(chief.id)).unwrap().live.as_mut().unwrap());
    let turn_ends = || live(&|pane| pane.read_this_turn = None);

    // Hire a tester (a role new to the team), move w1's tier, fire r1 (the last reviewer).
    let before = messages();
    let hire = BoardCall::MemberAdd {
        name: "t1".into(),
        role: MemberRole::Tester,
        tier: Some(Tier::Standard),
        harness: "mock".into(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        own_hands: None,
    };
    rt.handle(None, Some("p"), None, None, hire).unwrap();
    rt.handle(None, Some("p"), None, None, BoardCall::MemberTier { name: "w1".into(), tier: Tier::Complex }).unwrap();
    rt.handle(None, Some("p"), None, None, BoardCall::MemberRemove { name: "r1".into(), handover_to: None }).unwrap();
    let notified = rt.handle(None, Some("p"), None, None, BoardCall::TeamNotify).unwrap();
    assert!(matches!(notified, BoardReply::TeamNotified { ref notified } if notified.is_empty()), "{notified:?}");
    assert_eq!(messages(), before, "a team change writes no message");
    assert!(rt.board.ledger().unread_for_member(chief.id).unwrap().is_empty());
    // Looking at the board takes nothing of what its next read tells.
    rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Show).unwrap();

    // Its next read carries it, beside the message it is brought.
    rt.board.say(&Caller::Person, &p, "chief", "Look at the team.").unwrap();
    let (standing, again, brought) = read();
    let told = standing.unwrap();
    assert_eq!((again, brought), (false, 1));
    assert_eq!(
        told,
        "The team changed since you last saw it:\n\
         + @t1: tester (standard) on mock\n\
         ~ @w1: worker (standard) on mock → worker (complex) on mock\n\
         - @r1: reviewer (standard) on mock\n\
         Staffed roles now: chief, tester, worker. Your role brief changed with them: read it again."
    );
    // Asked again in the same turn: the same, again.
    assert_eq!(read(), (Some(told), true, 1));
    // Read once more, in its next turn: nothing repeated.
    turn_ends();
    assert_eq!(read(), (None, false, 0));

    // A change of the roster alone, read in a new session that is briefed again: told beside
    // the brief, without the roles.
    rt.handle(None, Some("p"), None, None, BoardCall::MemberTier { name: "t1".into(), tier: Tier::Light }).unwrap();
    turn_ends();
    live(&|pane| pane.briefed = false);
    let tier_moved =
        "The team changed since you last saw it:\n~ @t1: tester (standard) on mock → tester (light) on mock";
    let BoardReply::Inbox { brief, standing, .. } =
        rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Inbox).unwrap()
    else {
        panic!("expected Inbox");
    };
    assert!(brief.is_some());
    assert_eq!(standing.as_deref(), Some(tier_moved));
    // Read again in that turn with nothing brought: what it carried is given again, should
    // the reply that carried it have been lost; in its next turn, nothing.
    assert_eq!(read(), (Some(tier_moved.to_owned()), false, 0));
    turn_ends();
    assert_eq!(read(), (None, false, 0));
    assert_eq!(messages(), before + 1, "the person's note alone");
}

/// A standing seat that has read once, as `dummy_live_pane` stands for it, seeing the team as
/// it is now.
fn read_once(rt: &BoardRuntime, p: &cf_ledger::Project, member: &cf_ledger::Member, grant: &str) {
    rt.board.ledger().run_grant_issue(grant, member.id, None, 1, 10_000).unwrap();
    let (brief, _) = rt.role_brief_for(p, member, member.role, &rt.roles_held(p.id), text::Channel::Cli, false);
    let mut live = dummy_live_pane(grant, grant, Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    live.has_read = true;
    live.brief_revision = fnv1a_64(brief.as_bytes());
    live.roster_snapshot = rt.roster_of(p.id, member);
    rt.slots().insert(PaneKey::own(member.id), TerminalSlot { live: Some(live), ..Default::default() });
}

/// What a member's read carries beside its messages, `(brief, standing)`, its turn ended after.
fn inbox_beside(rt: &Arc<BoardRuntime>, member: &cf_ledger::Member, grant: &str) -> (Option<String>, Option<String>) {
    let reply = rt.handle(Some(grant), Some("p"), None, None, BoardCall::Inbox).unwrap();
    rt.slots().get_mut(&PaneKey::own(member.id)).unwrap().live.as_mut().unwrap().read_this_turn = None;
    match reply {
        BoardReply::Inbox { brief, standing, .. } => (brief, standing),
        other => panic!("expected Inbox, got {other:?}"),
    }
}

fn hire(name: &str, role: MemberRole) -> BoardCall {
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
    }
}

/// A Counsel is told nothing of a sibling Counsel when the team changes, as the board hides it
/// from it (`BFR-08`): one hired, renamed or removed is no line of its next read. A worker hired
/// is told it, and the Chief is told of every Counsel.
#[tokio::test]
async fn a_counsel_is_told_nothing_of_a_sibling_counsel_when_the_team_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let counsel1 = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None, None);
    read_once(&rt, &p, &chief, "rg-chief");
    read_once(&rt, &p, &counsel1, "rg-counsel1");
    let counsel1_reads = || inbox_beside(&rt, &counsel1, "rg-counsel1").1;
    let chief_reads = || inbox_beside(&rt, &chief, "rg-chief").1.unwrap_or_default();

    rt.handle(None, Some("p"), None, None, hire("counsel2", MemberRole::Counsel)).unwrap();
    assert_eq!(counsel1_reads(), None);
    let told = chief_reads();
    assert!(told.contains("+ @counsel2: counsel on mock"), "{told}");

    let rename = BoardCall::MemberChange {
        name: "counsel2".into(),
        new_name: Some("counsel3".into()),
        harness: "mock".into(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
    };
    rt.handle(None, Some("p"), None, None, rename).unwrap();
    assert_eq!(counsel1_reads(), None);
    let told = chief_reads();
    assert!(told.contains("- @counsel2: counsel on mock") && told.contains("+ @counsel3: counsel on mock"), "{told}");

    rt.handle(None, Some("p"), None, None, BoardCall::MemberRemove { name: "counsel3".into(), handover_to: None })
        .unwrap();
    assert_eq!(counsel1_reads(), None);
    assert!(chief_reads().contains("- @counsel3: counsel on mock"));

    // A worker hired, then its tier moved: told to Counsel, without a sibling.
    rt.handle(None, Some("p"), None, None, hire("w1", MemberRole::Worker)).unwrap();
    let told = counsel1_reads().unwrap();
    assert!(told.contains("+ @w1: worker (standard) on mock") && !told.contains("counsel"), "{told}");
    assert!(chief_reads().contains("+ @w1: worker (standard) on mock"));
    rt.handle(None, Some("p"), None, None, BoardCall::MemberTier { name: "w1".into(), tier: Tier::Complex }).unwrap();
    let moved = "~ @w1: worker (standard) on mock → worker (complex) on mock";
    let told = counsel1_reads().unwrap();
    assert!(told.contains(moved) && !told.contains("counsel"), "{told}");
    assert!(chief_reads().contains(moved));
}

/// A terminal handed its role brief at launch, whose team changed before its first read, is
/// given its brief as it is now with that read, and no line of what changed, then or with its
/// next read; with nothing changed, its first read gives no brief again (`BFR-08`).
#[tokio::test]
async fn a_launch_brief_gone_stale_before_the_first_read_is_given_anew_with_it() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, 10_000).unwrap();
    let brief_now =
        || rt.role_brief_for(&p, &chief, MemberRole::Chief, &rt.roles_held(p.id), text::Channel::Cli, false).0;
    // Launched briefed, not read yet.
    let launch = || {
        let brief = brief_now();
        let mut live = dummy_live_pane("p-chief", "rg-chief", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
        assert!(live.briefed && !live.has_read);
        live.brief_revision = fnv1a_64(brief.as_bytes());
        live.roster_snapshot = rt.roster_of(p.id, &chief);
        rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });
        brief
    };
    let read = || inbox_beside(&rt, &chief, "rg-chief");

    launch();
    assert_eq!(read(), (None, None));

    // The first tester hired after launch, before the first read.
    let launched = launch();
    rt.handle(None, Some("p"), None, None, hire("t1", MemberRole::Tester)).unwrap();
    let (brief, standing) = read();
    let brief = brief.expect("the brief as it is now");
    assert_ne!(brief, launched);
    assert_eq!(brief, brief_now());
    assert_eq!(standing, None);
    assert_eq!(read(), (None, None), "nothing of the tester told again");
}

#[tokio::test]
async fn designer_validation_precedes_model_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let cfg = BoardConfig {
        ledger_path: tmp.path().join("unused.sqlite3"),
        launches_root: tmp.path().join("launches"),
        cf4: PathBuf::from("/usr/bin/true"),
        env: Env::from_pairs([("HOME", tmp.path().as_os_str().to_os_string())]),
        harnesses: vec![Arc::new(MockHarness("mock")), Arc::new(MockHarness("codex"))],
        leftovers: Leftovers::End,
        #[cfg(feature = "fault-inject")]
        crash_at: None,
    };
    let rt = BoardRuntime::open_with(
        Ledger::in_memory().unwrap(),
        clock,
        cfg,
        &tmp.path().join("host.sock"),
        Arc::new(PaneRegistry::new()),
        tokio::runtime::Handle::current(),
    )
    .unwrap();
    let project_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    let designer = |name: &str, harness: &str, model: Option<&str>| cf_proto::board::MemberSpec {
        name: name.into(),
        role: MemberRole::Designer,
        harness: harness.into(),
        model: model.map(str::to_owned),
        effort: None,
        read: None,
        args: Vec::new(),
        own_hands: false,
        tier: None,
        backup_of: None,
    };
    // An explicit model is refused with the Designer invariant, before any model-list check.
    let err = rt
        .handle(
            None,
            None,
            None,
            None,
            BoardCall::ProjectStart {
                dir: project_dir.to_string_lossy().into_owned(),
                name: None,
                members: vec![designer("des1", "codex", Some("no-such-model"))],
                specs: None,
            },
        )
        .unwrap_err();
    assert!(format!("{err}").contains("no model or effort"), "{err}");
    // An unsupported harness is likewise refused before model-list validation.
    let err = rt
        .handle(
            None,
            None,
            None,
            None,
            BoardCall::ProjectStart {
                dir: project_dir.to_string_lossy().into_owned(),
                name: None,
                members: vec![designer("des1", "mock", None)],
                specs: None,
            },
        )
        .unwrap_err();
    assert!(format!("{err}").contains("runs on Codex or Antigravity"), "{err}");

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
    let add = |harness: &str, model: Option<&str>| {
        rt.handle(
            None,
            Some(&project.slug),
            None,
            None,
            BoardCall::MemberAdd {
                name: "des1".into(),
                role: MemberRole::Designer,
                tier: None,
                harness: harness.into(),
                model: model.map(str::to_owned),
                effort: None,
                read: None,
                args: Vec::new(),
                own_hands: None,
            },
        )
        .unwrap_err()
    };
    let err = add("codex", Some("no-such-model"));
    assert!(format!("{err}").contains("no model or effort"), "{err}");
    let err = add("mock", None);
    assert!(format!("{err}").contains("runs on Codex or Antigravity"), "{err}");
}

#[test]
fn image_designer_harnesses_match_harnesses_that_can_generate_images() {
    let mut capable: Vec<&str> = cf_harness::all()
        .iter()
        .filter(|harness| harness.meta().capabilities.can_generate_images)
        .map(|harness| harness.id())
        .collect();
    capable.sort_unstable();
    let mut expected: Vec<&str> = cf_engine::board::IMAGE_DESIGNER_HARNESSES.to_vec();
    expected.sort_unstable();
    assert_eq!(capable, expected);
}

/// A task's terminal running now, as a start leaves it: its pane, and the grant it was issued.
fn task_terminal(rt: &BoardRuntime, member: &cf_ledger::Member, task: i64, grant: &str) -> PaneKey {
    rt.board.ledger().run_grant_issue(grant, member.id, Some(task), 1, NOW).unwrap();
    let key = PaneKey { member: member.id, task: Some(task) };
    let live = dummy_live_pane(grant, grant, Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
    key
}

#[tokio::test]
async fn cancelling_a_feature_ends_its_tasks_terminals_and_gives_their_slots_what_waits() {
    use cf_proto::board::task_label;
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = Caller::Member(member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None));
    let lead1_m = member_on(&rt, &p, "lead1", MemberRole::Lead, "mock", None, None);
    let lead2_m = member_on(&rt, &p, "lead2", MemberRole::Lead, "mock", None, None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None, None);
    let w3 = member_on(&rt, &p, "w3", MemberRole::Worker, "mock", None, None);
    let (lead1, lead2) = (Caller::Member(lead1_m.clone()), Caller::Member(lead2_m.clone()));
    let board = &rt.board;
    let feature = |to: &Caller, title: &str| {
        let task = board.task_new_given(&chief, &p, title, "Build it.", &member_of_caller(to).name).unwrap();
        board.inbox(to, &p).unwrap();
        task
    };
    let one = feature(&lead1, "One");
    let _two = feature(&lead2, "Two");
    // lead1's tasks run in w1's and w2's terminals; w2's stands on a spent quota.
    let on_w1 = board.task_new_given(&lead1, &p, "On w1", "Do.", "w1").unwrap();
    let on_w2 = board.task_new_given(&lead1, &p, "On w2", "Do.", "w2").unwrap();
    let w1_key = task_terminal(&rt, &w1, on_w1.id, "rg-w1-t");
    let w2_key = task_terminal(&rt, &w2, on_w2.id, "rg-w2-t");
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&w2_key).unwrap().live.as_mut().unwrap();
        live.quota_error_until_ms = Some(EpochMs::from_raw(NOW + 60_000));
        live.quota_recover_on_unread = true;
    }
    board.ledger().member_cooldown_set(w2.id, NOW + 3_600_000, "quota").unwrap();
    board.ledger().pending_handoff_set(on_w2.id, w2.id, w1.id, "quota", NOW).unwrap();
    // The other feature's task waits in w1's line; the leads' own terminals run.
    let waits = board.task_new_given(&lead2, &p, "Waits for w1", "Do.", "w1").unwrap();
    assert_eq!(waits.state, cf_proto::TaskState::Lined);
    read_once(&rt, &p, &lead1_m, "rg-lead1");
    read_once(&rt, &p, &lead2_m, "rg-lead2");
    // w3 is mid-turn on the other feature's task, with one of lead1's in its line behind it.
    let w3_busy = board.task_new_given(&lead2, &p, "Busy on w3", "Do.", "w3").unwrap();
    let w3_key = task_terminal(&rt, &w3, w3_busy.id, "rg-w3-t");
    board.ledger().turn_began(w3.id, NOW).unwrap();
    let behind_w3 = board.task_new_given(&lead1, &p, "Behind w3", "Do.", "w3").unwrap();
    assert_eq!(behind_w3.state, cf_proto::TaskState::Lined);

    let cancel = |reason: &str| {
        rt.handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::TaskCancel { task_id: task_label(one.id), reason: Some(reason.into()) },
        )
    };
    let reply = cancel("scope changed").unwrap();
    let BoardReply::TaskCancelled { task, cascaded, already_cancelled } = reply else {
        panic!("expected TaskCancelled, got {reply:?}")
    };
    assert_eq!((task.id, already_cancelled), (task_label(one.id), false));
    assert_eq!(cascaded, [task_label(on_w1.id), task_label(on_w2.id), task_label(behind_w3.id)]);

    // Each task's terminal is over: its slot (with its quota wait), grant and handoff gone.
    for (key, grant) in [(w1_key, "rg-w1-t"), (w2_key, "rg-w2-t")] {
        assert!(!rt.slots().contains_key(&key), "{key:?}");
        assert!(board.ledger().run_grant_lookup(grant).unwrap().unwrap().revoked_at_ms.is_some(), "{grant}");
    }
    assert!(board.ledger().pending_handoff_get(on_w2.id).unwrap().is_none());
    // w2's account still rests; the leads' own terminals run on, their grants good.
    assert!(board.ledger().member_cooldown_active(w2.id, NOW).unwrap().is_some());
    for (lead, grant) in [(&lead1_m, "rg-lead1"), (&lead2_m, "rg-lead2")] {
        assert!(rt.slots().get(&PaneKey::own(lead.id)).is_some_and(|slot| slot.live.is_some()), "{}", lead.name);
        assert_eq!(board.ledger().run_grant_lookup(grant).unwrap().unwrap().revoked_at_ms, None, "{grant}");
    }
    // A task of it that never started ends nothing of its member's: w3 runs on, mid-turn.
    assert!(rt.slots().get(&w3_key).is_some_and(|slot| slot.live.is_some()));
    assert_eq!(board.ledger().run_grant_lookup("rg-w3-t").unwrap().unwrap().revoked_at_ms, None);
    assert!(board.ledger().turn_under_way(w3.id).unwrap().is_some());
    // w1's slot is free: the other feature's task waiting for it is given now.
    assert_eq!(board.ledger().task(waits.id).unwrap().unwrap().state, cf_proto::TaskState::Queued);

    // Cancelled before, with a task of it left running (a store of before the cascade): cancelled
    // again, only that task is, and its terminal ended.
    let left = board.ledger().task_add(p.id, "Left", "", NOW).unwrap();
    board.ledger().task_set_parent_feature(left.id, Some(one.id)).unwrap();
    board.ledger().task_set_assignee(left.id, Some(w2.id), NOW).unwrap();
    board.ledger().task_set_state(left.id, cf_proto::TaskState::Working, NOW).unwrap();
    let left_key = task_terminal(&rt, &w2, left.id, "rg-w2-left");
    let reply = cancel("tidy up").unwrap();
    let BoardReply::TaskCancelled { cascaded, already_cancelled, .. } = reply else {
        panic!("expected TaskCancelled, got {reply:?}")
    };
    assert_eq!((cascaded, already_cancelled), (vec![task_label(left.id)], true));
    assert!(!rt.slots().contains_key(&left_key));
    assert!(board.ledger().run_grant_lookup("rg-w2-left").unwrap().unwrap().revoked_at_ms.is_some());
    // Nothing of it is left: refused, as before.
    assert!(matches!(cancel("again"), Err(BoardError::Refused(_))));
}

fn member_of_caller(caller: &Caller) -> &cf_ledger::Member {
    match caller {
        Caller::Member(member) => member,
        Caller::Person => panic!("the person is not a team member"),
    }
}
