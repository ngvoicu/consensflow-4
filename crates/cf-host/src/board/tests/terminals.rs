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

    let p = project_of(&rt, tmp.path(), "claude-proj");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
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
        blocked_seq: None,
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
        blocked_seq: None,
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

/// Hired once its project began, a Counsel's terminal is started after its row is committed, never
/// inside the transaction; a lead's waits for its first feature. Nothing is written to either.
#[tokio::test]
async fn a_counsel_hired_on_a_running_project_is_started_once_committed_and_a_lead_waits() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    for (name, role, started) in [("counsel", MemberRole::Counsel, true), ("lead1", MemberRole::Lead, false)] {
        rt.handle(None, Some("p"), None, Some(&format!("op-{name}")), hire(name, role)).unwrap();
        let member = rt.board.ledger().member_by_name(p.id, name).unwrap().unwrap();
        assert!(rt.board.ledger().unread_for_member(member.id).unwrap().is_empty());
        let slots = rt.slots();
        let ran =
            slots.get(&PaneKey::own(member.id)).is_some_and(|slot| slot.live.is_some() || slot.ended_pane.is_some());
        assert_eq!(ran, started, "{name}");
    }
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
    let brief = rt.role_brief_for(&chief, MemberRole::Chief, &rt.roles_held(p.id), text::Channel::Cli);
    let mut live = dummy_live_pane("p-chief", "rg-chief", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    live.has_read = true;
    live.brief_revision = fnv1a_64(brief.as_bytes());
    live.team_told = Some(rt.roster_of(p.id, &chief));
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
    };
    rt.handle(None, Some("p"), None, None, hire).unwrap();
    rt.handle(None, Some("p"), None, None, BoardCall::MemberTier { name: "w1".into(), tier: Tier::Complex }).unwrap();
    rt.handle(None, Some("p"), None, None, BoardCall::MemberRemove { name: "r1".into(), handover_to: None }).unwrap();
    let notified = rt.handle(None, Some("p"), None, None, BoardCall::TeamNotify).unwrap();
    assert!(matches!(notified, BoardReply::TeamNotified { ref notified } if notified.is_empty()), "{notified:?}");
    assert_eq!(messages(), before, "a team change writes no message");
    assert!(rt.board.ledger().unread_for_member(chief.id).unwrap().is_empty());
    // Looking at the board takes nothing of what its next read tells.
    rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap();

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
    let brief = rt.role_brief_for(member, member.role, &rt.roles_held(p.id), text::Channel::Cli);
    let mut live = dummy_live_pane(grant, grant, Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    live.has_read = true;
    live.brief_revision = fnv1a_64(brief.as_bytes());
    live.team_told = Some(rt.roster_of(p.id, member));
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
/// given its brief as it is now with that read, and what changed of the team its conversation was
/// told beside it, once: not with its next read (`BFR-08`, `BCC-05`). The brief is said to replace
/// the launch's, which its harness still carries. With nothing changed, its first read gives neither.
#[tokio::test]
async fn a_launch_brief_gone_stale_before_the_first_read_is_given_anew_with_it() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, 10_000).unwrap();
    let brief_now = || rt.role_brief_for(&chief, MemberRole::Chief, &rt.roles_held(p.id), text::Channel::Cli);
    // Launched briefed, not read yet.
    let launch = || {
        let brief = brief_now();
        let mut live = dummy_live_pane("p-chief", "rg-chief", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
        assert!(live.briefed && !live.has_read);
        live.brief_revision = fnv1a_64(brief.as_bytes());
        live.launch_revision = live.brief_revision;
        live.team_told = Some(rt.roster_of(p.id, &chief));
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
    assert_eq!(brief, format!("{}\n\n{}", text::BRIEF_REPLACES_EARLIER, brief_now()));
    assert_eq!(standing.as_deref(), Some("The team changed since you last saw it:\n+ @t1: tester (standard) on mock"));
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
    let team = |harness: &str, model: Option<&str>| {
        let designer = cf_proto::board::MemberSpec {
            model: model.map(str::to_owned),
            ..spec("des1", MemberRole::Designer, harness)
        };
        vec![spec("chief", MemberRole::Chief, "mock"), designer]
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
                members: team("codex", Some("no-such-model")),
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
                members: team("mock", None),
                specs: None,
            },
        )
        .unwrap_err();
    assert!(format!("{err}").contains("runs on Codex or Antigravity"), "{err}");

    let project = project_with_chief(&rt, tmp.path(), "demo");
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
        live.quota_recover_now = true;
        live.quota_recover_on_unread = true;
    }
    board.ledger().member_cooldown_set(w2.id, NOW + 3_600_000, "quota").unwrap();
    board.ledger().pending_handoff_seed_legacy(on_w2.id, w2.id, w1.id, "quota", NOW).unwrap();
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

/// A folder of the test's own under the workspace's `target/`, never the system's temporary
/// folder (`.specs/board-connection`, Testing Strategy).
fn project_scratch() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch");
    std::fs::create_dir_all(&root).unwrap();
    tempfile::tempdir_in(cf_base::paths::canonical(root).unwrap()).unwrap()
}

/// The board's MCP server each launch handed its harness, by the harness it was for.
type McpSeen = Arc<Mutex<Vec<(&'static str, McpServer)>>>;

/// The mock harness, keeping the board's MCP server each launch hands it: opted in or not
/// ([`Harness::board_link`]), with MCP support or without.
struct McpKept {
    id: &'static str,
    opts_in: bool,
    supports_mcp: bool,
    seen: McpSeen,
}

impl Harness for McpKept {
    fn id(&self) -> &'static str {
        self.id
    }

    fn meta(&self) -> cf_harness::HarnessMeta {
        cf_harness::HarnessMeta {
            capabilities: cf_harness::HarnessCapabilities { supports_mcp: self.supports_mcp, ..Default::default() },
            ..MockHarness(self.id).meta()
        }
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        self.seen.lock().unwrap().push((self.id, member.mcp.cloned().expect("the board's MCP server")));
        MockHarness(self.id).launch(member)
    }

    fn board_link(&self) -> bool {
        self.opts_in
    }
}

/// One of the real adapters under a name of the test's own: its own `board_link` and MCP
/// support, launched as the mock is, so that no installed harness is looked for or run.
struct AsAdapter {
    id: &'static str,
    adapter: Arc<dyn Harness>,
    seen: McpSeen,
}

impl AsAdapter {
    fn new(adapter: Arc<dyn Harness>, seen: &McpSeen) -> Self {
        let id = match adapter.id() {
            "claude" => "as-claude",
            "codex" => "as-codex",
            "pi" => "as-pi",
            "devin" => "as-devin",
            "muse" => "as-muse",
            "agy" => "as-agy",
            other => panic!("a new adapter, {other}: add it to this test"),
        };
        Self { id, adapter, seen: Arc::clone(seen) }
    }
}

impl Harness for AsAdapter {
    fn id(&self) -> &'static str {
        self.id
    }

    fn meta(&self) -> cf_harness::HarnessMeta {
        cf_harness::HarnessMeta { capabilities: self.adapter.meta().capabilities, ..MockHarness(self.id).meta() }
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        self.seen.lock().unwrap().push((self.adapter.id(), member.mcp.cloned().expect("the board's MCP server")));
        MockHarness(self.id).launch(member)
    }

    fn board_link(&self) -> bool {
        self.adapter.board_link()
    }
}

/// What a started run holds, read from its slot at once, before anything else is heard of it.
struct Started {
    grant: String,
    link: Option<MemberLink>,
    first: FirstAttempt,
    /// What its launch left of what it was told and read, which a link's proof must not change.
    told: (bool, bool, bool, Option<ProgramState>, bool, bool, bool),
}

fn start(rt: &Arc<BoardRuntime>, member: &cf_ledger::Member, key: PaneKey) -> Started {
    rt.start_pane(member, key);
    let slots = rt.slots();
    let slot = slots.get(&key).expect("its slot");
    let live = slot.live.as_ref().unwrap_or_else(|| panic!("not started: {:?}", slot.start_error));
    Started {
        grant: live.grant.clone(),
        link: live.link.clone(),
        first: live.first,
        told: (
            live.has_read,
            live.read_this_turn.is_none(),
            live.early_read.is_none(),
            live.telling.state(),
            live.telling.in_turn(),
            live.telling.line_waits_for_enter(),
            live.telling.idle_seen(),
        ),
    }
}

/// The last MCP server handed to a launch: whose, its arguments, and its environment.
fn last_mcp(seen: &McpSeen) -> (&'static str, McpServer) {
    seen.lock().unwrap().last().cloned().expect("a launch")
}

/// The board's MCP server's environment, by name, as every launch is given it.
const MCP_ENV: [&str; 4] = ["CF4_SOCKET", "CF4_MEMBER", "CF4_ROLE", "CF4_CHANNEL"];

fn env_of<'a>(mcp: &'a McpServer, name: &str) -> &'a str {
    mcp.env.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()).unwrap_or_default()
}

/// BC-03 (`.specs/board-connection`): a harness that opts in, with MCP support, has the board's
/// MCP server started in member mode, and its run is held as Pending with its first attempt
/// unused, for a task's terminal and a standing seat alike. The link names the run's grant
/// generation and its launch role, never the grant, which reaches the server in its environment
/// alone. The launch proves nothing and changes nothing else of the run. The same terminal
/// started again is a new run: a newer generation, a fresh Pending, and the old grant revoked.
#[tokio::test]
async fn opted_in_launch_marks_member_mcp() {
    let tmp = project_scratch();
    let seen: McpSeen = Arc::default();
    let kept = |id, opts_in| McpKept { id, opts_in, supports_mcp: true, seen: Arc::clone(&seen) };
    let rt = make_runtime_with(
        tmp.path(),
        Arc::new(ManualClock::at(NOW)),
        vec![Arc::new(kept("linked", true)), Arc::new(kept("plain", false))],
    );
    let p = project_of(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "linked", None, None);
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "linked", None, None);
    let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "plain", None, None);
    let ledger = rt.board.ledger();

    // The same launch of a harness that does not opt in, for what a launch leaves of a run.
    let plain = start(&rt, &w2, routed_task_on(&rt, &p, &w2));
    assert_eq!((plain.link, plain.first), (None, FirstAttempt::Unused));

    let task = routed_task_on(&rt, &p, &w1);
    let seat = PaneKey::own(chief.id);
    let mut links = Vec::new();
    for (member, key, role) in [(&w1, task, MemberRole::Worker), (&chief, seat, MemberRole::Chief)] {
        let run = start(&rt, member, key);
        let (whose, mcp) = last_mcp(&seen);
        assert_eq!(whose, "linked");
        assert_eq!(mcp.args, ["mcp", "member"], "{role:?}");
        assert_eq!((mcp.name.as_str(), mcp.command.as_str()), ("cf-board", "/usr/bin/true"));
        let names: Vec<&str> = mcp.env.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, MCP_ENV);
        assert_eq!((env_of(&mcp, "CF4_ROLE"), env_of(&mcp, "CF4_CHANNEL")), (role.word(), "mcp"));
        // The grant is in the server's environment alone: not in its arguments or command,
        // and not in what the run holds of its link.
        assert_eq!(env_of(&mcp, "CF4_MEMBER"), run.grant);
        assert!(!mcp.args.iter().chain([&mcp.command]).any(|said| said.contains(&run.grant)));
        let link = run.link.clone().expect("an opted-in run has a link");
        assert!(!format!("{link:?} {:?}", run.first).contains(&run.grant));

        // Pending, for this run: its grant's own generation and its launch role.
        let grant = ledger.run_grant_lookup(&run.grant).unwrap().expect("its grant");
        assert_eq!((grant.member_id, grant.task_id, grant.revoked_at_ms), (member.id, key.task, None));
        assert_eq!(link.state, member_link::LinkState::Pending);
        assert_eq!((link.run_gen, link.role), (grant.run_gen, role));
        assert_eq!(link.role.word(), env_of(&mcp, "CF4_ROLE"));
        assert_eq!(link.since_ms, NOW_EPOCH);
        // Its first attempt unused, and nothing proven or told by the launch.
        assert_eq!(run.first, FirstAttempt::Unused);
        assert_eq!(run.told, plain.told, "{role:?}");
        assert!(!run.told.0, "nothing read");
        links.push((key, run.grant, link));
    }
    let (_, task_grant, task_link) = &links[0];
    let (_, _, seat_link) = &links[1];
    assert!(seat_link.run_gen > task_link.run_gen, "each run its own generation");

    // The task's terminal ends, and is started again: a new run.
    let ended = rt.slots().get_mut(&task).unwrap().live.take().expect("its run");
    assert_eq!(ended.link.as_ref(), Some(task_link));
    drop(ended);
    let again = start(&rt, &w1, task);
    let link = again.link.clone().expect("a new link");
    assert_ne!(&again.grant, task_grant);
    assert!(link.run_gen > seat_link.run_gen, "a newer generation than any before");
    assert_eq!(link.run_gen, ledger.run_grant_lookup(&again.grant).unwrap().unwrap().run_gen);
    assert_eq!(
        (link.state, link.role, again.first),
        (member_link::LinkState::Pending, MemberRole::Worker, FirstAttempt::Unused)
    );
    assert!(ledger.run_grant_lookup(task_grant).unwrap().unwrap().revoked_at_ms.is_some(), "the old run's grant");
    assert_eq!(last_mcp(&seen).1.args, ["mcp", "member"]);
}

/// BC-A19, BC-A26 (`.specs/board-connection`). Only Codex starts the board's MCP server in
/// member mode and gets a link. The other five adapters, the mocks and the fixture panes
/// keep their original launches, for a task's terminal and a standing seat alike.
#[tokio::test]
async fn not_opted_in_launch_is_unchanged() {
    let tmp = project_scratch();
    let seen: McpSeen = Arc::default();
    let mut harnesses: Vec<Arc<dyn Harness>> = vec![
        Arc::new(MockHarness("mock")),
        Arc::new(McpKept { id: "plain", opts_in: false, supports_mcp: true, seen: Arc::clone(&seen) }),
        Arc::new(McpKept { id: "no-mcp", opts_in: true, supports_mcp: false, seen: Arc::clone(&seen) }),
    ];
    let adapters = cf_harness::all();
    for adapter in &adapters {
        assert_eq!(adapter.board_link(), adapter.id() == "codex", "{}", adapter.id());
        harnesses.push(Arc::new(AsAdapter::new(Arc::clone(adapter), &seen)));
    }
    let ids: Vec<&'static str> = harnesses.iter().map(|harness| harness.id()).collect();
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), harnesses);
    let p = project_with_chief(&rt, tmp.path(), "p");

    for id in ids {
        let worker = member_on(&rt, &p, &format!("w-{id}"), MemberRole::Worker, id, None, None);
        let lead = member_on(&rt, &p, &format!("l-{id}"), MemberRole::Lead, id, None, None);
        for (member, key) in [(&worker, routed_task_on(&rt, &p, &worker)), (&lead, PaneKey::own(lead.id))] {
            let before = seen.lock().unwrap().len();
            let run = start(&rt, member, key);
            assert_eq!(run.first, FirstAttempt::Unused, "{id}");
            let expected: &[&str] = if id == "as-codex" {
                let link = run.link.expect("Codex has a link");
                assert_eq!((link.state, link.role), (member_link::LinkState::Pending, member.role));
                &["mcp", "member"]
            } else {
                assert_eq!(run.link, None, "{id}");
                &["mcp"]
            };
            if id == "mock" {
                assert_eq!(seen.lock().unwrap().len(), before);
                continue;
            }
            let (_, mcp) = last_mcp(&seen);
            assert_eq!(mcp.args, expected, "{id}");
            assert_eq!(mcp.command, "/usr/bin/true");
            let names: Vec<&str> = mcp.env.iter().map(|(name, _)| name.as_str()).collect();
            assert_eq!(names, MCP_ENV, "{id}");
            assert_eq!(env_of(&mcp, "CF4_MEMBER"), run.grant);
            assert_eq!(env_of(&mcp, "CF4_ROLE"), member.role.word());
        }
    }

    // Each real adapter's board MCP server, as its launch is handed it.
    let mut by_adapter: Vec<(&str, Vec<String>)> = Vec::new();
    for (whose, mcp) in seen.lock().unwrap().iter() {
        if adapters.iter().any(|adapter| adapter.id() == *whose) && !by_adapter.iter().any(|(id, _)| id == whose) {
            by_adapter.push((whose, mcp.args.clone()));
        }
    }
    let mcp = || vec!["mcp".to_owned()];
    assert_eq!(
        by_adapter,
        [
            ("claude", mcp()),
            ("codex", vec!["mcp".to_owned(), "member".to_owned()]),
            ("pi", mcp()),
            ("devin", mcp()),
            ("muse", mcp()),
            ("agy", mcp())
        ]
    );
    // Twelve adapter launches and four mock launches recorded the server.
    assert_eq!(seen.lock().unwrap().len(), 16);

    // The fixture panes have no link.
    let pane = dummy_live_pane("p-1", "rg-1", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    assert_eq!((pane.link, pane.first), (None, FirstAttempt::Unused));
}

/// A pane whose program is over, held with its last screen: a terminal is shown only with one
/// that is held. It is `was` again, where that one still is.
fn ended_pane(rt: &BoardRuntime, was: Option<String>) -> String {
    let pane_id = was.filter(|id| rt.panes.get(id).is_some()).unwrap_or_else(|| {
        let mut cfg = PaneConfig::new(noop_program(), env!("CARGO_MANIFEST_DIR")).with_env(rt.env());
        cfg.args = noop_args();
        rt.panes.spawn(cfg).unwrap()
    });
    let pane = rt.panes.get(&pane_id).unwrap();
    // Its end is listened for before it is looked at, once. A pane is over before it says so: one
    // that was over already is seen to be, and any other has yet to say it.
    let mut ends = pane.subscribe_lifecycle();
    if pane.snapshot().alive {
        let (over, told) = std::sync::mpsc::channel();
        // On a thread of its own: the test's runs its runtime, where the channel cannot be waited on.
        std::thread::spawn(move || {
            while !matches!(ends.blocking_recv().unwrap(), PaneLifecycleEvent::Exited { .. }) {}
            let _ = over.send(());
        });
        told.recv_timeout(Duration::from_secs(90)).expect("its program is over at once");
    }
    assert!(!pane.snapshot().alive);
    pane_id
}

/// A run of `key`'s in its slot, opted in, with its link and first attempt as given. Its pane is
/// held, its program over.
fn linked_terminal(rt: &BoardRuntime, key: PaneKey, state: member_link::LinkState, first: FirstAttempt, since: u64) {
    let was = rt.slots().get(&key).and_then(|slot| slot.live.as_ref().map(|live| live.pane_id.clone()));
    let pane_id = ended_pane(rt, was);
    let mut live = dummy_live_pane(&pane_id, "rg-SECRET", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    let mut link = MemberLink::pending(4_242, MemberRole::Worker, EpochMs::from_raw(since));
    link.state = state;
    live.link = Some(link);
    live.first = first;
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
}

/// BC-12 (`.specs/board-connection`): what the board says of a terminal's link, for every link
/// state with every first attempt, read through the member's view: the typed entry, since when
/// by the board's clock, and the same reason first in `held` with the terminal's own after it.
/// A loss is said before anything of a first message: no restart is promised for one, and the
/// person is sent to that terminal, never told first to stop the member with all its others.
#[tokio::test]
async fn board_links_say_each_link_and_first_attempt() {
    use cf_proto::{BoardLinkAction as Action, BoardLinkState as Shown};
    use member_link::{LinkLoss, LinkState};
    let tmp = project_scratch();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    let task = cf_proto::board::task_label(key.task.unwrap());

    let line = FirstAttempt::LineAwaitingEnter { line: 1 };
    let submitted = FirstAttempt::Submitted { at: UptimeMs::from_raw(7) };
    let (unused, cancelled, not_needed, done) =
        (FirstAttempt::Unused, FirstAttempt::Cancelled, FirstAttempt::NotNeeded, FirstAttempt::Done);
    let every = [unused, line, cancelled, submitted, not_needed, done];
    let lost = "board link lost";
    let see = format!("see: cf4 screen w1 {task}");
    let expected = |state: LinkState, first: FirstAttempt| -> Option<(Shown, Action, String)> {
        let outstanding = [line, cancelled, submitted].contains(&first);
        match state {
            LinkState::Lost(_) => Some((Shown::Lost, Action::PersonInspect, format!("{lost}; {see}"))),
            _ if first == cancelled => {
                let why = "the board typed its first message but did not enter it";
                let check = format!("check its prompt: cf4 screen w1 {task}");
                Some((Shown::PromptHeld, Action::PersonInspect, format!("{why}; {check}")))
            }
            LinkState::Unverified => {
                let why = "its board tools have not connected since its first message (not proof of failure)";
                Some((Shown::Unverified, Action::PersonInspect, format!("{why}; {see}")))
            }
            // Connected with no first read to wait for, or nothing told yet: nothing to say.
            _ if !outstanding => None,
            LinkState::Pending => Some((Shown::Connecting, Action::None, "board link connecting".to_owned())),
            LinkState::Ready => {
                let why = "board link connected; its first message is not read yet";
                Some((Shown::AwaitingReceipt, Action::None, why.to_owned()))
            }
        }
    };

    let losses =
        [LinkLoss::ConnectionClosed, LinkLoss::MemberContextMissing, LinkLoss::GrantInvalid, LinkLoss::ScopeMismatch];
    let states =
        [LinkState::Pending, LinkState::Ready, LinkState::Unverified].into_iter().chain(losses.map(LinkState::Lost));
    let mut seen = Vec::new();
    for unread in [false, true] {
        if unread {
            rt.board.say(&Caller::Person, &p, "w1", "Read me.").unwrap();
        }
        // What the same terminal's `held` says with no link: its own reason, whatever it is.
        linked_terminal(&rt, key, LinkState::Pending, unused, NOW);
        rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap().link = None;
        let own = rt.member_view(&w1, Viewer::Person).unwrap().held.expect("a reason of its own");
        for (n, (state, first)) in states.clone().flat_map(|state| every.map(|first| (state, first))).enumerate() {
            let case = format!("{state:?} {first:?} unread: {unread}");
            let since = NOW + 1 + n as u64;
            linked_terminal(&rt, key, state, first, since);
            let view = rt.member_view(&w1, Viewer::Person).unwrap();
            assert_eq!(view.unread, u32::from(unread), "{case}");
            let (links, reason) = match expected(state, first) {
                Some((shown, action, reason)) => {
                    seen.push(shown);
                    let link =
                        cf_proto::BoardLinkView { task: Some(task.clone()), state: shown, since_ms: since, action };
                    (Some(vec![link]), Some(reason))
                }
                None => (None, None),
            };
            assert_eq!(view.board_links, links, "{case}");
            let held: Vec<&str> = reason.as_deref().into_iter().chain([own.as_str()]).collect();
            let held = Some(held.join("; "));
            assert_eq!(view.held, held, "{case}");
            assert_eq!(view.terminals.len(), 1, "{case}");
            assert_eq!(view.terminals[0].held, held, "{case}");

            // An agent is told the same state and action, and no command only the person has.
            let agent = rt.member_view(&w1, Viewer::Member).unwrap();
            assert_eq!(agent.board_links, view.board_links, "{case}");
            let said = agent.held.unwrap_or_default();
            assert!(!said.contains("cf4 "), "{case}: {said}");
            let needs_the_person =
                !matches!(links.as_deref(), None | Some([cf_proto::BoardLinkView { action: Action::None, .. }]));
            assert_eq!(said.contains("only the user can"), needs_the_person, "{case}: {said}");

            // Nothing of what confirmed a loss, of the run's pass, or of its generation. With
            // nothing to say, the field is left off.
            let wire = serde_json::to_value(&view).unwrap();
            assert_eq!(wire.get("boardLinks").is_some(), links.is_some(), "{case}");
            // The pane's own ID is random, and may hold any of these digits.
            let wire = wire.to_string().replace(&view.terminals[0].pane_id, "its pane");
            for secret in ["SECRET", "grant", "4242", "ScopeMismatch", "boardRestartsWhenSafe"] {
                assert!(!wire.contains(secret), "{case}: {secret} in {wire}");
            }
        }
    }
    for shown in [Shown::Connecting, Shown::AwaitingReceipt, Shown::PromptHeld, Shown::Unverified, Shown::Lost] {
        assert!(seen.contains(&shown), "{shown:?}");
    }
}

/// BC-12 (`.specs/board-connection`): a first line that was given up stays said as held once its
/// message was read, until the person enters or clears the prompt; what else they type there
/// changes nothing. A loss is said before it, and it is back when the link is. Until that read
/// it is said whatever the person did to the prompt, and a line they entered never is.
#[tokio::test]
async fn a_given_up_first_line_stays_held_until_the_person_clears_it() {
    use cf_proto::BoardLinkState as Shown;
    use member_link::{LinkLoss, LinkState};
    let tmp = project_scratch();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    // Beside it, and before it, a terminal of the same member that is well.
    let sibling = routed_task_on(&rt, &p, &w1);
    let key = routed_task_on(&rt, &p, &w1);
    linked_terminal(&rt, sibling, LinkState::Ready, FirstAttempt::Done, NOW);
    let well = rt.member_view(&w1, Viewer::Person).unwrap().terminals;
    assert_eq!(well.len(), 1);
    let with = |act: &dyn Fn(&mut LivePane)| act(rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap());
    let said = || {
        let view = rt.member_view(&w1, Viewer::Person).unwrap();
        assert_eq!((view.terminals.len(), &view.terminals[0]), (2, &well[0]), "its sibling is as it was");
        assert!(!view.held.unwrap_or_default().contains("first message"));
        let links = view.board_links.unwrap_or_default();
        assert!(links.len() < 2 && links.iter().all(|link| link.task == view.terminals[1].task), "{links:?}");
        let held = view.terminals[1].held.as_deref().unwrap_or_default();
        let state = links.first().map(|link| link.state);
        assert_eq!(held.contains("typed its first message but did not enter it"), state == Some(Shown::PromptHeld));
        state
    };
    for clears in [b"\r".as_slice(), b"\x03"] {
        for given_up_before in [false, true] {
            // The board's line is in the prompt, not entered, as its message is read.
            linked_terminal(&rt, key, LinkState::Ready, FirstAttempt::Unused, NOW);
            with(&|live| {
                live.link.as_mut().unwrap().conn = Some(member_link::LinkConn::new());
                live.telling.line_typed(1, 7);
                live.first = FirstAttempt::LineAwaitingEnter { line: live.telling.prompt_revision() };
            });
            assert_eq!(said(), Some(Shown::AwaitingReceipt));
            if given_up_before {
                with(&|live| assert!(live.cancel_first_line()));
                assert_eq!(said(), Some(Shown::PromptHeld));
            }
            with(&|live| {
                live.verified_read();
                assert_eq!((live.first, live.telling.prompt_held()), (FirstAttempt::Done, true));
            });
            assert_eq!(said(), Some(Shown::PromptHeld), "read, and still in the prompt");
            with(&|live| live.telling.keys(2, b"\x1b[D"));
            assert_eq!(said(), Some(Shown::PromptHeld), "a cursor key clears nothing");
            with(&|live| live.link.as_mut().unwrap().state = LinkState::Lost(LinkLoss::ConnectionClosed));
            assert_eq!(said(), Some(Shown::Lost));
            with(&|live| live.link.as_mut().unwrap().state = LinkState::Ready);
            assert_eq!(said(), Some(Shown::PromptHeld));
            with(&|live| live.telling.keys(3, clears));
            assert_eq!(said(), None, "{clears:?}");
        }
    }
    linked_terminal(&rt, key, LinkState::Ready, FirstAttempt::Cancelled, NOW);
    with(&|live| {
        live.telling.hold_prompt();
        live.telling.keys(1, b"\r");
        assert!(!live.telling.prompt_held());
    });
    assert_eq!(said(), Some(Shown::PromptHeld), "its message is still to be read");
    linked_terminal(&rt, key, LinkState::Ready, FirstAttempt::Submitted { at: UptimeMs::from_raw(7) }, NOW);
    assert_eq!(said(), Some(Shown::AwaitingReceipt));
}

/// BC-12, part of BC-A25 (`.specs/board-connection`): each terminal's link is its own. A
/// sibling that is not the first, one with nothing unread and a standing seat are each said, in
/// the order of their tasks; a healthy sibling, one that does not opt in and another member are
/// untouched by them. A link that is ready again, or whose run is gone, is said no more.
#[tokio::test]
async fn board_links_cover_siblings_and_standing_seats() {
    use cf_proto::{BoardLinkAction as Action, BoardLinkState as Shown};
    use member_link::{LinkLoss, LinkState};
    let tmp = project_scratch();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None, None);
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let keys: Vec<PaneKey> = (0..5).map(|_| routed_task_on(&rt, &p, &w1)).collect();
    let other = routed_task_on(&rt, &p, &w2);
    let plain = |key: PaneKey| {
        let pane_id = ended_pane(&rt, None);
        let live = dummy_live_pane(&pane_id, "rg-plain", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
    };
    plain(other);
    for key in &keys {
        plain(*key);
    }
    let view_of = |member: &cf_ledger::Member| rt.member_view(member, Viewer::Person).unwrap();
    let before = (view_of(&w1), view_of(&w2));
    assert_eq!((&before.0.board_links, &before.1.board_links), (&None, &None));

    // The first is ready, the second does not opt in, the rest have something to say: put in
    // their slots last task first, and none with anything unread.
    let submitted = FirstAttempt::Submitted { at: UptimeMs::from_raw(7) };
    let lost = LinkState::Lost(LinkLoss::ConnectionClosed);
    linked_terminal(&rt, keys[4], lost, FirstAttempt::Done, NOW + 4);
    linked_terminal(&rt, keys[3], LinkState::Pending, FirstAttempt::Cancelled, NOW + 3);
    linked_terminal(&rt, keys[2], LinkState::Ready, submitted, NOW + 2);
    linked_terminal(&rt, keys[0], LinkState::Ready, FirstAttempt::NotNeeded, NOW);
    linked_terminal(&rt, PaneKey::own(chief.id), lost, FirstAttempt::NotNeeded, NOW + 9);

    let label = |key: PaneKey| key.task.map(cf_proto::board::task_label);
    let entry =
        |key: PaneKey, state, since_ms, action| cf_proto::BoardLinkView { task: label(key), state, since_ms, action };
    let w1_links = vec![
        entry(keys[2], Shown::AwaitingReceipt, NOW + 2, Action::None),
        entry(keys[3], Shown::PromptHeld, NOW + 3, Action::PersonInspect),
        entry(keys[4], Shown::Lost, NOW + 4, Action::PersonInspect),
    ];
    let shown = view_of(&w1);
    assert_eq!((shown.unread, shown.board_links.as_ref()), (0, Some(&w1_links)));
    // The member's own `held` is its first terminal's, whose link has nothing to say. Each
    // other terminal leads with its own link's reason, and keeps what it said before.
    assert_eq!(shown.held, before.0.held);
    assert_eq!(
        shown.terminals.iter().map(|t| t.task.clone()).collect::<Vec<_>>(),
        keys.iter().map(|k| label(*k)).collect::<Vec<_>>()
    );
    let leads = ["", "", "board link connected; ", "the board typed its first message ", "board link lost; "];
    for ((now, was), leads) in shown.terminals.iter().zip(&before.0.terminals).zip(leads) {
        let (now, was) = (now.held.as_deref().unwrap(), was.held.as_deref().unwrap());
        assert!(now.starts_with(leads) && now.ends_with(was), "{now}");
        assert_eq!(now == was, leads.is_empty(), "{now}");
    }
    assert_eq!(serde_json::to_value(view_of(&w2)).unwrap(), serde_json::to_value(&before.1).unwrap());

    // A standing seat's has no task, and its reason is the member's own.
    let seat = view_of(&chief);
    assert_eq!(
        seat.board_links,
        Some(vec![entry(PaneKey::own(chief.id), Shown::Lost, NOW + 9, Action::PersonInspect)])
    );
    assert!(seat.held.is_some_and(|held| held.starts_with("board link lost; ")));

    // The whole board says the same to the person and to an agent.
    for caller in [Caller::Person, Caller::Member(w2.clone())] {
        let board = rt.view(&p, &caller).unwrap();
        let links: Vec<_> =
            board.members.iter().map(|member| (member.name.as_str(), member.board_links.clone())).collect();
        assert!(links.contains(&("w1", Some(w1_links.clone()))) && links.contains(&("w2", None)), "{links:?}");
        assert!(links.contains(&("chief", seat.board_links.clone())), "{links:?}");
    }

    // Ready again with nothing outstanding, and a run that is gone: neither is said any more,
    // and the terminal between them keeps its own.
    let set = |key: PaneKey, state, since| {
        let mut slots = rt.slots();
        let link = slots.get_mut(&key).unwrap().live.as_mut().unwrap().link.as_mut().unwrap();
        (link.state, link.since_ms) = (state, EpochMs::from_raw(since));
    };
    set(keys[4], LinkState::Ready, NOW + 20);
    rt.slots().get_mut(&keys[2]).unwrap().live = None;
    assert_eq!(view_of(&w1).board_links, Some(w1_links[1..2].to_vec()));
    // Lost once more, it is said from then; and the first terminal's reason is the member's too.
    set(keys[4], lost, NOW + 30);
    set(keys[0], lost, NOW + 31);
    let again = view_of(&w1);
    assert_eq!(
        again.board_links,
        Some(vec![
            entry(keys[0], Shown::Lost, NOW + 31, Action::PersonInspect),
            w1_links[1].clone(),
            entry(keys[4], Shown::Lost, NOW + 30, Action::PersonInspect),
        ])
    );
    assert_eq!(again.held, again.terminals[0].held);
    assert!(again.held.is_some_and(|held| held.starts_with("board link lost; ")));
}

/// BC-12 (`.specs/board-connection`): a terminal that runs with nothing unread has no reason of
/// its own, and its link's is said all the same, in the entry and alone in `held`. It stays a
/// running terminal, and one that does not opt in says nothing.
#[cfg(unix)]
#[tokio::test]
async fn a_running_terminal_with_nothing_unread_says_its_board_link() {
    use member_link::{LinkLoss, LinkState};
    let tmp = project_scratch();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    // Runs until it is killed: it waits for a line nobody types.
    let mut cfg = PaneConfig::new("/bin/sh", p.dir.clone()).with_env(rt.env());
    cfg.args = vec!["-c".to_owned(), "read -r line".to_owned()];
    let pane_id = rt.panes.spawn(cfg).unwrap();
    linked_terminal(&rt, key, LinkState::Ready, FirstAttempt::Done, NOW);
    let set = |link: Option<LinkState>| {
        let mut slots = rt.slots();
        let live = slots.get_mut(&key).unwrap().live.as_mut().unwrap();
        live.pane_id.clone_from(&pane_id);
        match link {
            Some(state) => live.link.as_mut().unwrap().state = state,
            None => live.link = None,
        }
    };
    let said = || {
        let view = rt.member_view(&w1, Viewer::Person).unwrap();
        assert_eq!((view.running, view.unread, view.off), (true, 0, None));
        assert_eq!((view.terminals.len(), &view.terminals[0].held), (1, &view.held));
        (view.board_links.map(|links| links.iter().map(|link| link.state).collect::<Vec<_>>()), view.held)
    };
    set(Some(LinkState::Ready));
    let ready = said();
    set(Some(LinkState::Lost(LinkLoss::ConnectionClosed)));
    let lost = said();
    set(Some(LinkState::Ready));
    let recovered = said();
    set(None);
    let plain = said();
    rt.panes.kill(&pane_id);

    assert_eq!(ready, (None, None));
    let reason = format!("board link lost; see: cf4 screen w1 {}", cf_proto::board::task_label(key.task.unwrap()));
    assert_eq!(lost, (Some(vec![cf_proto::BoardLinkState::Lost]), Some(reason)));
    assert_eq!((recovered, plain), ((None, None), (None, None)));
}

/// BC-12, BC-A25 (`.specs/board-connection`): every terminal of a member with something to say of
/// its board link is said, in all eight states: whether or not it has anything unread, a pane, a
/// run, or is the first, a terminal whose task it holds no more but whose end is not confirmed
/// included. One that is healthy now is not, whatever went wrong before it; nor is one that just
/// ended, or never ran. No restart is promised. Only the board's own entry goes out, and looking
/// changes nothing.
#[tokio::test]
async fn board_links_cover_every_key() {
    use cf_proto::{BoardLinkAction as Action, BoardLinkState as Shown};
    use member_link::{LinkLoss, LinkState};
    let tmp = project_scratch();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None, None);
    let retired = routed_task_on(&rt, &p, &w1);
    let keys: Vec<PaneKey> = (0..13).map(|_| routed_task_on(&rt, &p, &w1)).collect();
    rt.board.ledger().task_set_state(retired.task.unwrap(), cf_proto::TaskState::Finished, 4).unwrap();
    let healthy = routed_task_on(&rt, &p, &w2);
    linked_terminal(&rt, healthy, LinkState::Ready, FirstAttempt::Done, NOW);
    let sibling = serde_json::to_value(rt.member_view(&w2, Viewer::Person).unwrap()).unwrap();

    let lost = LinkState::Lost(LinkLoss::GrantInvalid);
    let submitted = FirstAttempt::Submitted { at: UptimeMs::from_raw(7) };
    let incident = |since, relaunched, restart_failed| {
        Some(LinkIncident {
            noticed: true,
            relaunched,
            restart_failed,
            ..LinkIncident::new(text::BoardLinkNotice::Lost, EpochMs::from_raw(since))
        })
    };
    let guard = |state| Some(StopGuard { pane_id: "p-SECRET".to_owned(), run_gen: 4_242, state });
    // With no run in it: what is kept of an incident, and whose end is awaited, since a second
    // after it.
    let empty = |key, link_incident: Option<LinkIncident>, stop_guard: Option<StopGuard>| {
        let link_stop_since =
            stop_guard.as_ref().map(|_| EpochMs::from_raw(link_incident.unwrap().since_ms.as_u64() + 1_000));
        rt.slots().insert(key, TerminalSlot { link_incident, stop_guard, link_stop_since, ..Default::default() });
    };
    // Runs, the first of them healthy again after a restart of an incident that is still open.
    linked_terminal(&rt, keys[0], LinkState::Ready, FirstAttempt::NotNeeded, NOW + 100);
    rt.slots().get_mut(&keys[0]).unwrap().link_incident = incident(NOW + 1, true, Some("SECRET"));
    linked_terminal(&rt, keys[1], lost, FirstAttempt::Done, NOW + 101);
    rt.slots().get_mut(&keys[1]).unwrap().link_incident = incident(NOW + 1, false, None);
    linked_terminal(&rt, keys[2], LinkState::Pending, FirstAttempt::Cancelled, NOW + 102);
    linked_terminal(&rt, keys[3], LinkState::Pending, submitted, NOW + 103);
    linked_terminal(&rt, keys[4], LinkState::Ready, submitted, NOW + 104);
    linked_terminal(&rt, keys[5], LinkState::Unverified, submitted, NOW + 105);
    // No run and no pane: being started again, its end not confirmed, its start failed, and
    // ended by the board with nothing started after.
    empty(keys[6], incident(NOW + 106, true, None), guard(StopState::Ending));
    empty(keys[7], incident(NOW + 107, true, None), guard(StopState::EndUnconfirmed));
    empty(keys[8], incident(NOW + 108, true, Some("SECRET")), None);
    empty(keys[9], incident(NOW + 109, true, None), None);
    // Nothing to say: its run ended by itself, its run has yet to be told anything, and the last
    // has no slot at all.
    empty(keys[10], incident(NOW + 110, false, None), None);
    linked_terminal(&rt, keys[11], LinkState::Pending, FirstAttempt::Unused, NOW + 111);
    empty(retired, incident(NOW + 99, true, None), guard(StopState::EndUnconfirmed));

    let entry = |key: PaneKey, state, since_ms, action| {
        let task = key.task.map(cf_proto::board::task_label);
        cf_proto::BoardLinkView { task, state, since_ms, action }
    };
    let expected = vec![
        entry(retired, Shown::EndUnconfirmed, NOW + 1_099, Action::PersonStopThenStart),
        entry(keys[1], Shown::Lost, NOW + 101, Action::PersonInspect),
        entry(keys[2], Shown::PromptHeld, NOW + 102, Action::PersonInspect),
        entry(keys[3], Shown::Connecting, NOW + 103, Action::None),
        entry(keys[4], Shown::AwaitingReceipt, NOW + 104, Action::None),
        entry(keys[5], Shown::Unverified, NOW + 105, Action::PersonInspect),
        entry(keys[6], Shown::Restarting, NOW + 1_106, Action::None),
        entry(keys[7], Shown::EndUnconfirmed, NOW + 1_107, Action::PersonStopThenStart),
        entry(keys[8], Shown::RestartFailed, NOW + 108, Action::PersonInspect),
        entry(keys[9], Shown::Lost, NOW + 109, Action::PersonInspect),
    ];
    assert!(!rt.keys_of(&w1).contains(&retired) && keys.iter().all(|key| rt.keys_of(&w1).contains(key)));
    let mut changes = rt.subscribe();
    for caller in [Caller::Person, Caller::Member(w2.clone())] {
        let board = rt.view(&p, &caller).unwrap();
        let of = |name: &str| board.members.iter().find(|member| member.name == name).unwrap();
        let shown = of("w1");
        assert_eq!((shown.unread, shown.board_links.as_ref()), (0, Some(&expected)), "{caller:?}");
        // A terminal with no pane has no line of its own, and is in the entries all the same.
        let panes: Vec<_> = shown.terminals.iter().map(|terminal| terminal.task.clone()).collect();
        let label = |key: &PaneKey| key.task.map(cf_proto::board::task_label);
        assert_eq!(panes, keys[..6].iter().chain([&keys[11]]).map(label).collect::<Vec<_>>());
        // Its own healthy terminals say nothing of their siblings' links in `held`.
        for terminal in [&shown.terminals[0], &shown.terminals[6]] {
            let held = terminal.held.as_deref().unwrap_or_default();
            assert!(!held.contains("board link") && !held.contains("first message"), "{held}");
        }
        let wire = serde_json::to_value(shown).unwrap();
        assert_eq!(serde_json::from_value::<MemberView>(wire.clone()).unwrap().board_links, shown.board_links);
        let links = wire["boardLinks"].to_string();
        for never in ["SECRET", "4242", "rantInvalid", "pane", "boardRestartsWhenSafe"] {
            assert!(!links.contains(never), "{never} in {links}");
        }
        assert!(!wire.to_string().contains("SECRET"), "{wire}");
    }
    assert_eq!(serde_json::to_value(rt.member_view(&w2, Viewer::Person).unwrap()).unwrap(), sibling);
    assert!(changes.try_recv().is_err(), "a look announces nothing");
    let slots = rt.slots();
    assert_eq!(slots[&keys[7]].stop_guard, guard(StopState::EndUnconfirmed));
    assert_eq!(slots[&keys[8]].link_incident, incident(NOW + 108, true, Some("SECRET")));
    assert!(!slots.contains_key(&keys[12]));
}

/// BC-12 (`.specs/board-connection`): a terminal with no run in it, whose end the board waits to
/// have confirmed: what its `held` says then, for clients that read no entry. The link's reason
/// is first, with no other "start it" beside it, and what is the member's own (stopped by the
/// person) or the project's (paused) is kept as a fact. A stopped member's terminal is not
/// said to be starting again. The same of a standing seat, and once the person closed the
/// incident; but nothing is said of an end awaited for anything but a lost board link.
#[tokio::test]
async fn a_terminal_awaiting_its_end_says_so_in_held() {
    use cf_proto::{BoardLinkAction as Action, BoardLinkState as Shown};
    let tmp = project_scratch();
    let seen: McpSeen = Arc::default();
    let kept = |id, opts_in| McpKept { id, opts_in, supports_mcp: true, seen: Arc::clone(&seen) };
    let rt = make_runtime_with(
        tmp.path(),
        Arc::new(ManualClock::at(NOW)),
        vec![Arc::new(kept("linked", true)), Arc::new(kept("plain", false))],
    );
    let p = project_of(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "linked", None, None);
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "linked", None, None);
    let plain = member_on(&rt, &p, "w2", MemberRole::Worker, "plain", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    let other = routed_task_on(&rt, &p, &plain);
    let incident = Some(LinkIncident {
        noticed: true,
        relaunched: true,
        ..LinkIncident::new(text::BoardLinkNotice::Lost, NOW_EPOCH)
    });
    let put = |key, link_incident, state: Option<StopState>| {
        // The last is stopped for something else than its board link.
        let link_stop_since = (state.is_some() && key != other).then_some(NOW_EPOCH);
        let stop_guard = state.map(|state| StopGuard { pane_id: "p-1".to_owned(), run_gen: 1, state });
        rt.slots().insert(key, TerminalSlot { link_incident, stop_guard, link_stop_since, ..Default::default() });
    };
    let restarting = "board link restarting; its terminal is being started again";
    let unconfirmed = "board link restart held; its previous terminal could not be confirmed stopped";
    let stop_start = |name: &str| {
        format!(
            "run cf4 team stop {name} to stop all its terminals. Run cf4 team start {name} only after the board \
             confirms all have stopped"
        )
    };
    let only_the_user = "only the user can stop all its terminals and start it again after the board confirms all \
                         have stopped";
    let said = |member: &cf_ledger::Member, viewer| {
        let view = rt.member_view(member, viewer).unwrap();
        assert_eq!((view.running, &view.pane_id, view.terminals.len()), (false, &None, 0));
        // It ran and is over, with or without something to read: not one never started yet.
        let off = if member.stopped { cf_proto::Off::Stopped } else { cf_proto::Off::Ended };
        if view.board_links.is_some() && !rt.is_paused(p.id) {
            assert_eq!(view.off, Some(off), "{}", member.name);
        }
        let links = view.board_links.unwrap_or_default();
        (links.into_iter().map(|link| (link.state, link.action, link.since_ms)).collect::<Vec<_>>(), view.held)
    };

    for unread in [false, true] {
        if unread {
            rt.board.say(&Caller::Person, &p, "w1", "Read me.").unwrap();
            rt.board.say(&Caller::Person, &p, "chief", "Read me.").unwrap();
        }
        for (member, key) in [(&w1, key), (&chief, PaneKey::own(chief.id))] {
            put(key, incident, Some(StopState::Ending));
            let want = (vec![(Shown::Restarting, Action::None, NOW)], Some(restarting.to_owned()));
            assert_eq!(said(member, Viewer::Person), want, "{} {unread}", member.name);
            assert_eq!(said(member, Viewer::Member), want, "{} {unread}", member.name);
            put(key, incident, Some(StopState::EndUnconfirmed));
            let links = vec![(Shown::EndUnconfirmed, Action::PersonStopThenStart, NOW)];
            let person = format!("{unconfirmed}; {}", stop_start(&member.name));
            assert_eq!(said(member, Viewer::Person), (links.clone(), Some(person)), "{} {unread}", member.name);
            let agent = format!("{unconfirmed}; {only_the_user}");
            assert_eq!(said(member, Viewer::Member), (links, Some(agent)), "{} {unread}", member.name);
        }
    }

    // Paused: the project's own reason stays, after the link's.
    rt.set_paused(p.id, true);
    put(key, incident, Some(StopState::EndUnconfirmed));
    let held = said(&w1, Viewer::Person).1.unwrap();
    assert!(
        held.starts_with(unconfirmed) && held.ends_with("; project is paused; resume with: cf4 project resume"),
        "{held}"
    );
    rt.set_paused(p.id, false);

    // Stopped by the person, which closed the incident: not starting again, and still held by
    // the end that is not confirmed, since the board began it.
    rt.board.ledger().member_set_stopped(w1.id, true).unwrap();
    let w1 = rt.board.ledger().member(w1.id).unwrap().unwrap();
    for state in [StopState::Ending, StopState::EndUnconfirmed] {
        put(key, None, Some(state));
        let (links, held) = said(&w1, Viewer::Person);
        assert_eq!(links, [(Shown::EndUnconfirmed, Action::PersonStopThenStart, NOW)]);
        assert_eq!(held, Some(format!("{unconfirmed}; {}; stopped by you", stop_start("w1"))));
        let (_, held) = said(&w1, Viewer::Member);
        let agent = format!("{unconfirmed}; {only_the_user}; stopped by the user");
        assert_eq!(held, Some(agent));
    }
    // Its end confirmed, nothing is left to say of the link.
    put(key, None, None);
    let (links, held) = said(&w1, Viewer::Person);
    assert_eq!((links, held.as_deref()), (vec![], Some("stopped by you; start again with: cf4 team start w1")));

    // The same wait of a terminal stopped for anything else is not its link's: nothing of its
    // member's view changes except `atRest` (which reflects `start_blocked`), its own `held`
    // reason least of all.
    let shown = || {
        let view = rt.member_view(&plain, Viewer::Person).unwrap();
        assert!(view.held.is_some() && view.board_links.is_none(), "{view:?}");
        let mut json = serde_json::to_value(&view).unwrap();
        json.as_object_mut().unwrap().remove("atRest");
        (view.at_rest, json)
    };
    for unread in [false, true] {
        if unread {
            rt.board.say(&Caller::Person, &p, "w2", "Read me.").unwrap();
        }
        put(other, None, None);
        let (rest_before, before) = shown();
        assert!(rest_before, "unread: {unread}");
        for state in [StopState::Ending, StopState::EndUnconfirmed] {
            put(other, None, Some(state));
            let (rest_after, after) = shown();
            assert!(!rest_after, "stop guard blocks rest (unread: {unread})");
            assert_eq!(after, before, "unread: {unread}");
        }
    }
}

/// BC-12 (`.specs/board-connection`): a Start is of the whole member, so while the end of any of
/// its terminals is awaited none of them advises one by itself: not a sibling that ended, before
/// or after it, nor a stopped member's, and not for a task the member holds no more. Each still
/// says what is so of it, and what to do is said once, by the link it is to be done for. The
/// reply to a Stop shows the same. Once the end is confirmed, each advises as it always did.
#[tokio::test]
async fn no_bare_start_is_advised_while_an_end_is_awaited() {
    let tmp = project_scratch();
    let linked = McpKept { id: "linked", opts_in: true, supports_mcp: true, seen: Arc::default() };
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(linked)]);
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "linked", None, None);
    let keys = [routed_task_on(&rt, &p, &w1), routed_task_on(&rt, &p, &w1), routed_task_on(&rt, &p, &w1)];
    let [retired, first, second] = keys;
    rt.board.ledger().task_set_state(retired.task.unwrap(), cf_proto::TaskState::Finished, 4).unwrap();
    let label = |key: PaneKey| cf_proto::board::task_label(key.task.unwrap());

    // Each of its terminals ended with its last screen kept, but the one whose end is awaited,
    // which has no pane.
    let kept = std::cell::RefCell::new(HashMap::new());
    let awaited = |at: Option<(PaneKey, StopState)>| {
        for key in keys {
            let state = at.as_ref().filter(|(of, _)| *of == key).map(|(_, state)| match state {
                StopState::Ending => StopState::Ending,
                StopState::EndUnconfirmed => StopState::EndUnconfirmed,
            });
            let ended_pane = (state.is_none() && key != retired).then(|| {
                let mut kept = kept.borrow_mut();
                let pane_id = ended_pane(&rt, kept.remove(&key));
                kept.insert(key, pane_id.clone());
                pane_id
            });
            let link_stop_since = state.is_some().then_some(NOW_EPOCH);
            let stop_guard = state.map(|state| StopGuard { pane_id: "p-1".to_owned(), run_gen: 1, state });
            rt.slots().insert(key, TerminalSlot { ended_pane, stop_guard, link_stop_since, ..Default::default() });
        }
    };
    // What each terminal shown says in `held`, after the member's own.
    let said = |member: &cf_ledger::Member, viewer| {
        let view = rt.member_view(member, viewer).unwrap();
        let each = view.terminals.into_iter().map(|terminal| (terminal.task.unwrap(), terminal.held));
        (view.held, each.collect::<Vec<_>>())
    };
    let unconfirmed = "board link restart held; its previous terminal could not be confirmed stopped";
    let stop_start = "run cf4 team stop w1 to stop all its terminals. Run cf4 team start w1 only after the board \
                      confirms all have stopped";
    let only_the_user = "only the user can stop all its terminals and start it again after the board confirms all \
                         have stopped";
    let restarting = "board link restarting; its terminal is being started again";
    let exited = |key: PaneKey| format!("terminal exited while {} is in progress", label(key));
    let advised = |key: PaneKey, viewer| match viewer {
        Viewer::Person => format!("{}; restart with: cf4 team start w1", exited(key)),
        Viewer::Member => format!("{}; a message to @w1 about {} restarts it", exited(key), label(key)),
    };

    for viewer in [Viewer::Person, Viewer::Member] {
        let ordinary = || {
            awaited(None);
            let each = [first, second].map(|key| (label(key), Some(advised(key, viewer))));
            assert_eq!(said(&w1, viewer), (Some(advised(first, viewer)), each.to_vec()), "{viewer:?}");
        };
        ordinary();
        let action = if viewer == Viewer::Person { stop_start } else { only_the_user };
        let held_up = format!("{unconfirmed}; {action}");
        for (state, reason) in [(StopState::Ending, restarting), (StopState::EndUnconfirmed, held_up.as_str())] {
            let case = format!("{viewer:?} {state:?}");
            let again = || if state == StopState::Ending { StopState::Ending } else { StopState::EndUnconfirmed };
            // The first's: its sibling after it only says that it ended.
            awaited(Some((first, again())));
            let want = (Some(reason.to_owned()), vec![(label(second), Some(exited(second)))]);
            assert_eq!(said(&w1, viewer), want, "{case}");
            // The second's, which has no line of its own: the first is the member's.
            awaited(Some((second, again())));
            assert_eq!(said(&w1, viewer), (Some(exited(first)), vec![(label(first), Some(exited(first)))]), "{case}");
            // One of a task that is over: so are both of those it holds.
            awaited(Some((retired, again())));
            let each = [first, second].map(|key| (label(key), Some(exited(key))));
            assert_eq!(said(&w1, viewer), (Some(exited(first)), each.to_vec()), "{case}");
        }
        ordinary();
    }

    // Stopped by the person, with something to read: by the real Stop, whose reply shows it.
    rt.board.say_about(&Caller::Person, &p, "w1", "Read me.", first.task).unwrap();
    for key in [first, second, retired] {
        awaited(Some((key, StopState::EndUnconfirmed)));
        let reply = rt.handle(None, Some("p"), None, None, BoardCall::MemberStop { name: "w1".to_owned() }).unwrap();
        let cf_proto::BoardReply::MemberStopped { member: shown, all_ended } = reply else { panic!("{reply:?}") };
        let links = shown.board_links.unwrap_or_default();
        assert_eq!(links.len(), 1, "all ended: {all_ended}");
        assert_eq!(
            (links[0].task.clone(), links[0].state),
            (Some(label(key)), cf_proto::BoardLinkState::EndUnconfirmed)
        );
        let stopped = rt.board.ledger().member(w1.id).unwrap().unwrap();
        let before = |viewer, own: &str| match (key == first, viewer) {
            (true, Viewer::Person) => Some(format!("{unconfirmed}; {stop_start}; {own}")),
            (true, Viewer::Member) => Some(format!("{unconfirmed}; {only_the_user}; {own}")),
            (false, _) => Some(own.to_owned()),
        };
        assert_eq!(shown.held, before(Viewer::Person, "stopped by you"));
        assert_eq!(said(&stopped, Viewer::Person).0, before(Viewer::Person, "stopped by you"));
        assert_eq!(said(&stopped, Viewer::Member).0, before(Viewer::Member, "stopped by the user"));
        awaited(None);
        let advice = |viewer| said(&stopped, viewer).0;
        assert_eq!(advice(Viewer::Person).as_deref(), Some("stopped by you; start again with: cf4 team start w1"));
        assert_eq!(advice(Viewer::Member).as_deref(), Some("stopped by the user; only the user can start it"));
    }
}

#[cfg(unix)]
pub(super) fn switch_seat(now: bool, skip_history: bool) -> BoardCall {
    BoardCall::MemberSwitch {
        name: "seat".into(),
        harness: "stand".into(),
        model: Some("new-model".into()),
        effort: None,
        read: None,
        now,
        skip_history,
    }
}

#[cfg(unix)]
#[tokio::test]
async fn public_switch_waits_for_confirmed_end() {
    use teardown::{inject_unconfirmed, Ends, Snapshot};
    for unconfirmed in [false, true] {
        for fresh in [false, true] {
            let e = Ends::new(MemberRole::Lead);
            let (rt, key) = (&e.rt, e.key);
            let ledger = rt.board.ledger();
            let id = e.queue(key, "Pending.");
            let (pane, at) = e.lost(key);
            let taken = rt.take_lost_link(key, &pane.id, pane.run_gen, at).unwrap();
            if unconfirmed {
                inject_unconfirmed(rt, &pane.id, pane.run_gen);
                rt.end_lost_link(&taken);
                pane.assert_ended();
            }
            let before = Snapshot::of(rt, key);
            let BoardReply::MemberSwitched { member, moves, start } = e.call(switch_seat(false, fresh)).unwrap() else {
                panic!("expected Switch");
            };
            assert_eq!(start, Some(cf_proto::SwitchStart::Deferred));
            assert!(member.switching_to.is_some());
            // A switch of what it runs on moves no task (`QM-07`).
            assert!(moves.is_empty());
            assert_eq!(member.model, None);
            assert!(matches!(e.call(switch_seat(true, !fresh)), Err(BoardError::Refused(_))));
            e.passes();
            assert_eq!(ledger.switch_of(e.seat).unwrap().unwrap().skip_history, fresh);
            assert_eq!(e.member().model, None);
            assert!(ledger.earlier_conversations(e.seat).unwrap().is_empty());
            assert_eq!(Snapshot::of(rt, key), before);
            assert!(e.launches().is_empty());
            if !unconfirmed {
                pane.assert_runs();
            }
            rt.end_lost_link(&taken);
            pane.assert_ended();
            e.passes();
            assert!(ledger.switch_of(e.seat).unwrap().is_none());
            assert_eq!(e.member().model.as_deref(), Some("new-model"));
            let earlier = ledger.earlier_conversations(e.seat).unwrap();
            assert_eq!(earlier.len(), 1);
            assert_eq!(earlier[0].name, Some(e.conversation(key)));
            let unread = ledger.unread_for_member(e.seat).unwrap();
            assert_eq!(
                unread.iter().filter(|m| m.kind == cf_proto::MessageKind::Handover).count(),
                usize::from(!fresh)
            );
            assert!(unread.iter().any(|m| m.id == id));
            assert_eq!(e.launches(), [teardown::Launched { task: None, takes_up: None }]);
            assert!(!e.slot(key, |slot| slot.link_start_owed));
            e.started(key).assert_runs();
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn public_switch_now_refused_before_any_change() {
    use teardown::{inject_unconfirmed, Ends, Snapshot};
    for unconfirmed in [false, true] {
        let e = Ends::new(MemberRole::Lead);
        let (rt, key) = (&e.rt, e.key);
        let ledger = rt.board.ledger();
        e.queue(key, "Pending.");
        let (pane, at) = e.lost(key);
        let taken = rt.take_lost_link(key, &pane.id, pane.run_gen, at).unwrap();
        if unconfirmed {
            inject_unconfirmed(rt, &pane.id, pane.run_gen);
            rt.end_lost_link(&taken);
            pane.assert_ended();
        }
        e.slot(key, |slot| slot.failed_starts = 1);
        let before = Snapshot::of(rt, key);
        let reason = rt.start_blocked(key).unwrap();
        assert!(matches!(e.call(switch_seat(true, true)), Err(BoardError::Refused(why)) if why.contains(reason)));
        assert_eq!(Snapshot::of(rt, key), before);
        assert!(ledger.switch_of(e.seat).unwrap().is_none());
        assert!(ledger.earlier_conversations(e.seat).unwrap().is_empty());
        assert!(e.launches().is_empty());
        rt.end_lost_link(&taken);
        pane.assert_ended();
        e.passes();
        assert_eq!(e.launches(), [teardown::Launched { task: None, takes_up: Some(e.conversation(key)) }]);
        let again = e.started(key);
        assert!(
            matches!(e.call(switch_seat(true, true)), Ok(BoardReply::MemberSwitched { member, moves, .. }) if member.switching_to.is_none() && moves.is_empty())
        );
        again.assert_ended();
        e.passes();
        assert_eq!(e.launches().len(), 2);
        assert_eq!(e.launches()[1].takes_up, None);
        e.started(key).assert_runs();
    }
}

/// An upgraded board can still have multiple open tasks on one worker. Start is
/// member-wide even after a guarded task has left the set that would be started.
#[cfg(unix)]
#[tokio::test]
async fn member_guard_priority_on_public_start() {
    use teardown::{Ends, Snapshot};

    for (first_failed, second_failed, retired) in
        [(false, true, false), (true, false, false), (false, true, true), (true, true, false), (false, false, false)]
    {
        let e = Ends::new(MemberRole::Worker);
        let rt = &e.rt;
        let ledger = rt.board.ledger();
        let (first, second, healthy) = (e.key, e.task(), e.task());
        let pane = e.pane(healthy);
        let grant = ledger.run_grant_lookup(&pane.pass).unwrap().unwrap();
        e.queue(first, "Pending.");
        for (key, id, failed) in [(second, "second", second_failed), (first, "first", first_failed)] {
            e.slot(key, |slot| {
                BoardRuntime::stop_guard_begin(slot, id, 7);
                slot.link_incident = Some(LinkIncident {
                    noticed: true,
                    relaunched: true,
                    ..LinkIncident::new(text::BoardLinkNotice::Lost, NOW_EPOCH)
                });
                slot.link_stop_since = Some(NOW_EPOCH);
            });
            if failed {
                rt.stop_guard_end(key, id, 7, false);
            }
        }
        if retired {
            ledger.task_set_state(second.task.unwrap(), cf_proto::TaskState::Finished, NOW).unwrap();
            rt.forget_slot(second);
        }

        let snapshot = || {
            [first, second, healthy].map(|key| {
                let state = Snapshot::of(rt, key);
                let link = e.slot(key, |slot| (slot.link_incident, slot.link_stop_since, slot.link_start_owed));
                (state, link)
            })
        };
        let refused = |key: PaneKey, failed: bool| {
            let before = snapshot();
            let Err(BoardError::Refused(said)) = e.start() else { panic!("expected Start refusal") };
            let label = cf_proto::board::task_label(key.task.unwrap());
            assert!(said.starts_with(&format!("seat on {label}: ")), "{said}");
            if failed {
                assert!(said.contains("stop the whole member again"), "{said}");
                assert!(said.contains("start only after the board confirms all terminals have stopped"), "{said}");
                assert!(!said.contains("try again"), "{said}");
            } else {
                assert!(said.contains("still being stopped") && said.contains("try again"), "{said}");
            }
            assert_eq!(snapshot(), before);
            assert!(ledger.run_grant_lookup(&pane.pass).unwrap().as_ref() == Some(&grant));
            pane.assert_runs();
            assert!(e.launches().is_empty());
        };
        let priority = if second_failed && !first_failed { second } else { first };
        refused(priority, first_failed || second_failed);
        rt.stop_guard_end(second, "second", 6, true);
        rt.stop_guard_end(second, "first", 7, true);
        refused(priority, first_failed || second_failed);
        rt.stop_guard_end(second, "second", 7, true);
        refused(first, first_failed);
        rt.stop_guard_end(first, "first", 7, true);
        assert_eq!(e.start().unwrap(), None);
        assert_eq!(e.launches().len(), if retired { 1 } else { 2 });
        pane.assert_runs();
    }
}

/// BC-10 (`.specs/board-connection`): while the end of a terminal is awaited, or known not to be
/// confirmed, nothing starts it, whoever asks. The person's Start is of the whole member: it is
/// refused, with why, before the first thing it changes, its project's failed starts included.
/// The end confirmed, the same Start goes through.
#[cfg(unix)]
#[tokio::test]
async fn stop_guard_blocks_every_start() {
    use teardown::{assert_kept, Ends, Snapshot};
    for unconfirmed in [false, true] {
        let e = Ends::new(MemberRole::Worker);
        let (rt, key, sibling) = (&e.rt, e.key, e.task());
        let ledger = rt.board.ledger();
        let lead = Caller::Member(ledger.member(e.owner).unwrap().unwrap());
        let lined = rt.board.task_new_given(&lead, &e.project, "Behind", "Do.", "seat").unwrap();
        assert_eq!(lined.state, cf_proto::TaskState::Lined);
        for of in [key, sibling, key] {
            e.queue(of, "Read me.");
        }
        ledger.turn_began(e.seat, NOW).unwrap();
        ledger.member_set_stopped(e.seat, true).unwrap();
        ledger.member_cooldown_set(e.seat, NOW + 60_000, "by hand").unwrap();
        assert!(!rt.error_streaks.record(e.seat, 5));
        let incident = LinkIncident {
            noticed: true,
            relaunched: true,
            ..LinkIncident::new(text::BoardLinkNotice::Lost, NOW_EPOCH)
        };
        for of in [key, sibling, PaneKey::own(e.owner), PaneKey::own(e.seat)] {
            e.slot(of, |slot| {
                slot.failed_starts = START_TRIES;
                slot.start_error = Some("kept".to_owned());
                slot.note = Some("kept".to_owned());
                slot.told_unread = true;
                slot.attention_until_ms = Some(NOW_EPOCH);
            });
        }
        e.slot(key, |slot| {
            slot.link_incident = Some(incident);
            slot.start_as_new = true;
            BoardRuntime::stop_guard_begin(slot, "gone", 7);
            slot.link_stop_since = Some(NOW_EPOCH);
        });
        if unconfirmed {
            rt.stop_guard_end(key, "gone", 7, false);
        }
        let all = || {
            let of_slots: Vec<_> = [key, sibling, PaneKey::own(e.owner), PaneKey::own(e.seat)]
                .map(|of| {
                    e.slot(of, |slot| {
                        (
                            (slot.failed_starts, slot.start_error.clone(), slot.note.clone(), slot.told_unread),
                            (slot.attention_until_ms, slot.link_incident, slot.link_stop_since, slot.link_start_owed),
                            (slot.start_as_new, slot.start_blocked()),
                        )
                    })
                })
                .into();
            let cooldown = ledger.member_cooldown_active(e.seat, NOW).unwrap().map(|rest| rest.until_ms);
            let lined = ledger.task(lined.id).unwrap().unwrap().state;
            (
                (Snapshot::of(rt, key), Snapshot::of(rt, sibling), of_slots),
                (e.member().stopped, cooldown, rt.error_streaks.count(e.seat), lined),
            )
        };
        let before = all();
        let why = if unconfirmed { "could not be confirmed stopped" } else { "is still being stopped" };
        let label = cf_proto::board::task_label(key.task.unwrap());

        // The person's own Start, and what starts by itself after it. Nothing is changed.
        match e.start() {
            Err(BoardError::Refused(said)) => {
                assert!(said.contains(why) && said.contains(&label), "{said}");
                if unconfirmed {
                    assert!(said.contains("stop the whole member again"), "{said}");
                    assert!(said.contains("start only after the board confirms all terminals have stopped"), "{said}");
                }
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(all(), before);
        e.passes();
        assert_eq!(all(), before);

        // Each start by itself, with nothing else in its way.
        ledger.member_set_stopped(e.seat, false).unwrap();
        ledger.member_cooldown_clear(e.seat).unwrap();
        e.slot(key, |slot| slot.failed_starts = 0);
        let before = all();
        let member = e.member();
        rt.start_for(key);
        rt.start_as_new(key);
        rt.start_pane(&member, key);
        for request in [lifecycle::StartRequest::MemberStart, lifecycle::StartRequest::ProjectResume] {
            let said = rt.start_by_the_person(&member, key, lifecycle::ConvCheck::Unchecked, request).unwrap().unwrap();
            assert!(said.contains(why) && said.contains(&label), "{said}");
        }
        assert_eq!(all(), before);
        assert!(before.0 .0.marker.is_some());
        ledger.turn_ended(e.seat).unwrap();
        // So too of a terminal whose task the member holds no more.
        ledger.task_set_state(key.task.unwrap(), cf_proto::TaskState::Finished, 4).unwrap();
        assert!(matches!(e.start(), Err(BoardError::Refused(said)) if said.contains(why)));
        rt.end_what_is_held_no_more();
        assert!(rt.start_blocked(key).is_some(), "what it awaits is not forgotten with its task");
        ledger.task_set_state(key.task.unwrap(), cf_proto::TaskState::Working, 4).unwrap();
        assert!(e.launches().is_empty());

        // Only that run's own end lets it start.
        rt.stop_guard_end(key, "gone", 7, true);
        assert_eq!(e.start().unwrap(), None);
        let tasks: Vec<_> = e.launches().into_iter().map(|launched| launched.task.unwrap()).collect();
        assert_eq!(tasks, [key, sibling].map(|of| of.task.unwrap().to_string()));
        assert_eq!(ledger.member_cooldown_active(e.seat, NOW).unwrap().map(|rest| rest.until_ms), None);
        // The person's Start that goes through has the rest of its project's tried again too.
        assert_eq!(e.slot(PaneKey::own(e.owner), |slot| slot.failed_starts), 0);
        let started = Snapshot { failed_starts: 0, told_unread: false, marker: None, ..before.0 .0 };
        assert_kept(&started, &Snapshot::of(rt, key));

        // A standing seat's change of model and its Switch wait for it too, both kept.
        let e = Ends::new(MemberRole::Lead);
        let (rt, key) = (&e.rt, e.key);
        let pane = e.pane(key);
        e.slot(key, |slot| {
            slot.change_at_rest = true;
            BoardRuntime::stop_guard_begin(slot, "gone", 7);
        });
        let to = cf_ledger::Switch {
            harness: "stand".to_owned(),
            model: None,
            effort: None,
            model_name: None,
            asked_at_ms: NOW,
            swap: false,
            why: None,
            skip_history: true,
        };
        rt.board.ledger().switch_set(e.seat, &to).unwrap();
        if unconfirmed {
            rt.stop_guard_end(key, "gone", 7, false);
        }
        rt.change_at_rest(e.seat);
        rt.switch_when_at_rest(e.seat);
        e.passes();
        pane.assert_runs();
        // Its Start is refused for its project first, as ever, then for the end it awaits; and
        // neither refusal has anything of its project's tried again.
        for of in [key, PaneKey::own(e.owner)] {
            e.slot(of, |slot| slot.failed_starts = START_TRIES);
        }
        for (paused, said_why) in [(true, "is paused"), (false, why)] {
            rt.set_paused(e.project.id, paused);
            assert!(matches!(e.start(), Err(BoardError::Refused(said)) if said.contains(said_why)), "{said_why}");
            for of in [key, PaneKey::own(e.owner)] {
                assert_eq!(e.slot(of, |slot| slot.failed_starts), START_TRIES, "{said_why}");
            }
        }
        e.slot(key, |slot| slot.failed_starts = 0);
        assert!(e.slot(key, |slot| slot.change_at_rest));
        assert!(rt.board.ledger().switch_of(e.seat).unwrap().is_some());
        assert!(e.launches().is_empty());
        rt.stop_guard_end(key, "gone", 7, true);
        rt.switch_when_at_rest(e.seat);
        pane.assert_ended();
        assert_eq!((e.launches().len(), rt.board.ledger().switch_of(e.seat).unwrap().is_none()), (1, true));
        e.started(key).assert_runs();
    }
}

/// BC-10 (`.specs/board-connection`): the guard is lifted by the end of the very run it was set
/// for, seen to: by whoever ended it, or by the person's Stop that ends it first. Both ends are
/// observed ones, of a child of the test's own.
#[cfg(unix)]
#[tokio::test]
async fn stop_guard_clears_on_matching_end_observed() {
    let e = teardown::Ends::new(MemberRole::Worker);
    let (rt, key) = (&e.rt, e.key);
    for by_the_person in [false, true] {
        let pane = e.pane(key);
        let live = e.slot(key, |slot| {
            BoardRuntime::stop_guard_begin(slot, &pane.id, pane.run_gen);
            slot.live.take()
        });
        let taken = rt.detach_pane(key, live);
        assert_eq!(taken.as_deref(), Some(pane.id.as_str()));
        pane.assert_runs();
        assert!(rt.start_blocked(key).is_some());
        if by_the_person {
            assert!(e.stop(), "all of it is seen to be gone");
            assert_eq!(rt.start_blocked(key), None);
        }
        assert!(rt.end_taken_pane(key, taken));
        pane.assert_ended();
        assert_eq!(rt.start_blocked(key), None);
        assert!(!e.slot(key, |slot| slot.link_start_owed), "not ended for its board link");
    }
    e.passes();
    assert!(e.launches().is_empty());
}

/// BC-10 (`.specs/board-connection`): an end of any other run changes nothing of the guard: an
/// earlier one of the same terminal, confirmed late, another generation or pane, and a sibling
/// terminal's, really ended. Nor does the person's Start. The children are ended for real, and
/// the first one's result alone is reported as not confirmed.
#[cfg(unix)]
#[tokio::test]
async fn stop_guard_ignores_stale_and_sibling_ends_injected() {
    let e = teardown::Ends::new(MemberRole::Worker);
    let (rt, key, sibling) = (&e.rt, e.key, e.task());
    let end = |pane: &teardown::ControlledPane| {
        let live = e.slot(pane.key, |slot| {
            BoardRuntime::stop_guard_begin(slot, &pane.id, pane.run_gen);
            slot.live.take()
        });
        let taken = rt.detach_pane(pane.key, live);
        let gone = rt.end_taken_pane(pane.key, taken);
        rt.stop_guard_end(pane.key, &pane.id, pane.run_gen, gone);
        gone
    };
    let earlier = e.pane(key);
    assert!(end(&earlier));
    earlier.assert_ended();
    let later = e.pane(key);
    teardown::inject_unconfirmed(rt, &later.id, later.run_gen);
    assert!(!end(&later));
    later.assert_ended();
    let guard = || teardown::Snapshot::of(rt, key).stop_guard;
    let held = Some((later.id.clone(), later.run_gen, true));
    assert_eq!(guard(), held);

    for confirmed in [true, false] {
        rt.stop_guard_end(key, &earlier.id, earlier.run_gen, confirmed);
        rt.stop_guard_end(key, &later.id, earlier.run_gen, confirmed);
        rt.stop_guard_end(key, &earlier.id, later.run_gen, confirmed);
        rt.stop_guard_end(sibling, &later.id, later.run_gen, confirmed);
        rt.stop_guard_end(PaneKey::own(e.seat), &later.id, later.run_gen, confirmed);
    }
    rt.seen_ended(&earlier.id);
    assert_eq!(guard(), held);
    // Nothing is left to look at of the one awaited: the sibling's own end is its own alone.
    let kept = rt.pane_program(&later.id).expect("kept of a terminal whose end was not confirmed");
    rt.forget_program(&later.id);
    let other = e.pane(sibling);
    assert!(rt.end_pane(sibling));
    other.assert_ended();
    assert_eq!(guard(), held);
    assert!(matches!(e.start(), Err(BoardError::Refused(_))));
    assert_eq!(guard(), held);

    // What was kept of it is its evidence, whoever finds it.
    rt.programs().known.push(MemberProgram {
        member_id: e.seat,
        pane_id: later.id.clone(),
        program: kept,
        identity: None,
    });
    assert!(e.stop());
    assert_eq!(guard(), None);
}

/// BC-10 (`.specs/board-connection`): an end that is not confirmed keeps all of the member's: its
/// terminal's slot, a sibling's turn under way, what it is to read and in which order, its task
/// and who holds it, its conversation. Nothing is moved to its backup, and nothing starts. The
/// child is ended for real; only the result is reported as not confirmed.
#[cfg(unix)]
#[tokio::test]
async fn stop_guard_keeps_slot_marker_order_injected() {
    use teardown::{assert_kept, Ends, Snapshot};
    let e = Ends::new(MemberRole::Worker);
    let (rt, key, sibling) = (&e.rt, e.key, e.task());
    let spare = member_on(rt, &e.project, "spare", MemberRole::Worker, "stand", None, Some(e.seat));
    let pane = e.pane(key);
    let other = e.pane(sibling);
    e.live(sibling, |live| {
        live.telling.status(0, Some(ProgramState::Working));
    });
    let read = e.queue(sibling, "The sibling's.");
    e.queue(key, "First.");
    let ahead = rt.board.say_about(&Caller::Person, &e.project, "seat", "Ahead.", key.task).unwrap().id;
    let ledger = rt.board.ledger();
    ledger.turn_began(e.seat, NOW).unwrap();
    ledger.turn_read(e.seat, read).unwrap();
    assert_eq!(rt.next_unread(key), Some(ahead));
    e.slot(key, |slot| {
        slot.told_unread = true;
        slot.failed_starts = 1;
    });
    let before = Snapshot::of(rt, key);
    assert_eq!((before.marker, before.unread.len()), (Some((NOW, Some(read), 0)), 3));

    let live = e.slot(key, |slot| {
        BoardRuntime::stop_guard_begin(slot, &pane.id, pane.run_gen);
        slot.live.take()
    });
    teardown::inject_unconfirmed(rt, &pane.id, pane.run_gen);
    let taken = rt.detach_pane(key, live);
    let gone = rt.end_taken_pane(key, taken);
    assert!(!gone);
    rt.stop_guard_end(key, &pane.id, pane.run_gen, gone);
    pane.assert_ended();
    other.assert_runs();
    e.passes();
    let after = Snapshot::of(rt, key);
    assert_kept(&before, &after);
    assert_eq!(after.stop_guard, Some((pane.id.clone(), pane.run_gen, true)));
    assert_eq!((after.starts, after.pane(key), rt.next_unread(key)), (before.starts, None, Some(ahead)));
    assert!(ledger.open_tasks_of(spare.id).unwrap().is_empty());
    assert!(ledger.pending_handoff_get(key.task.unwrap()).unwrap().is_none());
    assert!(e.launches().is_empty());
    // The terminal forgotten, its end is awaited all the same.
    rt.forget_slot(key);
    assert_eq!(Snapshot::of(rt, key).stop_guard, after.stop_guard);
}

/// Register two waiters before the synchronous call so even a duplicate notify_one
/// (which would otherwise coalesce with the first permit) can be seen. No time waits.
#[cfg(unix)]
#[track_caller]
fn publishes<T>(rt: &BoardRuntime, change: bool, action: impl FnOnce() -> T) -> T {
    let mut changes = rt.subscribe();
    let mut one = std::pin::pin!(rt.wake.notified());
    let mut two = std::pin::pin!(rt.wake.notified());
    assert!(!one.as_mut().enable() && !two.as_mut().enable());
    let result = action();
    assert_eq!(changes.len(), usize::from(change));
    if change {
        assert_eq!(changes.try_recv().unwrap().0, "fixture");
    }
    assert_eq!(one.as_mut().enable(), change);
    assert!(!two.as_mut().enable());
    result
}

#[cfg(unix)]
fn link_snapshot(
    rt: &BoardRuntime,
    key: PaneKey,
) -> (MemberLink, FirstAttempt, Option<LinkIncident>, Option<UptimeMs>) {
    let slots = rt.slots();
    let slot = &slots[&key];
    let live = slot.live.as_ref().unwrap();
    (live.link.clone().unwrap(), live.first, slot.link_incident, live.link_deadline())
}

/// The current socket has cleared open, but its Closed callback loses the race
/// for slots to another verified Ready. Exercise both fresh Bind and reconnect.
#[cfg(unix)]
fn ready_before_delayed_close(
    rt: &BoardRuntime,
    pane: &fixture::Pane,
    old: &BoundMember,
    previous: LinkConn,
    reconnect: bool,
) {
    let before = link_snapshot(rt, pane.key);
    assert!(before.0.ready());
    previous.close();
    assert!(!link_snapshot(rt, pane.key).0.ready());
    let pid = pane.handle.program().unwrap().pid;
    let prior = reconnect.then_some(previous.id);
    let bind = |conn| rt.bind_member(pid, conn, Some(pane.pass.clone()), Some(pane.role), prior).unwrap();
    let next = LinkConn::new();
    let scope = publishes(rt, false, || {
        let half = LinkConn::new();
        let unfinished = bind(half.clone());
        half.close();
        rt.member_closed(&unfinished);
        bind(next.clone())
    });
    assert_eq!(link_snapshot(rt, pane.key), before);

    publishes(rt, true, || {
        rt.ready_member(&scope).unwrap();
        assert_eq!(link_snapshot(rt, pane.key).0.losses, before.0.losses + 1);
    });
    let recovered = link_snapshot(rt, pane.key);
    assert!(recovered.0.ready());
    assert_eq!(recovered.0.conn.as_ref(), Some(&next));
    assert_eq!((recovered.0.since_ms, recovered.0.lost_at, recovered.3), (rt.wall_now(), None, None));
    assert_eq!(recovered.1, before.1);
    assert_eq!(
        recovered.2,
        Some(LinkIncident {
            last_warning: (text::BoardLinkNotice::Lost, rt.wall_now()),
            ..before.2.unwrap_or_else(|| LinkIncident::new(text::BoardLinkNotice::Lost, rt.wall_now()))
        })
    );
    publishes(rt, false, || rt.member_closed(old));
    assert_eq!(link_snapshot(rt, pane.key), recovered);
    assert_eq!(rt.check_member_line(&scope, Some(&pane.pass)), Ok(()));
}

#[cfg(unix)]
#[tokio::test]
async fn link_transitions_follow_table() {
    use cf_proto::HostErrorCode as Code;
    use fixture::{Loss, State, Team};
    use member_link::FirstEvent;

    let tmp = project_scratch();
    let clock = Arc::new(ManualClock::at(NOW));
    let mut team = Team::with_runtime(tmp.path(), make_runtime(tmp.path(), clock.clone()));
    let pane = team.spawn("worker", MemberRole::Worker);
    let key = pane.key;
    let pid = pane.handle.program().unwrap().pid;
    let fault = |rt: &BoardRuntime| {
        let refused = rt.bind_member(pid, LinkConn::new(), None, Some(pane.role), None);
        assert_eq!(refused.err(), Some(Code::MemberContextMissing));
    };
    let lost = State::Lost(Loss::MemberContextMissing);

    // Silence, no demand submitted, no attributable peer, transport gone before bind,
    // a replaced prior and a plain (non-member-line) Inbox cannot make a transition.
    let rt = &team.rt;
    let pending = link_snapshot(rt, key);
    assert_eq!((pending.0.state, pending.1, pending.2, pending.3), (State::Pending, FirstAttempt::Unused, None, None));
    publishes(rt, false, || {
        clock.advance(1_000_000);
        assert!(!rt.slots().get_mut(&key).unwrap().unverify_if_due(UptimeMs::from_raw(999_999), rt.wall_now()));
        let gone = LinkConn::new();
        gone.close();
        for (peer, conn, prior, code) in [
            (std::process::id(), LinkConn::new(), None, Code::PeerUnverified),
            (pid, gone, None, Code::PaneGone),
            (pid, LinkConn::new(), Some(1), Code::ConnectionReplaced),
        ] {
            assert_eq!(rt.bind_member(peer, conn, None, None, prior).err(), Some(code));
        }
        let err = rt.handle(Some(&pane.pass), None, None, None, BoardCall::Inbox).unwrap_err();
        assert_eq!(err.code(), Code::LinkNotReady.as_str());
    });
    assert_eq!(link_snapshot(rt, key), pending);

    // Neither ordinary nor route refusals of Board calls are Bind faults. A healthy
    // swap also leaves the transition time, first allowance and incident untouched.
    let (current, _) = publishes(rt, true, || team.ready(&pane));
    let mut ready = link_snapshot(rt, key);
    assert_eq!((ready.0.state, ready.1, ready.2), (State::Ready, FirstAttempt::NotNeeded, None));
    for (pass, call, code) in [
        (pane.pass.as_str(), BoardCall::QuestionDismiss { message_id: "m-1".into() }, "not-allowed"),
        ("wrong", BoardCall::Show { tasks: None }, "scope-mismatch"),
    ] {
        let result = publishes(rt, false, || rt.handle_member(&current, Some(pass), None, None, None, call));
        assert_eq!(result.unwrap_err().code(), code);
        assert_eq!(link_snapshot(rt, key), ready);
    }
    clock.advance(50_000);
    let (fresh, newer) = publishes(rt, false, || team.ready(&pane));
    ready.0.conn = Some(newer.clone());
    assert_eq!(link_snapshot(rt, key), ready);
    clock.advance(1);
    ready_before_delayed_close(rt, &pane, &fresh, newer, false);

    // A failure of the store during Bind is not evidence against this pane, even
    // when the peer is known. No host event exists for a client-only I/O failure.
    {
        let scratch = project_scratch();
        let (rt, db) = file_runtime(scratch.path());
        let scene = Team::with_runtime(scratch.path(), rt);
        let worker = scene.spawn("worker", MemberRole::Worker);
        let before = link_snapshot(&scene.rt, worker.key);
        let db = rusqlite::Connection::open(db).unwrap();
        db.execute_batch("ALTER TABLE run_grants RENAME TO missing_grants").unwrap();
        let refused = publishes(&scene.rt, false, || {
            let pid = worker.handle.program().unwrap().pid;
            scene.rt.bind_member(pid, LinkConn::new(), Some(worker.pass.clone()), Some(worker.role), None)
        });
        assert_eq!(refused.err(), Some(Code::BoardFailed));
        assert_eq!(link_snapshot(&scene.rt, worker.key), before);
    }

    // Pending -> Lost, Unverified -> Lost, Unverified -> Ready. A deadline must
    // be reached in uptime even when the wall clock jumps, and fire only once.
    for (submitted, fails) in [(false, true), (true, true), (true, false)] {
        team.install(&pane);
        rt.slots().get_mut(&key).unwrap().link_incident = None;
        let at = UptimeMs::from_raw(123);
        if submitted {
            let mut slots = rt.slots();
            let slot = slots.get_mut(&key).unwrap();
            let live = slot.live.as_mut().unwrap();
            assert!(live.first_event(FirstEvent::ReserveRun { at }));
            assert_eq!(live.link_deadline(), Some(at.saturating_add_ms(180_000)));
            clock.advance(500_000);
            assert!(!slot.unverify_if_due(at.saturating_add_ms(179_999), rt.wall_now()));
            assert!(slot.link_incident.is_none());
            assert!(slot.unverify_if_due(at.saturating_add_ms(180_000), rt.wall_now()));
            assert!(!slot.unverify_if_due(at.saturating_add_ms(180_001), rt.wall_now()));
            let live = slot.live.as_ref().unwrap();
            assert_eq!(live.link.as_ref().unwrap().state, State::Unverified);
            assert_eq!(live.link_deadline(), None);
            assert_eq!(slot.link_incident.unwrap().since_ms, rt.wall_now());
        }
        let earlier = link_snapshot(rt, key).2;
        clock.advance(50_000);
        if fails {
            publishes(rt, true, || fault(rt));
            let (link, _, incident, deadline) = link_snapshot(rt, key);
            assert_eq!((link.state, link.losses, link.since_ms), (lost, 1, rt.wall_now()));
            assert_eq!(deadline, Some(link.lost_at.unwrap().saturating_add_ms(2_000)));
            assert_eq!(incident.unwrap().since_ms, earlier.map_or(rt.wall_now(), |i| i.since_ms));
        }
        let before_ready = link_snapshot(rt, key).2;
        clock.advance(1);
        let (scope, conn) = publishes(rt, true, || team.ready(&pane));
        let (link, first, incident, deadline) = link_snapshot(rt, key);
        assert_eq!((link.state, link.since_ms, link.lost_at), (State::Ready, rt.wall_now(), None));
        assert_eq!(first, if submitted { FirstAttempt::Submitted { at } } else { FirstAttempt::NotNeeded });
        assert_eq!((incident, deadline), (before_ready, None));
        assert!(!rt.slots().get_mut(&key).unwrap().unverify_if_due(at.saturating_add_ms(200_000), rt.wall_now()));
        if submitted && !fails {
            rt.slots().get_mut(&key).unwrap().link_incident.as_mut().unwrap().noticed = true;
            clock.advance(1);
            ready_before_delayed_close(rt, &pane, &scope, conn, true);
        }
    }

    // Both orders of the same race. The socket clears open before its close can
    // take the slots. Only the first event starts a loss, even with a later fault.
    for fault_first in [false, true] {
        team.install(&pane);
        team.rt.slots().get_mut(&key).unwrap().link_incident = None;
        let (scope, conn) = publishes(&team.rt, true, || team.ready(&pane));
        publishes(&team.rt, false, || fault(&team.rt));
        assert_eq!(team.state(&pane), (State::Ready, Some(conn.id)));
        conn.close();
        assert!(!link_snapshot(&team.rt, key).0.ready());
        let before = team.rt.uptime_ms();
        publishes(&team.rt, true, || {
            if fault_first {
                fault(&team.rt);
            } else {
                team.rt.member_closed(&scope);
            }
        });
        let (first, _, incident, settle) = link_snapshot(&team.rt, key);
        assert_eq!(first.state, if fault_first { lost } else { State::Lost(Loss::ConnectionClosed) });
        let entered = first.lost_at.unwrap();
        assert!((before..=team.rt.uptime_ms()).contains(&entered));
        assert_eq!((first.losses, settle), (1, Some(entered.saturating_add_ms(2_000))));
        assert_eq!(incident, Some(LinkIncident::new(text::BoardLinkNotice::Lost, team.rt.wall_now())));

        // Move both clocks without sleeping. A delayed or duplicate notification
        // cannot restart the settle or the incident.
        Arc::get_mut(&mut team.rt).unwrap().began -= Duration::from_secs(3);
        clock.advance(600_000);
        let rt = &team.rt;
        publishes(rt, false, || {
            if fault_first {
                rt.member_closed(&scope);
            } else {
                fault(rt);
            }
            rt.member_closed(&scope);
            fault(rt);
        });
        let (again, _, same, due) = link_snapshot(rt, key);
        let mut expected = first;
        expected.state = lost;
        assert_eq!(again, expected);
        assert_eq!((same, due), (incident, settle));
        assert!(due.unwrap() <= rt.uptime_ms());

        // An actual recovery ends the settle, even if a noticed incident stays open.
        rt.slots().get_mut(&key).unwrap().link_incident.as_mut().unwrap().noticed = true;
        let (fresh, new) = publishes(rt, true, || team.ready(&pane));
        assert_eq!(link_snapshot(rt, key).3, None);
        publishes(rt, false, || rt.member_closed(&scope));
        new.close();
        let before = rt.uptime_ms();
        publishes(rt, true, || rt.member_closed(&fresh));
        let (link, first, same, due) = link_snapshot(rt, key);
        assert_eq!((link.losses, first), (2, FirstAttempt::NotNeeded));
        assert_eq!(
            same,
            Some(LinkIncident {
                noticed: true,
                last_warning: (text::BoardLinkNotice::Lost, rt.wall_now()),
                ..incident.unwrap()
            })
        );
        let latest = link.lost_at.unwrap();
        assert!((before..=rt.uptime_ms()).contains(&latest) && latest > entered);
        assert_eq!(due, Some(latest.saturating_add_ms(2_000)));
        team.untouched(&pane);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn first_attempt_follows_table() {
    use member_link::FirstEvent::*;
    use FirstAttempt::*;

    let tmp = project_scratch();
    let team = fixture::Team::new(tmp.path());
    let pane = team.spawn("worker", MemberRole::Worker);
    let rt = &team.rt;
    let key = pane.key;
    let send = |event| rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap().first_event(event);
    let first = || link_snapshot(rt, key).1;
    let deadline = || rt.slots()[&key].live.as_ref().unwrap().link_deadline();
    let at = UptimeMs::from_raw(400);
    let later = at.saturating_add_ms(1);
    let line = 33;
    let waiting = LineAwaitingEnter { line };
    let submitted = Submitted { at };

    // The slot and the proof are real. Only the delivery events and the already
    // verified, committed read event are injected here. None performs any I/O.
    for (event, expected) in [
        (None, waiting),
        (Some(ReserveEnter { line, at }), submitted),
        (Some(PromptWrite { line, entered: Some(at) }), submitted),
        (Some(PromptWrite { line, entered: None }), Cancelled),
        (Some(CancelLine { line }), Cancelled),
    ] {
        team.install(&pane);
        assert!(send(ReserveLine { line }));
        assert_eq!((first(), deadline()), (waiting, None));
        assert!(!send(ReserveEnter { line, at })); // not even in the prompt yet
        rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap().telling.line_typed(1, 1);
        assert!(!send(ReserveEnter { line: line + 1, at }));
        assert!(!send(CancelLine { line: line + 1 }));
        assert!(!send(PromptWrite { line: line + 1, entered: Some(at) }));
        if let Some(event) = event {
            assert!(send(event));
            assert!(!send(PromptWrite { line, entered: Some(later) }));
            assert!(!send(ReserveEnter { line, at: later }));
        }
        assert!(!send(ReserveRun { at: later }));
        assert!(!send(ReserveLine { line: line + 1 }));
        assert!(!send(VerifiedRead));
        assert_eq!(first(), expected);
        assert_eq!(deadline(), (expected == submitted).then_some(at.saturating_add_ms(180_000)));

        let (scope, conn) = team.ready(&pane);
        assert_eq!((first(), deadline()), (expected, None));
        conn.close();
        assert!(!send(ReserveEnter { line, at: later })); // closed flag before Closed
        rt.member_closed(&scope);
        assert!(!send(ReserveEnter { line, at: later }));
        team.ready(&pane);
        assert_eq!(first(), expected);
        assert!(send(VerifiedRead));
        assert_eq!(first(), Done);
        assert!(!send(VerifiedRead));
        assert!(!send(ReserveLine { line }));
    }

    // Only the original owned Enter can finish after a confirmed loss and revalidation.
    team.install(&pane);
    assert!(send(ReserveLine { line }));
    rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap().telling.line_typed(1, 1);
    let (scope, conn) = team.ready(&pane);
    conn.close();
    rt.member_closed(&scope);
    assert!(!send(ReserveEnter { line, at }));
    team.ready(&pane);
    assert!(send(ReserveEnter { line, at }));
    assert_eq!(first(), submitted);

    team.install(&pane);
    assert!(send(ReserveRun { at }));
    assert!(!send(ReserveRun { at: later }));
    assert!(!send(ReserveLine { line }));
    assert_eq!((first(), deadline()), (submitted, Some(at.saturating_add_ms(180_000))));
    let (scope, conn) = team.ready(&pane);
    assert_eq!((first(), deadline()), (submitted, None));
    conn.close();
    rt.member_closed(&scope);
    assert!(send(VerifiedRead)); // final verification and commit preceded this EOF
    assert_eq!(first(), Done);

    team.install(&pane);
    team.ready(&pane);
    assert_eq!(first(), NotNeeded);
    assert!(!send(ReserveLine { line }));
    assert!(!send(ReserveRun { at }));
    team.opt_out(&pane);
    assert!(!send(ReserveLine { line }));
    assert_eq!(deadline(), None);
}

#[cfg(unix)]
#[tokio::test]
async fn newer_child_exit_with_older_open() {
    use cf_proto::HostErrorCode as Code;
    use fixture::{Loss, State, Team};

    let tmp = project_scratch();
    let team = Team::new(tmp.path());
    let pane = team.spawn("worker", MemberRole::Worker);
    let rt = &team.rt;
    let (old, older) = publishes(rt, true, || team.ready(&pane));
    let before = link_snapshot(rt, pane.key);
    let (current, newer) = publishes(rt, false, || team.ready(&pane));
    assert_eq!(team.state(&pane), (State::Ready, Some(newer.id)));
    let mut expected = before.0;
    expected.conn = Some(newer.clone());
    assert_eq!(link_snapshot(rt, pane.key).0, expected);
    publishes(rt, false, || {
        assert_eq!(rt.ready_member(&current), Err(Code::ConnectionReplaced));
        assert_eq!(rt.check_member_line(&old, Some(&pane.pass)), Err(Code::ConnectionReplaced));
    });

    newer.close();
    publishes(rt, true, || rt.member_closed(&current));
    assert_eq!(team.state(&pane), (State::Lost(Loss::ConnectionClosed), Some(newer.id)));
    let incident = link_snapshot(rt, pane.key).2.unwrap();
    publishes(rt, false, || {
        assert_eq!(rt.check_member_line(&old, Some(&pane.pass)), Err(Code::ConnectionReplaced));
        let pid = pane.handle.program().unwrap().pid;
        let prior = rt.bind_member(pid, LinkConn::new(), Some(pane.pass.clone()), Some(pane.role), Some(older.id));
        assert_eq!(prior.err(), Some(Code::ConnectionReplaced));
        rt.member_closed(&current);
    });
    let (fresh, conn) = publishes(rt, true, || team.ready(&pane));
    publishes(rt, false, || {
        older.close();
        rt.member_closed(&old);
        assert_eq!(rt.check_member_line(&fresh, Some(&pane.pass)), Ok(()));
    });
    assert_eq!(team.state(&pane), (State::Ready, Some(conn.id)));
    assert_eq!(link_snapshot(rt, pane.key).2, Some(incident));
    team.untouched(&pane);

    // A close for this same pane but a stale generation cannot touch the new run.
    team.wrong_generation(&pane);
    conn.close();
    let before = link_snapshot(rt, pane.key);
    publishes(rt, false, || rt.member_closed(&fresh));
    assert_eq!(link_snapshot(rt, pane.key), before);
}

#[cfg(unix)]
#[tokio::test]
async fn refused_or_half_open_keeps_current() {
    use cf_proto::HostErrorCode as Code;
    let tmp = project_scratch();
    let team = fixture::Team::new(tmp.path());
    let pane = team.spawn("worker", MemberRole::Worker);
    let rt = &team.rt;
    let pid = pane.handle.program().unwrap().pid;
    let (current, _) = publishes(rt, true, || team.ready(&pane));
    let before = link_snapshot(rt, pane.key);
    let check = || {
        assert_eq!(link_snapshot(rt, pane.key), before);
        assert_eq!(rt.check_member_line(&current, Some(&pane.pass)), Ok(()));
    };
    for (pass, role, code) in [
        (None, Some(pane.role), Code::MemberContextMissing),
        (Some("wrong"), Some(pane.role), Code::GrantInvalid),
        (Some(pane.pass.as_str()), Some(MemberRole::Chief), Code::ScopeMismatch),
    ] {
        let result = publishes(rt, false, || rt.bind_member(pid, LinkConn::new(), pass.map(str::to_owned), role, None));
        assert_eq!(result.err(), Some(code));
        check();
    }
    let half = LinkConn::new();
    let bound = publishes(rt, false, || {
        rt.bind_member(pid, half.clone(), Some(pane.pass.clone()), Some(pane.role), None).unwrap()
    });
    check();
    publishes(rt, false, || {
        half.close();
        rt.member_closed(&bound);
        assert_eq!(rt.ready_member(&bound), Err(Code::PaneGone));
    });
    check();

    team.untouched(&pane);
}

// QM-A34 (QM-12): the quota facts' lifecycle snapshots on the wire, exactly as the window reads
// them: the host's board view and the engine's single task view, serialized with serde_json,
// each key and tag as the protocol spells it. No terminal is started and no stop is observed: a
// staged move and its stop proof are seeded with the ledger's own operations; an unconfirmed
// outcome, a held, swapped or live rate fact is injected; the commit, the held why and the
// acceptance are the engine's own. So each name ends `_injected`.

const QM12_AT: u64 = 1_000_000;
const QM12_RESET: u64 = QM12_AT + 12_000_000;
const QM12_HEADING: &str = "Fable limit reached";

/// At most 600 bytes of a wire value, for a failure's message.
fn qm12_short(value: &serde_json::Value) -> String {
    let mut text = value.to_string();
    if text.len() > 600 {
        let mut end = 600;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("...");
    }
    text
}

/// `key` of a wire object, spelled exactly as the protocol does: `Some(want)`, or `None` for a
/// key the wire leaves off.
fn qm12_eq(object: &serde_json::Value, key: &str, want: Option<serde_json::Value>, case: &str) {
    assert_eq!(object.get(key), want.as_ref(), "QM-A34 {case}: `{key}` of {}", qm12_short(object));
}

fn qm12_board(rt: &BoardRuntime, p: &cf_ledger::Project) -> serde_json::Value {
    serde_json::to_value(rt.view(p, &Caller::Person).unwrap()).unwrap()
}

fn qm12_member<'a>(board: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    board["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|member| member["name"] == name)
        .unwrap_or_else(|| panic!("{name} is not on the board"))
}

/// A task as the board's batch view shows it, checked to agree with the single task view on
/// its refusal and on who holds it.
fn qm12_task(rt: &BoardRuntime, board: &serde_json::Value, task: i64) -> serde_json::Value {
    let label = cf_proto::board::task_label(task);
    let batch = board["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|shown| shown["id"] == label.as_str())
        .unwrap_or_else(|| panic!("{label} is not on the board"))
        .clone();
    let single = rt.board.task_view(&rt.board.ledger().task(task).unwrap().unwrap()).unwrap();
    let single = serde_json::to_value(single).unwrap();
    assert_eq!(
        (single.get("refusal"), single.get("assignee")),
        (batch.get("refusal"), batch.get("assignee")),
        "QM-A34: {label}'s single and batch views disagree"
    );
    batch
}

fn qm12_limit<'a>(member: &'a serde_json::Value, case: &str) -> &'a serde_json::Value {
    member
        .get("limit")
        .filter(|limit| limit.is_object())
        .unwrap_or_else(|| panic!("QM-A34 {case}: {} shows no limit: {}", member["name"], qm12_short(member)))
}

/// No limit: the wire leaves the key off.
fn qm12_no_limit(member: &serde_json::Value, case: &str) {
    qm12_eq(member, "limit", None, case);
}

fn qm12_refusal<'a>(task: &'a serde_json::Value, case: &str) -> &'a serde_json::Value {
    task.get("refusal")
        .filter(|refusal| refusal.is_object())
        .unwrap_or_else(|| panic!("QM-A34 {case}: {} shows no refusal: {}", task["id"], qm12_short(task)))
}

/// No refusal: the wire leaves the key off.
fn qm12_no_refusal(task: &serde_json::Value, case: &str) {
    qm12_eq(task, "refusal", None, case);
}

/// A project of standard workers and leads (named `lead…`), each `(name, true)` one given a
/// backup `<name>-b`, by the person.
fn qm12_project(tmp: &Path, members: &[(&str, bool)]) -> (Arc<BoardRuntime>, cf_ledger::Project) {
    let rt = make_runtime(tmp, Arc::new(ManualClock::at(QM12_AT)));
    let p = project_with_chief(&rt, tmp, "qm12");
    for &(name, backed) in members {
        let (role, tier) = if name.starts_with("lead") {
            (MemberRole::Lead, None)
        } else {
            (MemberRole::Worker, Some(Tier::Standard))
        };
        rt.board
            .member_add_tiered(&Caller::Person, &p, name, role, tier, "mock", None, &[], &format!("p-{name}"))
            .unwrap();
        if backed {
            let runs = cf_engine::Runs { harness: "mock", model: None, effort: None, model_name: None, args: &[] };
            let backup = format!("{name}-b");
            rt.board.member_backup(&Caller::Person, &p, name, Some(&backup), &runs, &format!("p-{backup}")).unwrap();
        }
    }
    (rt, p)
}

fn qm12_named(rt: &BoardRuntime, p: &cf_ledger::Project, name: &str) -> cf_ledger::Member {
    rt.board.ledger().member_by_name(p.id, name).unwrap().unwrap()
}

/// The board's own move of `task` from `from` to `to`, staged as the host stages it on a
/// confirmed refusal: the stage begins the guard of the refused run, and the moving fact is
/// written with it, with a stated provider reset. Seeded: no terminal ran.
fn qm12_stage(
    rt: &BoardRuntime,
    from: &cf_ledger::Member,
    to: &cf_ledger::Member,
    task: i64,
) -> (cf_ledger::StopRun, i64) {
    let ledger = rt.board.ledger();
    let run = cf_ledger::StopRun {
        member_id: from.id,
        task_id: Some(task),
        pane_id: format!("qm12-{}", from.name),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    let stage = ledger
        .atomic::<_, cf_ledger::LedgerError>(|| {
            let stage = ledger.pending_handoff_stage(
                cf_ledger::HandoffRequest {
                    task_id: task,
                    from_member: from.id,
                    to_member: to.id,
                    why: QM12_HEADING,
                    asked_by: Party::Board,
                    run: cf_ledger::HandoffRun::Begin(&run),
                    reservation: None,
                },
                None,
                None,
                QM12_AT,
            )?;
            ledger.refusal_record(&cf_ledger::Refusal {
                member_id: from.id,
                task_id: Some(task),
                kind: cf_ledger::RefusalKind::Usage,
                heading: QM12_HEADING.to_owned(),
                at_ms: QM12_AT,
                provider_reset_ms: Some(QM12_RESET),
                coverage: cf_ledger::RefusalCoverage::Moving,
                to_member_id: Some(to.id),
                told: false,
                stage_id: Some(stage),
            })?;
            Ok(stage)
        })
        .unwrap();
    (run, stage)
}

/// `task` moved by the board from `from` to `to`: staged, its stop proof seeded, and committed
/// by the engine's own commit of a refused task.
fn qm12_moved(rt: &BoardRuntime, from: &cf_ledger::Member, to: &cf_ledger::Member, task: i64) {
    let (run, stage) = qm12_stage(rt, from, to, task);
    assert!(rt.board.ledger().record_stop_proof(&run, QM12_AT).unwrap(), "the seeded stop proof is recorded");
    let moved = rt.board.move_refused_task(task, stage).unwrap();
    assert_eq!(moved.map(|backup| backup.id), Some(to.id), "the engine commits the move");
}

#[tokio::test]
async fn qm12_a34_automatic_move_then_acceptance_wire_injected() {
    use serde_json::json;
    let tmp = tempfile::tempdir().unwrap();
    let (rt, p) = qm12_project(tmp.path(), &[("w9", false), ("fe2", true)]);
    let (fe2, fe2b, w9) = (qm12_named(&rt, &p, "fe2"), qm12_named(&rt, &p, "fe2-b"), qm12_named(&rt, &p, "w9"));
    // Unrelated work, under way throughout: no fact of the move may reach it.
    let unrelated = routed_task_on(&rt, &p, &w9).task.unwrap();
    let task = rt.board.task_new_routed(&Caller::Person, &p, "Move", "Moved on.", MemberRole::Worker, Tier::Standard);
    let task = task.unwrap();
    assert_eq!(task.assignee, Some(fe2.id), "the tier's only free holder is given it");
    let t = cf_proto::board::task_label(task.id);
    qm12_moved(&rt, &fe2, &fe2b, task.id);

    let case = "automatic move";
    let board = qm12_board(&rt, &p);
    let limit = qm12_limit(qm12_member(&board, "fe2"), case);
    for (key, want) in [
        ("kind", Some(json!("usage"))),
        ("heading", Some(json!(QM12_HEADING))),
        ("atMs", Some(json!(QM12_AT))),
        ("task", Some(json!(t))),
        ("providerResetMs", Some(json!(QM12_RESET))),
        ("pauseUntilMs", None),
        // The board's own move names nobody: `by` is left off.
        ("coverage", Some(json!({"state": "moved", "to": "fe2-b"}))),
        ("next", Some(json!({"kind": "afterTask", "task": t, "on": "fe2-b"}))),
    ] {
        qm12_eq(limit, key, want, case);
    }
    qm12_no_limit(qm12_member(&board, "fe2-b"), case);
    qm12_no_limit(qm12_member(&board, "w9"), case);
    let shown = qm12_task(&rt, &board, task.id);
    qm12_eq(&shown, "assignee", Some(json!("fe2-b")), case);
    // The card on the backup reads from fe2.
    let refusal = qm12_refusal(&shown, case);
    for (key, want) in [
        ("member", json!("fe2")),
        ("heading", json!(QM12_HEADING)),
        ("atMs", json!(QM12_AT)),
        ("coverage", json!({"state": "moved", "to": "fe2-b"})),
    ] {
        qm12_eq(refusal, key, Some(want), case);
    }
    qm12_no_refusal(&qm12_task(&rt, &board, unrelated), case);

    // The backup finishes it, and the person accepts it: the engine's own acceptance.
    let runner = rt.board.caller(Some("p-fe2-b")).unwrap();
    rt.board.inbox(&runner, &p).unwrap();
    rt.board.task_finish(&runner, Some(task.id), "built on the backup").unwrap();
    rt.board.may_accept(&Caller::Person, &p, task.id).unwrap();
    rt.board.accepted(task.id).unwrap();
    // The primary tries first again: its tier's next routed task is given to it.
    let fresh = rt.board.task_new_routed(&Caller::Person, &p, "Next", "Next.", MemberRole::Worker, Tier::Standard);
    assert_eq!(fresh.unwrap().assignee, Some(fe2.id), "after acceptance fe2 tries first");

    let case = "after acceptance";
    let board = qm12_board(&rt, &p);
    for name in ["fe2", "fe2-b", "w9"] {
        qm12_no_limit(qm12_member(&board, name), case);
    }
    for id in [task.id, unrelated] {
        qm12_no_refusal(&qm12_task(&rt, &board, id), case);
    }
}

#[tokio::test]
async fn qm12_a34_backup_refused_too_keeps_the_origin_moved_wire_injected() {
    use serde_json::json;
    let tmp = tempfile::tempdir().unwrap();
    let (rt, p) = qm12_project(tmp.path(), &[("fe2", true)]);
    let (fe2, fe2b) = (qm12_named(&rt, &p, "fe2"), qm12_named(&rt, &p, "fe2-b"));
    let task = rt.board.task_new_routed(&Caller::Person, &p, "Build", "Build it.", MemberRole::Worker, Tier::Standard);
    let task = task.unwrap();
    let t = cf_proto::board::task_label(task.id);
    qm12_moved(&rt, &fe2, &fe2b, task.id);
    // The backup's own attempt is refused too, with no reset stated: the engine says why the
    // task stays, and the held fact is written with that why.
    let why = rt.board.refusal_backup(&fe2b, task.id).unwrap().unwrap_err();
    assert_eq!(why, cf_ledger::HeldWhy::AlreadyMoved);
    let again = QM12_AT + 600_000;
    rt.board
        .ledger()
        .refusal_record(&cf_ledger::Refusal {
            member_id: fe2b.id,
            task_id: Some(task.id),
            kind: cf_ledger::RefusalKind::Usage,
            heading: QM12_HEADING.to_owned(),
            at_ms: again,
            provider_reset_ms: None,
            coverage: cf_ledger::RefusalCoverage::Held(why),
            to_member_id: None,
            told: false,
            stage_id: None,
        })
        .unwrap();

    let case = "backup refused too";
    let board = qm12_board(&rt, &p);
    let held = json!({"state": "held", "why": {"reason": "alreadyMoved"}});
    // Primary and backup are one slot, and the task in it is held: both wait for it to be
    // recovered, not for it to finish.
    let after_held = json!({"kind": "afterHeld", "task": t});
    let origin = qm12_limit(qm12_member(&board, "fe2"), case);
    for (key, want) in [
        ("atMs", Some(json!(QM12_AT))),
        ("coverage", Some(json!({"state": "moved", "to": "fe2-b"}))),
        ("next", Some(after_held.clone())),
    ] {
        qm12_eq(origin, key, want, case);
    }
    let backup = qm12_limit(qm12_member(&board, "fe2-b"), case);
    for (key, want) in [
        ("kind", Some(json!("usage"))),
        ("task", Some(json!(t))),
        ("atMs", Some(json!(again))),
        ("providerResetMs", None),
        ("coverage", Some(held.clone())),
        ("next", Some(after_held)),
    ] {
        qm12_eq(backup, key, want, case);
    }
    let shown = qm12_task(&rt, &board, task.id);
    qm12_eq(&shown, "assignee", Some(json!("fe2-b")), case);
    // Its assignee's own refusal first.
    let refusal = qm12_refusal(&shown, case);
    for (key, want) in [("member", json!("fe2-b")), ("atMs", json!(again)), ("coverage", held)] {
        qm12_eq(refusal, key, Some(want), case);
    }
}

#[tokio::test]
async fn qm12_a34_held_and_blocked_keep_target_and_assignee_apart_wire_injected() {
    use serde_json::json;
    let tmp = tempfile::tempdir().unwrap();
    let (rt, p) = qm12_project(tmp.path(), &[("w3", false), ("fe4", true)]);
    let ledger = rt.board.ledger();
    let (w3, fe4, fe4b) = (qm12_named(&rt, &p, "w3"), qm12_named(&rt, &p, "fe4"), qm12_named(&rt, &p, "fe4-b"));
    let held = rt.board.task_new_given(&Caller::Person, &p, "Hold", "Held.", "w3").unwrap();
    let blocked = rt.board.task_new_given(&Caller::Person, &p, "Block", "Blocked.", "fe4").unwrap();
    let (h, b) = (cf_proto::board::task_label(held.id), cf_proto::board::task_label(blocked.id));
    // No backup: the engine says why the task stays, and the held fact is written with it.
    let why = rt.board.refusal_reserve(&w3).unwrap().unwrap_err();
    assert_eq!(why, cf_ledger::HeldWhy::NoBackup);
    ledger
        .refusal_record(&cf_ledger::Refusal {
            member_id: w3.id,
            task_id: Some(held.id),
            kind: cf_ledger::RefusalKind::Usage,
            heading: QM12_HEADING.to_owned(),
            at_ms: QM12_AT,
            provider_reset_ms: Some(QM12_RESET),
            coverage: cf_ledger::RefusalCoverage::Held(why),
            to_member_id: None,
            told: false,
            stage_id: None,
        })
        .unwrap();
    // A move staged to the backup whose stop is not confirmed: that outcome is injected.
    let (_, stage) = qm12_stage(&rt, &fe4, &fe4b, blocked.id);
    ledger.pending_handoff_finish(blocked.id, stage, cf_ledger::HandoffOutcome::Blocked, None, QM12_AT).unwrap();

    let board = qm12_board(&rt, &p);
    let case = "held";
    let coverage = json!({"state": "held", "why": {"reason": "noBackup"}});
    let limit = qm12_limit(qm12_member(&board, "w3"), case);
    for (key, want) in [
        ("kind", Some(json!("usage"))),
        ("task", Some(json!(h))),
        ("providerResetMs", Some(json!(QM12_RESET))),
        ("coverage", Some(coverage.clone())),
        ("next", Some(json!({"kind": "afterHeld", "task": h}))),
    ] {
        qm12_eq(limit, key, want, case);
    }
    let shown = qm12_task(&rt, &board, held.id);
    qm12_eq(&shown, "assignee", Some(json!("w3")), case);
    let refusal = qm12_refusal(&shown, case);
    for (key, want) in [("member", json!("w3")), ("coverage", coverage)] {
        qm12_eq(refusal, key, Some(want), case);
    }

    let case = "blocked stop";
    // The target is the backup; the assignee is still the primary.
    let coverage = json!({"state": "blocked", "to": "fe4-b"});
    let limit = qm12_limit(qm12_member(&board, "fe4"), case);
    for (key, want) in [
        ("task", Some(json!(b))),
        ("coverage", Some(coverage.clone())),
        ("next", Some(json!({"kind": "afterHeld", "task": b}))),
    ] {
        qm12_eq(limit, key, want, case);
    }
    qm12_no_limit(qm12_member(&board, "fe4-b"), case);
    let shown = qm12_task(&rt, &board, blocked.id);
    qm12_eq(&shown, "assignee", Some(json!("fe4")), case);
    let refusal = qm12_refusal(&shown, case);
    for (key, want) in [("member", json!("fe4")), ("coverage", coverage)] {
        qm12_eq(refusal, key, Some(want), case);
    }
}

#[tokio::test]
async fn qm12_a34_lead_swapped_and_live_rate_wire_injected() {
    use serde_json::json;
    let tmp = tempfile::tempdir().unwrap();
    let (rt, p) = qm12_project(tmp.path(), &[("lead1", true), ("w5", false)]);
    let (lead, lead_b, w5) = (qm12_named(&rt, &p, "lead1"), qm12_named(&rt, &p, "lead1-b"), qm12_named(&rt, &p, "w5"));
    // The Lead's exchange is committed: its refused runs sit on its backup's row.
    rt.board
        .ledger()
        .refusal_record(&cf_ledger::Refusal {
            member_id: lead.id,
            task_id: None,
            kind: cf_ledger::RefusalKind::Usage,
            heading: QM12_HEADING.to_owned(),
            at_ms: QM12_AT,
            provider_reset_ms: Some(QM12_RESET),
            coverage: cf_ledger::RefusalCoverage::Swapped,
            to_member_id: Some(lead_b.id),
            told: false,
            stage_id: None,
        })
        .unwrap();
    // A worker's live rate error, as the host marks it on its task's terminal.
    let key = routed_task_on(&rt, &p, &w5);
    {
        let mut slots = rt.slots();
        let slot = slots.entry(key).or_default();
        let telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
        slot.live = Some(dummy_live_pane("qm12-w5", "rg-qm12-w5", telling));
        slot.rate_limited = true;
    }

    let board = qm12_board(&rt, &p);
    let case = "lead swapped";
    let limit = qm12_limit(qm12_member(&board, "lead1"), case);
    // A standing seat's refusal names no task.
    for (key, want) in [
        ("kind", Some(json!("usage"))),
        ("task", None),
        ("coverage", Some(json!({"state": "swapped", "runsOn": "lead1-b"}))),
    ] {
        qm12_eq(limit, key, want, case);
    }
    qm12_no_limit(qm12_member(&board, "lead1-b"), case);

    let case = "live rate";
    let t = cf_proto::board::task_label(key.task.unwrap());
    let limit = qm12_limit(qm12_member(&board, "w5"), case);
    // A rate error has no coverage words.
    for (key, want) in [("kind", Some(json!("rate"))), ("task", Some(json!(t))), ("coverage", None)] {
        qm12_eq(limit, key, want, case);
    }
    qm12_no_refusal(&qm12_task(&rt, &board, key.task.unwrap()), case);
}

/// One task's move as a `use-backup` reply is expected to carry it (`QM-07`).
fn qm07_move(
    task: i64,
    to: &str,
    assignee: &str,
    outcome: cf_proto::MoveOutcome,
    why: Option<&str>,
) -> cf_proto::MoveView {
    cf_proto::MoveView {
        task: cf_proto::board::task_label(task),
        to: to.to_owned(),
        assignee: assignee.to_owned(),
        outcome,
        why: why.map(str::to_owned),
    }
}

/// The moves of a `use-backup` reply, and whom the reply is of.
fn qm07_moves(reply: BoardReply, name: &str) -> Vec<cf_proto::MoveView> {
    match reply {
        BoardReply::MemberSwitched { member, moves, .. } => {
            assert_eq!(member.name, name);
            moves
        }
        reply => panic!("{reply:?}"),
    }
}

/// `QM-07`, `QM-A19`: the person's `use-backup` replies with each task as the host left it: the
/// backup it was asked to go to, and apart from it whoever the ledger says holds it once every
/// move is made. Waiting for its terminal's turn, or not eligible, the worker still holds it;
/// committed, its backup does, and a second task the now busy backup cannot take stays.
#[tokio::test]
async fn a_use_backup_reply_keeps_each_target_apart_from_the_assignee_read_back() {
    use cf_proto::MoveOutcome::{AfterTurn, Moved, NotEligible};
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let pair = |name: &str| {
        let worker = member_on(&rt, &p, name, MemberRole::Worker, "mock", None, None);
        let backup = member_on(&rt, &p, &format!("{name}-b"), MemberRole::Worker, "mock", None, Some(worker.id));
        (worker, backup)
    };
    let use_backup = |name: &str, now: bool| {
        let call = BoardCall::MemberToBackup { name: name.to_owned(), now };
        qm07_moves(rt.handle(None, Some("p"), None, None, call).unwrap(), name)
    };
    let held_by = |key: PaneKey| rt.board.ledger().task(key.task.unwrap()).unwrap().unwrap().assignee;
    let id = |key: PaneKey| key.task.unwrap();

    // Pending: its terminal is in a turn, so the move waits for its end.
    let (w1, _) = pair("w1");
    let waits = routed_task_on(&rt, &p, &w1);
    let mut busy = dummy_live_pane("pane-w1", "grant-w1", Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
    busy.set_command_running(true);
    rt.slots().entry(waits).or_default().live = Some(busy);
    // The run it waits for, under the grant issued for it: the request is bound to that run.
    rt.board.ledger().run_grant_issue("grant-w1", w1.id, waits.task, 1, 1).unwrap();
    assert_eq!(use_backup("w1", false), [qm07_move(id(waits), "w1-b", "w1", AfterTurn, None)]);
    assert_eq!(held_by(waits), Some(w1.id));
    assert!(rt.slots()[&waits].move_to_backup_at_rest.is_some());

    // Not eligible: its backup has work of its own. Nothing moved.
    let (w2, w2_b) = pair("w2");
    let stays = routed_task_on(&rt, &p, &w2);
    routed_task_on(&rt, &p, &w2_b);
    assert_eq!(use_backup("w2", true), [qm07_move(id(stays), "w2-b", "w2", NotEligible, None)]);
    assert_eq!(held_by(stays), Some(w2.id));

    // Both in one reply: the first is committed and its backup holds it; the second's commit
    // then finds that backup busy, and its worker holds it still (`A2-01`).
    let (w3, w3_b) = pair("w3");
    let [first, second] = [routed_task_on(&rt, &p, &w3), routed_task_on(&rt, &p, &w3)];
    assert_eq!(
        use_backup("w3", true),
        [qm07_move(id(first), "w3-b", "w3-b", Moved, None), qm07_move(id(second), "w3-b", "w3", NotEligible, None),]
    );
    assert_eq!((held_by(first), held_by(second)), (Some(w3_b.id), Some(w3.id)));
}

/// `QM-07`, `QM-A19`: the one projection each move's reply goes through. Its outcome is the
/// host's own, its target the backup asked for, and its assignee read from the ledger, never
/// taken from either: a blocked or stale move, and even one said to be moved, name the worker the
/// ledger still has. The unconfirmed stop itself is injected end to end in
/// `a_use_backup_whose_stop_is_not_confirmed_replies_blocked_with_the_worker_injected`.
#[tokio::test]
async fn each_moves_reply_reads_its_assignee_back_whatever_its_outcome() {
    use cf_proto::MoveOutcome::{Blocked, Moved, NotEligible};
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let backup = member_on(&rt, &p, "w1-b", MemberRole::Worker, "mock", None, Some(worker.id));
    let task = routed_task_on(&rt, &p, &worker).task.unwrap();
    let reply = |outcome: FailoverOutcome| rt.move_reply(task, backup.id, outcome.as_move()).unwrap();
    let why = Some("its terminal could not be confirmed stopped");
    assert_eq!(reply(FailoverOutcome::Blocked), qm07_move(task, "w1-b", "w1", Blocked, why));
    assert_eq!(reply(FailoverOutcome::NotEligible), qm07_move(task, "w1-b", "w1", NotEligible, None));
    assert_eq!(reply(FailoverOutcome::Stale), qm07_move(task, "w1-b", "w1", NotEligible, None));
    // Said to be moved while the ledger still has its worker: the assignee is the ledger's.
    assert_eq!(reply(FailoverOutcome::Moved), qm07_move(task, "w1-b", "w1", Moved, None));
    rt.board.ledger().task_set_assignee(task, Some(backup.id), NOW).unwrap();
    assert_eq!(reply(FailoverOutcome::Moved), qm07_move(task, "w1-b", "w1-b", Moved, None));
}

/// `QM-A19`: after a confirmed stop the move is committed, and only then said to be: the target
/// and the assignee read back are both the backup.
#[cfg(unix)]
#[tokio::test]
async fn a_use_backup_after_a_confirmed_stop_replies_moved_to_the_backup_observed() {
    let e = teardown::Ends::new(MemberRole::Worker);
    let reserve = member_on(&e.rt, &e.project, "reserve", MemberRole::Worker, "stand", None, Some(e.seat)).id;
    let pane = e.pane(e.key);
    let moves = qm07_moves(e.call(BoardCall::MemberToBackup { name: "seat".to_owned(), now: true }).unwrap(), "seat");
    pane.assert_ended();
    assert!(e.launches().is_empty());
    let task = e.key.task.unwrap();
    assert_eq!(moves, [qm07_move(task, "reserve", "reserve", cf_proto::MoveOutcome::Moved, None)]);
    let ledger = e.rt.board.ledger();
    assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(reserve));
    assert!(ledger.pending_handoff_get(task).unwrap().is_none());
}

/// `QM-07`: a Lead's `use-backup` swaps its runs and moves no task, now or after its turn.
#[cfg(unix)]
#[tokio::test]
async fn a_leads_use_backup_replies_with_no_moves_observed() {
    for now in [false, true] {
        let e = teardown::Ends::new(MemberRole::Lead);
        member_on(&e.rt, &e.project, "reserve", MemberRole::Lead, "stand", Some("reserve-model"), Some(e.seat));
        let pane = e.pane(e.key);
        let moves = qm07_moves(e.call(BoardCall::MemberToBackup { name: "seat".to_owned(), now }).unwrap(), "seat");
        assert!(moves.is_empty(), "{now}: {moves:?}");
        if now {
            pane.assert_ended();
            assert_eq!(e.member().model.as_deref(), Some("reserve-model"));
        } else {
            pane.assert_runs();
            assert_eq!(e.member().model, None);
            assert!(e.rt.board.ledger().switch_of(e.seat).unwrap().is_some());
        }
    }
}

/// `QM-05`, `QM-A19`: the injected counterpart of `..._moved_to_the_backup_observed`. The worker's
/// child is ended and reaped for real, and that run's end alone is reported as not confirmed.
/// Nothing is moved: the reply is blocked, with the backup asked for and the worker the ledger
/// still has. Its task and its unread stay its own, and later delivery passes start and commit
/// nothing.
#[cfg(unix)]
#[tokio::test]
async fn a_use_backup_whose_stop_is_not_confirmed_replies_blocked_with_the_worker_injected() {
    let e = teardown::Ends::new(MemberRole::Worker);
    let reserve = member_on(&e.rt, &e.project, "reserve", MemberRole::Worker, "stand", None, Some(e.seat)).id;
    let task = e.key.task.unwrap();
    let unread = e.queue(e.key, "Pending.");
    let pane = e.pane(e.key);
    teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
    let moves = qm07_moves(e.call(BoardCall::MemberToBackup { name: "seat".to_owned(), now: true }).unwrap(), "seat");
    pane.assert_ended();
    let taken = e.rt.unconfirmed_ends.lock().unwrap().is_empty();
    let why = Some("its terminal could not be confirmed stopped");
    let blocked = qm07_move(task, "reserve", "seat", cf_proto::MoveOutcome::Blocked, why);
    assert_eq!(moves, [blocked], "injected end taken: {taken}");
    let ledger = e.rt.board.ledger();
    for passed in [false, true] {
        if passed {
            e.passes();
        }
        assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat), "after passes: {passed}");
        assert!(ledger.open_tasks_of(reserve).unwrap().is_empty(), "after passes: {passed}");
        assert!(ledger.unread_for_member(e.seat).unwrap().iter().any(|m| m.id == unread), "after passes: {passed}");
        assert!(e.launches().is_empty(), "after passes: {passed}");
    }
}

// Firing a Lead over the host (`LFG-02`): refused while it, or its backup, holds work, with its
// grants and terminals untouched; by the person alone; no handover for anyone; and once free, it
// and its backup leave, their grants revoked and their terminals ended.

/// What an old app's `handover_to`, or `--handover`, is told, for every role.
const NO_HANDOVER: &str = "handover on removal (--handover) is no longer supported: use Switch to change a Lead's \
                           model or harness, or Vacation to drain a Lead before firing it";

/// A Chief, `lead1` with its backup `lead1-backup`, `lead2`, a worker `w1` (stopped, so that
/// nothing given to it starts a terminal) and a Counsel: each at work in a terminal of its own,
/// with its run grant `rg-<name>`.
fn lead_fire_scene(tmp: &Path) -> (Arc<BoardRuntime>, cf_ledger::Project, Vec<cf_ledger::Member>) {
    let rt = make_runtime(tmp, Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp, "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let lead1 = member_on(&rt, &p, "lead1", MemberRole::Lead, "mock", None, None);
    let backup = member_on(&rt, &p, "lead1-backup", MemberRole::Lead, "mock", None, Some(lead1.id));
    let lead2 = member_on(&rt, &p, "lead2", MemberRole::Lead, "mock", None, None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let counsel = member_on(&rt, &p, "counsel", MemberRole::Counsel, "mock", None, None);
    rt.board.ledger().member_set_stopped(w1.id, true).unwrap();
    let team = vec![chief, lead1, backup, lead2, w1, counsel];
    for member in &team {
        read_once(&rt, &p, member, &format!("rg-{}", member.name));
    }
    (rt, p, team)
}

/// Whether `member`'s terminal runs, its grant good: the two always go together here.
fn at_work(rt: &BoardRuntime, member: &cf_ledger::Member) -> bool {
    let running = rt.slots().get(&PaneKey::own(member.id)).is_some_and(|slot| slot.live.is_some());
    let grant = rt.board.ledger().run_grant_lookup(&format!("rg-{}", member.name)).unwrap().unwrap();
    assert_eq!(running, grant.revoked_at_ms.is_none(), "{}: its terminal and its grant go together", member.name);
    running
}

/// The project's tasks, members and messages: what a refused fire leaves as it was.
fn lead_fire_state(
    rt: &BoardRuntime,
    p: &cf_ledger::Project,
) -> (Vec<cf_ledger::Task>, Vec<cf_ledger::Member>, Vec<cf_ledger::Message>) {
    let ledger = rt.board.ledger();
    (ledger.tasks(p.id).unwrap(), ledger.all_members_in_project(p.id).unwrap(), ledger.messages_of(p.id).unwrap())
}

fn fire_call(name: &str, handover_to: Option<&str>) -> BoardCall {
    BoardCall::MemberRemove { name: name.to_owned(), handover_to: handover_to.map(str::to_owned) }
}

/// `pass` (the person with none) fires `name` and is refused: the refusal, with nothing on the
/// board changed and every terminal and grant of the team as it was.
fn fire_refused_over_host(
    rt: &Arc<BoardRuntime>,
    p: &cf_ledger::Project,
    team: &[cf_ledger::Member],
    pass: Option<&str>,
    call: BoardCall,
) -> BoardError {
    let before = lead_fire_state(rt, p);
    let refusal = rt.handle(pass, Some("p"), None, None, call.clone()).unwrap_err();
    assert_eq!(lead_fire_state(rt, p), before, "{call:?} from {pass:?} changes nothing");
    for member in team {
        assert!(at_work(rt, member), "{} after {call:?} from {pass:?}", member.name);
    }
    refusal
}

#[tokio::test]
async fn a_busy_lead_or_its_busy_backup_is_refused_over_the_host_with_every_grant_and_terminal_kept() {
    use cf_proto::board::task_label;
    let tmp = tempfile::tempdir().unwrap();
    let (rt, p, team) = lead_fire_scene(tmp.path());
    let (chief, lead1, backup) = (Caller::Member(team[0].clone()), Caller::Member(team[1].clone()), &team[2]);
    let refused = |name: &str| match fire_refused_over_host(&rt, &p, &team, None, fire_call(name, None)) {
        BoardError::Refused(why) => why,
        other => panic!("{name}: {other}"),
    };
    let holds = |name: &str, task: i64| {
        format!("{name} holds {} still: a Lead is fired once it holds no active or queued work", task_label(task))
    };

    // Its feature given, not read yet; then read, at work.
    let feature = rt.board.task_new_given(&chief, &p, "A", "Build A.", "lead1").unwrap();
    assert_eq!(feature.state, cf_proto::TaskState::Queued);
    assert_eq!(refused("lead1"), holds("lead1", feature.id));
    rt.board.inbox(&lead1, &p).unwrap();
    assert_eq!(rt.board.ledger().task(feature.id).unwrap().unwrap().state, cf_proto::TaskState::Working);
    assert_eq!(refused("lead1"), holds("lead1", feature.id));

    // Its backup took the feature over, and a task given under it: firing the lead, or the
    // backup alone, is refused, naming the backup.
    let task = rt.board.task_new_given(&lead1, &p, "A: the file", "Write it.", "w1").unwrap();
    let ledger = rt.board.ledger();
    ledger.task_set_assignee(feature.id, Some(backup.id), NOW).unwrap();
    ledger.task_set_given_by(task.id, Some(backup.id)).unwrap();
    for name in ["lead1", "lead1-backup"] {
        assert_eq!(refused(name), holds("lead1-backup", feature.id));
    }
    ledger.task_set_state(feature.id, cf_proto::TaskState::Finished, NOW).unwrap();
    let owns = format!(
        "lead1-backup owns {} still: a Lead is fired once its delegated tasks are finished or cancelled",
        task_label(task.id)
    );
    for name in ["lead1", "lead1-backup"] {
        assert_eq!(refused(name), owns);
    }
}

#[tokio::test]
async fn a_free_lead_is_fired_over_the_host_with_its_backup_their_grants_revoked_and_terminals_ended() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, _, team) = lead_fire_scene(tmp.path());
    let (lead1, backup) = (&team[1], &team[2]);
    let reply = rt.handle(None, Some("p"), None, None, fire_call("lead1", None)).unwrap();
    assert_eq!(
        reply,
        BoardReply::MemberRemoved {
            name: "lead1".to_owned(),
            backup: Some("lead1-backup".to_owned()),
            handed_over_to: None,
            handed_over_tasks: 0,
            handed_over_messages: 0,
        }
    );
    for gone in [lead1, backup] {
        assert!(rt.board.ledger().member(gone.id).unwrap().unwrap().left, "{}", gone.name);
        assert!(!at_work(&rt, gone), "{}", gone.name);
        assert!(!rt.slots().contains_key(&PaneKey::own(gone.id)), "{}", gone.name);
    }
    for stays in team.iter().filter(|member| ![lead1.id, backup.id].contains(&member.id)) {
        assert!(at_work(&rt, stays), "{}", stays.name);
    }
}

#[tokio::test]
async fn a_leads_own_task_racing_its_fire_over_the_host_either_blocks_the_fire_or_is_refused_as_revoked() {
    use cf_proto::board::task_label;
    let tmp = tempfile::tempdir().unwrap();
    let (rt, p, team) = lead_fire_scene(tmp.path());
    let new_task = || BoardCall::TaskNew {
        title: "Loose".to_owned(),
        brief: "Do.".to_owned(),
        assignee: Some("w1".to_owned()),
        tier: None,
        role: None,
        needs: None,
        after: None,
        for_feature: None,
        checks: None,
        blind: false,
    };
    // lead2's task lands first: its fire is refused, naming it.
    let reply = rt.handle(Some("rg-lead2"), Some("p"), None, None, new_task()).unwrap();
    let BoardReply::Task { task } = reply else { panic!("expected Task, got {reply:?}") };
    let BoardError::Refused(why) = fire_refused_over_host(&rt, &p, &team, None, fire_call("lead2", None)) else {
        panic!("lead2 is refused, not otherwise")
    };
    assert_eq!(
        why,
        format!("lead2 owns {} still: a Lead is fired once its delegated tasks are finished or cancelled", task.id)
    );
    assert_eq!(task.id, task_label(rt.board.ledger().tasks(p.id).unwrap().last().unwrap().id));

    // lead1's fire lands first: its call after is refused as from a terminal whose pass was
    // revoked, and nothing is written for it.
    rt.handle(None, Some("p"), None, None, fire_call("lead1", None)).unwrap();
    let tasks = rt.board.ledger().tasks(p.id).unwrap();
    let refused = rt.handle(Some("rg-lead1"), Some("p"), None, None, new_task()).unwrap_err();
    assert!(matches!(refused, BoardError::NotAllowed(_)), "{refused}");
    assert_eq!(rt.board.ledger().tasks(p.id).unwrap(), tasks);
}

#[tokio::test]
async fn only_the_person_fires_over_the_host_and_a_handover_is_refused_alike_for_every_role() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, p, team) = lead_fire_scene(tmp.path());
    // No member fires one, a lead itself or its peer, with a handover or without.
    for caller in &team {
        for handover in [None, Some("lead2")] {
            let grant = format!("rg-{}", caller.name);
            let refusal = fire_refused_over_host(&rt, &p, &team, Some(&grant), fire_call("lead1", handover));
            let BoardError::NotAllowed(why) = refusal else { panic!("{}: {refusal}", caller.name) };
            assert_eq!(why, "only the person may take a team member off the team", "{}", caller.name);
        }
    }
    // The person naming a handover is refused alike, whoever is fired, with the same words.
    for name in ["lead1", "lead1-backup", "lead2", "w1", "counsel", "chief"] {
        for heir in ["lead2", "chief"] {
            let refusal = fire_refused_over_host(&rt, &p, &team, None, fire_call(name, Some(heir)));
            let BoardError::Refused(why) = refusal else { panic!("{name} → {heir}: {refusal}") };
            assert_eq!(why, NO_HANDOVER, "{name} → {heir}");
        }
    }
}

/// The person's Start that finds a terminal up with nothing read in it yet finds a start still
/// under way, one the board made by itself: it is the person's from then, a new round for its
/// task, so that what comes of it is said. A terminal that has read, or one with nothing to
/// read, is left as it runs.
#[cfg(unix)]
#[tokio::test]
async fn a_start_that_finds_a_start_under_way_begins_a_new_round() {
    let e = teardown::Ends::new(MemberRole::Worker);
    let (rt, key) = (&e.rt, e.key);
    let task = key.task.unwrap();
    let ledger = rt.board.ledger();
    e.queue(key, "Do it.");
    let told = || ledger.task(task).unwrap().unwrap().told;
    // Told of once already, in the round before; and tried again by the board since.
    ledger.task_set_told(task, true).unwrap();
    let pane = e.pane(key);
    assert!(!e.live(key, |live| live.has_read));
    assert_eq!(e.start().unwrap(), None);
    assert!(!told(), "the start under way is the person's: a new round");
    pane.assert_runs();

    ledger.task_set_told(task, true).unwrap();
    e.live(key, |live| live.has_read = true);
    assert_eq!(e.start().unwrap(), None);
    assert!(told(), "a terminal that has read is left as it runs");
    pane.assert_runs();

    // One with nothing to read is no start under way either, and is written nothing.
    let e = teardown::Ends::new(MemberRole::Worker);
    let (key, ledger) = (e.key, e.rt.board.ledger());
    let task = key.task.unwrap();
    ledger.task_set_told(task, true).unwrap();
    let pane = e.pane(key);
    let waiting = e.rt.board.waiting_for(e.seat, key.task).unwrap();
    assert_eq!(e.start().unwrap(), None);
    assert!(ledger.task(task).unwrap().unwrap().told);
    assert_eq!(e.rt.board.waiting_for(e.seat, key.task).unwrap(), waiting);
    pane.assert_runs();
}

/// `T-1907` / `T-1903`: `end_what_is_held_no_more` fetches open task IDs once per member for the
/// first pass, keeps 8 concurrent slots intact unless closed or reassigned, honors the under-turn
/// lock/recheck, and leaves every pane untouched on SQL error.
#[tokio::test]
async fn end_what_is_held_no_more_handles_eight_slots_reassignment_recheck_and_sql_error() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None, None);
    let ledger = rt.board.ledger();

    let insert_live = |key: PaneKey, tag: &str| {
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 300 }, 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        rt.slots().insert(
            key,
            TerminalSlot {
                live: Some(dummy_live_pane(&format!("p-{tag}"), &format!("rg-{tag}"), telling)),
                ..Default::default()
            },
        );
    };

    // 1. 8 concurrent open task slots on w1.
    let mut keys = Vec::new();
    for i in 0..8 {
        let key = routed_task_on(&rt, &p, &w1);
        insert_live(key, &format!("w1-{i}"));
        keys.push(key);
    }
    // All 8 still open -> nothing ended.
    rt.end_what_is_held_no_more();
    assert_eq!(keys.iter().filter(|k| rt.slots().contains_key(k)).count(), 8);

    // Finish slot 3 only -> only slot 3 is ended & forgotten; 7 remain.
    ledger.task_set_state(keys[3].task.unwrap(), cf_proto::TaskState::Finished, 20_000).unwrap();
    rt.end_what_is_held_no_more();
    assert!(!rt.slots().contains_key(&keys[3]));
    for (i, key) in keys.iter().enumerate() {
        if i != 3 {
            assert!(rt.slots().contains_key(key), "slot {i} must remain open");
        }
    }

    // 2. Reassignment: move slot 1's task from w1 to w2 (both have panes).
    let moved_task = keys[1].task.unwrap();
    let w2_key = PaneKey { member: w2.id, task: Some(moved_task) };
    insert_live(w2_key, "w2-moved");
    ledger.task_set_assignee(moved_task, Some(w2.id), 21_000).unwrap();
    // While `rt.turn` is held, `turn_if_free` returns early and leaves panes untouched.
    {
        let _held = rt.turn.lock().unwrap();
        rt.end_what_is_held_no_more();
        assert!(rt.slots().contains_key(&keys[1]), "must not end while board turn is held");
        assert!(rt.slots().contains_key(&w2_key));
    }
    // Once turn is free, w1's stale slot ends while w2's active slot stays alive.
    rt.end_what_is_held_no_more();
    assert!(!rt.slots().contains_key(&keys[1]), "reassigned task must end on old assignee");
    assert!(rt.slots().contains_key(&w2_key), "reassigned task must remain on new assignee");

    // 3. SQL error leaves every live pane completely untouched.
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch("ALTER TABLE tasks RENAME TO tasks_hidden;").unwrap();
    rt.end_what_is_held_no_more();
    for (i, key) in keys.iter().enumerate() {
        if i != 1 && i != 3 {
            assert!(rt.slots().contains_key(key), "SQL error must leave w1 slot {i} untouched");
        }
    }
    assert!(rt.slots().contains_key(&w2_key), "SQL error must leave w2 slot untouched");
    sql.execute_batch("ALTER TABLE tasks_hidden RENAME TO tasks;").unwrap();
    drop(sql);

    // After DB recovers, cancelling slot 5 ends only slot 5.
    ledger.task_set_state(keys[5].task.unwrap(), cf_proto::TaskState::Cancelled, 22_000).unwrap();
    rt.end_what_is_held_no_more();
    assert!(!rt.slots().contains_key(&keys[5]));
    assert!(rt.slots().contains_key(&keys[0]));
    assert!(rt.slots().contains_key(&w2_key));
}

/// `T-1907` / `T-1903`: `member_view` builds each terminal queue once and reuses both count and
/// next-unread head across empty standing seats, Lead backups, withheld/stale exclusions, and
/// multi-task worker partitions.
#[tokio::test]
async fn member_view_reuses_queue_across_empty_standing_lead_backup_and_partitioned_worker() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "mock", None, None);
    let lead_backup = rt
        .board
        .ledger()
        .member_add(
            &cf_ledger::NewMember {
                project_id: p.id,
                name: "lead1-backup",
                role: MemberRole::Lead,
                tier: None,
                harness: "mock",
                model: None,
                effort: None,
                model_name: None,
                args: &[],
                pass: "pass-l1b",
                roles: &[MemberRole::Lead],
                backup_of: Some(lead.id),
            },
            10_000,
        )
        .unwrap();
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let ledger = rt.board.ledger();

    // Empty standing seats and Lead backup (empty `keys_of`) report unread == 0.
    assert_eq!(rt.member_view(&chief, Viewer::Person).unwrap().unread, 0);
    assert_eq!(rt.member_view(&lead, Viewer::Person).unwrap().unread, 0);
    assert_eq!(rt.member_view(&lead_backup, Viewer::Person).unwrap().unread, 0);

    // Closed task with stale unread message + 2 open tasks with partitioned messages + withheld draft.
    let closed = routed_task_on(&rt, &p, &w1);
    ledger.task_set_state(closed.task.unwrap(), cf_proto::TaskState::Finished, 11_000).unwrap();
    let k1 = routed_task_on(&rt, &p, &w1);
    let k2 = routed_task_on(&rt, &p, &w1);
    let add = |task_id: Option<i64>, from: Party, kind: cf_proto::MessageKind, body: &str, ts: u64| {
        ledger
            .message_add(
                &cf_ledger::NewMessage {
                    project_id: p.id,
                    to: Party::Member(w1.id),
                    from,
                    task_id,
                    kind,
                    body,
                    reply_to: None,
                    subject_member_id: None,
                },
                ts,
            )
            .unwrap()
    };
    let _stale_closed = add(closed.task, Party::Member(chief.id), cf_proto::MessageKind::Note, "stale closed", 12_000);
    let _unscoped = add(None, Party::Person, cf_proto::MessageKind::Note, "unscoped for oldest", 12_001);
    let k1_task_msg = add(k1.task, Party::Board, cf_proto::MessageKind::Task, "task k1", 12_002);
    let k2_note = add(k2.task, Party::Member(chief.id), cf_proto::MessageKind::Note, "for k2", 12_003);
    let k2_task_msg = add(k2.task, Party::Board, cf_proto::MessageKind::Task, "task k2", 12_004);
    let withheld = add(k2.task, Party::Member(chief.id), cf_proto::MessageKind::Note, "withheld", 12_005);
    ledger.message_set_withheld(withheld.id, Some(cf_proto::Withheld::Pending)).unwrap();

    // k1 has its Task message + unscoped (2, Task precedes Person);
    // k2 has its Task message + k2_note (2, Task precedes Note); total == 4.
    let view = rt.member_view(&w1, Viewer::Person).unwrap();
    assert_eq!(view.unread, 4);
    assert_eq!(rt.board.unread_queue_summary(w1.id, k1.task).unwrap(), (2, Some(k1_task_msg.id)));
    assert_eq!(rt.board.unread_queue_summary(w1.id, k2.task).unwrap(), (2, Some(k2_task_msg.id)));
    assert_ne!(rt.next_unread(k2), Some(k2_note.id));
}
