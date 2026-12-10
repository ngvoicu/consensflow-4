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
async fn a2_03_post_creation_coordinator_own_hands_auto_start_and_brief_revision_notice() {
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

    // Simulate Chief already conversing (`has_read = true`, `own_hands = false` so role_brief lists roles).
    rt.board.ledger().member_set_own_hands(chief.id, false).unwrap();
    let initial_brief = text::role_brief("chief", MemberRole::Chief, false, &rt.roles_held(1), text::Channel::Cli);
    let mut live = dummy_live_pane("p-chief", "rg-chief", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    live.has_read = true;
    live.brief_revision = fnv1a_64(initial_brief.as_bytes());
    live.roster_revision = rt.roster_revision(1);
    rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });

    // Also hire lead1, holding a feature and actively conversing, to verify BOTH Chief and Leads get
    // notified once (an idle lead is not woken: `idle_leads_are_not_woken_for_a_team_change`).
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::MemberAdd {
            name: "lead1".into(),
            role: MemberRole::Lead,
            tier: None,
            harness: "mock".into(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            own_hands: Some(false),
        },
    )
    .unwrap();
    let lead = rt.board.ledger().member_by_name(1, "lead1").unwrap().unwrap();
    let feature = rt.board.ledger().task_add(1, "F1", "Ship it.", 1).unwrap();
    rt.board.ledger().task_set_assignee(feature.id, Some(lead.id), 1).unwrap();
    rt.board.ledger().task_set_state(feature.id, cf_proto::TaskState::Working, 1).unwrap();
    let lead_brief = text::role_brief("lead1", MemberRole::Lead, false, &rt.roles_held(1), text::Channel::Cli);
    let mut lead_live = dummy_live_pane("p-lead1", "rg-lead1", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    lead_live.has_read = true;
    lead_live.brief_revision = fnv1a_64(lead_brief.as_bytes());
    lead_live.roster_revision = rt.roster_revision(1);
    rt.slots().insert(PaneKey::own(lead.id), TerminalSlot { live: Some(lead_live), ..Default::default() });

    // A burst of team edits does NOT interrupt Chief or Lead mid-edit.
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::MemberAdd {
            name: "r1".into(),
            role: MemberRole::Reviewer,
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
        Some("p"),
        None,
        None,
        BoardCall::MemberAdd {
            name: "r2".into(),
            role: MemberRole::Reviewer,
            tier: Some(Tier::Complex),
            harness: "mock".into(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            own_hands: None,
        },
    )
    .unwrap();
    rt.handle(None, Some("p"), None, None, BoardCall::MemberTier { name: "r1".into(), tier: Tier::Light }).unwrap();
    // Nothing written yet before close/debounce!
    assert!(rt.board.ledger().unread_for_member(chief.id).unwrap().is_empty());
    assert!(rt.board.ledger().unread_for_member(lead.id).unwrap().is_empty());

    // Closing Project settings (`TeamNotify`) sends ONE coalesced notice to BOTH Chief and Lead.
    let reply = rt.handle(None, Some("p"), None, None, BoardCall::TeamNotify).unwrap();
    assert!(matches!(reply, BoardReply::TeamNotified { ref notified } if notified.len() == 2), "{reply:?}");
    let chief_unread = rt.board.ledger().unread_for_member(chief.id).unwrap();
    let lead_unread = rt.board.ledger().unread_for_member(lead.id).unwrap();
    assert_eq!(chief_unread.len(), 1, "{chief_unread:?}");
    assert_eq!(lead_unread.len(), 1, "{lead_unread:?}");
    assert!(chief_unread[0].body.contains("The team changed on this board"), "{}", chief_unread[0].body);
    assert_eq!(chief_unread[0].body, text::TEAM_CHANGED_ROLES_NOTE);

    // A follow-up edit while the previous team-change note is still unread never stacks duplicates.
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::MemberAdd {
            name: "t1".into(),
            role: MemberRole::Tester,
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
    // Debounce registers an exact wakeup deadline, and flushing while unread never stacks duplicates.
    let now_before = rt.uptime_ms();
    assert!(rt.next_delivery_deadline(now_before, Instant::now()).is_some());
    rt.flush_due_team_notices_at(now_before.saturating_add_ms(TEAM_CHANGE_DEBOUNCE_MS + 1));
    assert_eq!(rt.board.ledger().unread_for_member(chief.id).unwrap().len(), 1);
    assert_eq!(rt.board.ledger().unread_for_member(lead.id).unwrap().len(), 1);

    // Reverting a change before the debounce elapses produces zero notices even after reading inbox.
    let _ = rt.board.inbox(&Caller::Member(chief.clone()), &rt.board.ledger().project(1).unwrap().unwrap()).unwrap();
    let _ = rt.board.inbox(&Caller::Member(lead.clone()), &rt.board.ledger().project(1).unwrap().unwrap()).unwrap();
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::MemberAdd {
            name: "tmp".into(),
            role: MemberRole::Advisor,
            tier: Some(Tier::Light),
            harness: "mock".into(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            own_hands: None,
        },
    )
    .unwrap();
    rt.handle(None, Some("p"), None, None, BoardCall::MemberRemove { name: "tmp".into(), handover_to: None }).unwrap();
    rt.handle(None, Some("p"), None, None, BoardCall::TeamNotify).unwrap();
    assert!(rt.board.ledger().unread_for_member(chief.id).unwrap().is_empty());
    assert!(rt.board.ledger().unread_for_member(lead.id).unwrap().is_empty());

    // After reading, a non-role roster change (tier move) notifies once via debounce timer alone.
    rt.handle(None, Some("p"), None, None, BoardCall::MemberTier { name: "t1".into(), tier: Tier::Complex }).unwrap();
    rt.flush_due_team_notices();
    assert!(rt.board.ledger().unread_for_member(chief.id).unwrap().is_empty());
    let after_tier = rt.uptime_ms();
    rt.flush_due_team_notices_at(after_tier.saturating_add_ms(TEAM_CHANGE_DEBOUNCE_MS + 1));
    assert_eq!(rt.board.ledger().unread_for_member(chief.id).unwrap().len(), 1);
    assert_eq!(rt.board.ledger().unread_for_member(lead.id).unwrap().len(), 1);
    assert!(rt.board.ledger().unread_for_member(chief.id).unwrap()[0].body.contains("look at the board"));
}

/// An idle lead (no feature in hand or sent back) is not woken for a team change, even having
/// read: where its brief changed, it is briefed again with its next read. A lead holding a
/// feature or one sent back to it, and the Chief, are told as before.
#[tokio::test]
async fn idle_leads_are_not_woken_for_a_team_change() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let idle = member_on(&rt, &p, "lead1", MemberRole::Lead, "mock", None, None);
    let busy = member_on(&rt, &p, "lead2", MemberRole::Lead, "mock", None, None);
    let sent_back = member_on(&rt, &p, "lead3", MemberRole::Lead, "mock", None, None);
    for (lead, state) in [(&busy, cf_proto::TaskState::Working), (&sent_back, cf_proto::TaskState::Reopened)] {
        let feature = rt.board.ledger().task_add(p.id, "F", "Ship it.", 2).unwrap();
        rt.board.ledger().task_set_assignee(feature.id, Some(lead.id), 2).unwrap();
        rt.board.ledger().task_set_state(feature.id, state, 2).unwrap();
    }
    for m in [&chief, &idle, &busy, &sent_back] {
        let brief = text::role_brief(&m.name, m.role, false, &rt.roles_held(p.id), text::Channel::Cli);
        let telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        let mut live = dummy_live_pane(&format!("pane-{}", m.name), &format!("rg-{}", m.name), telling);
        live.has_read = true;
        live.brief_revision = fnv1a_64(brief.as_bytes());
        live.roster_revision = rt.roster_revision(p.id);
        rt.slots().insert(PaneKey::own(m.id), TerminalSlot { live: Some(live), ..Default::default() });
    }
    let briefed = |m: &cf_ledger::Member| rt.slots()[&PaneKey::own(m.id)].live.as_ref().unwrap().briefed;

    // A new role changes every coordinator's brief: the idle lead is not told, only briefed again.
    member_on(&rt, &p, "r1", MemberRole::Reviewer, "mock", None, None);
    let mut notified = rt.flush_team_notice(&p);
    notified.sort();
    assert_eq!(notified, ["chief", "lead2", "lead3"]);
    assert!(rt.board.ledger().unread_for_member(idle.id).unwrap().is_empty());
    assert!(!briefed(&idle));
    for m in [&chief, &busy, &sent_back] {
        let unread = rt.board.ledger().unread_for_member(m.id).unwrap();
        assert_eq!(unread.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), [text::TEAM_CHANGED_ROLES_NOTE]);
        assert!(briefed(m));
    }

    // A roster change alone leaves the idle lead's brief as it was: still briefed, still not told.
    rt.slots().get_mut(&PaneKey::own(idle.id)).and_then(|s| s.live.as_mut()).unwrap().briefed = true;
    member_on(&rt, &p, "r2", MemberRole::Reviewer, "mock", None, None);
    rt.flush_team_notice(&p);
    assert!(rt.board.ledger().unread_for_member(idle.id).unwrap().is_empty());
    assert!(briefed(&idle));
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
