//! Fast unit tests for `BoardRuntime` using in-memory `Ledger`, mock `Harness`, and `ManualClock`
//! (`ARCH-23`).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_base::time::ManualClock;
use cf_engine::{Step, Telling, Way};
use cf_harness::{DeliveryDoor, Flag, Harness, LaunchSpec, MemberLaunch, Named, StatusSource};
use cf_ledger::Ledger;
use cf_proto::{BoardCall, BoardReply, MemberRole, ProgramState, Tier};

use super::*;

fn noop_program() -> String {
    if cfg!(windows) {
        Env::from_process().text("COMSPEC").unwrap_or(r"C:\Windows\System32\cmd.exe").to_owned()
    } else {
        "/usr/bin/true".to_owned()
    }
}

fn noop_args() -> Vec<String> {
    if cfg!(windows) {
        vec!["/C".to_owned(), "exit".to_owned(), "0".to_owned()]
    } else {
        Vec::new()
    }
}

struct MockHarness(&'static str);

impl Harness for MockHarness {
    fn id(&self) -> &'static str {
        self.0
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, _member: &MemberLaunch<'_>) -> LaunchSpec {
        LaunchSpec {
            program: noop_program(),
            args: noop_args(),
            env: Vec::new(),
            files: Vec::new(),
            door: DeliveryDoor::TypedLine { enter_after_ms: 250 },
            status: StatusSource { settle_ms: 400 },
            briefed: true,
            conversation: Named::NotKept,
        }
    }
}

fn make_runtime(tmp: &Path, clock: Arc<ManualClock>) -> Arc<BoardRuntime> {
    // Claude Code's own adapter too, for what it says of itself (it asks about folder trust).
    make_runtime_with(tmp, clock, vec![Arc::new(MockHarness("mock")), Arc::new(cf_harness::Claude)])
}

pub(super) fn make_runtime_with(
    tmp: &Path,
    clock: Arc<ManualClock>,
    harnesses: Vec<Arc<dyn Harness>>,
) -> Arc<BoardRuntime> {
    let cfg = BoardConfig {
        ledger_path: tmp.join("unused.sqlite3"),
        launches_root: tmp.join("launches"),
        cf4: PathBuf::from("/usr/bin/true"),
        env: Env::from_pairs([("HOME", tmp.as_os_str().to_os_string())]),
        harnesses,
        leftovers: Leftovers::End,
        #[cfg(feature = "fault-inject")]
        crash_at: None,
    };
    BoardRuntime::open_with(
        Ledger::in_memory().unwrap(),
        clock,
        cfg,
        &tmp.join("host.sock"),
        Arc::new(PaneRegistry::new()),
        tokio::runtime::Handle::current(),
    )
    .unwrap()
}

fn dummy_live_pane(pane_id: &str, grant: &str, telling: Telling) -> LivePane {
    LivePane {
        pane_id: pane_id.to_owned(),
        grant: grant.to_owned(),
        door: DeliveryDoor::TypedLine { enter_after_ms: 250 },
        telling,
        command_running: false,
        refusal_check: false,
        refusal_seq: 0,
        error_check: false,
        error_seq: 0,
        briefed: true,
        brief_revision: 0,
        roster_revision: 0,
        has_read: false,
        healthy_turns: 0,
        had_person_input: false,
        started_on: ("mock".to_owned(), RunsOn { model: None, model_name: None, effort: None, args: Vec::new() }),
        supports_mcp: false,
        said_with_its_report: false,
        last_seen_reply: None,
        read_this_turn: None,
        took_up: None,
        to_keep: None,
        named_by_the_agent: None,
        named_by_its_record: None,
        launched_at_ms: 0,
        launch_dir: PathBuf::new(),
        turn_began_ms: None,
        left: None,
        ended_at_start: Vec::new(),
        cut_turn_at_start: None,
        others_at_start: Vec::new(),
        left_alone_newly: Vec::new(),
        told_trust: false,
        quota_error_until_ms: None,
        quota_recover_on_unread: false,
    }
}

#[tokio::test]
async fn notify_driven_delivery_sleeps_indefinitely_when_idle_and_computes_exact_deadlines() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let base = Instant::now();

    // Idle runtime with no live panes has NO timer deadline: run() sleeps indefinitely on Notify.
    assert_eq!(rt.next_delivery_deadline(1_000, base), None);

    // Insert a settling idle pane -> exact settle_ms deadline, then None once settled.
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 300 }, 500, 0);
    telling.status(0, Some(ProgramState::Idle));
    let key = PaneKey::own(1);
    rt.slots().insert(key, TerminalSlot { live: Some(dummy_live_pane("p1", "rg-1", telling)), ..Default::default() });
    assert_eq!(rt.next_delivery_deadline(100, base), Some(base + Duration::from_millis(400)));
    assert_eq!(rt.next_delivery_deadline(600, base), None);

    // After typing a line at 600ms, next deadline is exact enter_after_ms (600 + 300 = 900 -> +300ms).
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&key).unwrap().live.as_mut().unwrap();
        assert_eq!(live.telling.next(600, Some(1), false), Step::TypeLine { upto: 1 });
        live.telling.line_typed(600, 1);
    }
    assert_eq!(rt.next_delivery_deadline(600, base), Some(base + Duration::from_millis(300)));

    // After person keys at 700ms, Enter at 900ms (+200ms) is earlier than PERSON_QUIET_MS (+10_000ms).
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&key).unwrap().live.as_mut().unwrap();
        live.telling.keys(700, b"x");
    }
    assert_eq!(rt.next_delivery_deadline(700, base), Some(base + Duration::from_millis(200)));
    // Past enter_after_ms (at 950ms), only PERSON_QUIET_MS (700 + 10_000 = 10_700 -> +9750ms) remains.
    assert_eq!(rt.next_delivery_deadline(950, base), Some(base + Duration::from_millis(9_750)));
}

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
    let refused = Refused::of(&refusal, 10_000);
    assert!(refused.reason.contains("unavailable or moved"), "{}", refused.reason);
    let until = Refused::cooldown_until(&refusal, 10_000);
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

    // Also hire lead1 and mark it as actively conversing to verify BOTH Chief and Leads get notified once.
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
    rt.flush_due_team_notices_at(now_before + TEAM_CHANGE_DEBOUNCE_MS + 1);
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
    rt.flush_due_team_notices_at(after_tier + TEAM_CHANGE_DEBOUNCE_MS + 1);
    assert_eq!(rt.board.ledger().unread_for_member(chief.id).unwrap().len(), 1);
    assert_eq!(rt.board.ledger().unread_for_member(lead.id).unwrap().len(), 1);
    assert!(rt.board.ledger().unread_for_member(chief.id).unwrap()[0].body.contains("look at the board"));
}

#[tokio::test]
async fn a2_04_member_new_session_reuses_switch_and_preserves_history() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));

    let project_dir = tmp.path().join("a204-proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd { dir: project_dir.to_string_lossy().into_owned(), name: Some("p".into()) },
    )
    .unwrap();
    rt.handle(
        None,
        Some("p"),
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
    let chief = rt.board.ledger().member_by_name(1, "chief").unwrap().unwrap();
    rt.board.ledger().conversation_set(chief.id, None, "mock", "sess-old", 1_000).unwrap();
    // Its terminal, started as it was added, is at rest (idle seen, between turns, no command of
    // its harness's running): the new session is begun at once, as `switch_when_at_rest` would.
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&PaneKey::own(chief.id)).and_then(|slot| slot.live.as_mut()).unwrap();
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        live.telling = telling;
    }

    // `MemberNewSession` archives `sess-old` into `earlier_conversations` and clears the active pointer
    // on the same harness/model/effort (no same-runs refusal!).
    let reply = rt.handle(None, Some("p"), None, None, BoardCall::MemberNewSession { name: "chief".into() }).unwrap();
    assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{reply:?}");
    assert_eq!(rt.board.ledger().conversation_of(chief.id, None).unwrap(), None);
    let earlier = rt.board.ledger().earlier_conversations(chief.id).unwrap();
    assert_eq!(earlier.len(), 1);
    assert_eq!(earlier[0].name.as_deref(), Some("sess-old"));
    assert_eq!(earlier[0].task_id, None);
}

#[tokio::test]
async fn a2_04_after_task_launch_takes_up_archived_conversation_and_persists_it_for_chaining() {
    use std::sync::Mutex as StdMutex;

    struct RecordingHarness {
        seen: Arc<StdMutex<Vec<String>>>,
    }
    impl Harness for RecordingHarness {
        fn id(&self) -> &'static str {
            "rec"
        }
        fn flags(&self) -> &'static [Flag] {
            &[]
        }
        fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
            let tag = match member.conversation {
                Some(Conversation::TakeUp { name }) => format!("takeup:{name}"),
                Some(Conversation::New { name }) => format!("new:{name}"),
                None => "none".to_owned(),
            };
            self.seen.lock().unwrap().push(tag);
            LaunchSpec {
                program: noop_program(),
                args: noop_args(),
                env: Vec::new(),
                files: Vec::new(),
                door: DeliveryDoor::TypedLine { enter_after_ms: 250 },
                status: StatusSource { settle_ms: 400 },
                briefed: true,
                conversation: Named::AsAsked,
            }
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let seen = Arc::new(StdMutex::new(Vec::new()));
    let cfg = BoardConfig {
        ledger_path: tmp.path().join("unused.sqlite3"),
        launches_root: tmp.path().join("launches"),
        cf4: PathBuf::from("/usr/bin/true"),
        env: Env::from_pairs([("HOME", tmp.path().as_os_str().to_os_string())]),
        harnesses: vec![Arc::new(RecordingHarness { seen: Arc::clone(&seen) })],
        leftovers: Leftovers::End,
        #[cfg(feature = "fault-inject")]
        crash_at: None,
    };
    let rt = BoardRuntime::open_with(
        Ledger::in_memory().unwrap(),
        Arc::new(ManualClock::at(10_000)),
        cfg,
        &tmp.path().join("host.sock"),
        Arc::new(PaneRegistry::new()),
        tokio::runtime::Handle::current(),
    )
    .unwrap();

    let project_dir = tmp.path().join("after-proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd { dir: project_dir.to_string_lossy().into_owned(), name: Some("p".into()) },
    )
    .unwrap();
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::MemberAdd {
            name: "w1".into(),
            role: MemberRole::Worker,
            tier: Some(Tier::Standard),
            harness: "rec".into(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            own_hands: None,
        },
    )
    .unwrap();
    let w1 = rt.board.ledger().member_by_name(1, "w1").unwrap().unwrap();
    // Create T-1, record its conversation `sess-t1`, finish and accept T-1 -> archives into `earlier_conversations`.
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::TaskNew {
            title: "Round 1".into(),
            brief: "First".into(),
            assignee: Some("w1".into()),
            tier: None,
            role: None,
            needs: None,
            after: None,
        },
    )
    .unwrap();
    rt.board.ledger().conversation_set(w1.id, Some(1), "rec", "sess-t1", 10_000).unwrap();
    rt.board.task_finish(&Caller::Member(w1.clone()), Some(1), "done 1").unwrap();
    rt.board.accepted(1).unwrap();

    // Create T-2 with `--after T-1` and start its pane -> must TakeUp `sess-t1` and persist it onto T-2!
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::TaskNew {
            title: "Round 2".into(),
            brief: "Continue".into(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: Some("T-1".into()),
        },
    )
    .unwrap();
    rt.start_pane(&w1, PaneKey { member: w1.id, task: Some(2) });
    assert_eq!(seen.lock().unwrap().as_slice(), ["takeup:sess-t1"]);
    assert_eq!(
        rt.board.ledger().conversation_of(w1.id, Some(2)).unwrap(),
        Some(("rec".to_owned(), "sess-t1".to_owned())),
        "persisted onto T-2 before launch so chained --after T-2 works with zero chain walk"
    );

    // Accept T-2 -> archives `sess-t1` under task_id=2; T-3 with `--after T-2` takes up `sess-t1` in O(1)!
    rt.board.task_finish(&Caller::Member(w1.clone()), Some(2), "done 2").unwrap();
    rt.board.accepted(2).unwrap();
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::TaskNew {
            title: "Round 3".into(),
            brief: "Continue again".into(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: Some("T-2".into()),
        },
    )
    .unwrap();
    rt.start_pane(&w1, PaneKey { member: w1.id, task: Some(3) });
    assert_eq!(seen.lock().unwrap().as_slice(), ["takeup:sess-t1", "takeup:sess-t1"]);
}

#[tokio::test]
async fn a2_16_worker_history_reads_archived_and_active_tasks_with_cursor_pagination() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let project_dir = tmp.path().join("hist-proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd { dir: project_dir.to_string_lossy().into_owned(), name: Some("p".into()) },
    )
    .unwrap();
    rt.handle(
        None,
        Some("p"),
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
    let w1 = rt.board.ledger().member_by_name(1, "w1").unwrap().unwrap();
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::TaskNew {
            title: "First task".into(),
            brief: "Do first.".into(),
            assignee: Some("w1".into()),
            tier: None,
            role: None,
            needs: None,
            after: None,
        },
    )
    .unwrap();
    let t1 = rt.board.ledger().task(1).unwrap().unwrap();
    rt.board.ledger().conversation_set(w1.id, Some(t1.id), "mock", "sess-w1-t1", 100).unwrap();
    let lines = [
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Person,
            text: "Check api_key=sk-live-secret1234567890".into(),
            at_ms: Some(110),
        },
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Tool,
            text: "Read file_path: src/app.rs".into(),
            at_ms: Some(120),
        },
        cf_ledger::SaidLine { id: 0, who: cf_ledger::Sayer::Agent, text: "Done inspecting.".into(), at_ms: Some(130) },
    ];
    rt.board
        .ledger()
        .said_copy(
            &cf_ledger::SaidCopy {
                member_id: w1.id,
                harness: "mock",
                conversation: "sess-w1-t1",
                lines: Some(&lines),
                from_start: true,
                missing: None,
            },
            140,
        )
        .unwrap();
    rt.board.task_finish(&Caller::Member(w1.clone()), Some(t1.id), "all good").unwrap();
    rt.board.accepted(t1.id).unwrap();

    // Person reads Worker history with tools enabled and cursor limit = 2.
    let BoardReply::History { items, earlier, text, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::History {
                of: Some("w1".into()),
                page: None,
                find: None,
                tools: true,
                before: None,
                limit: Some(2),
            },
        )
        .unwrap()
    else {
        panic!("expected History reply");
    };
    assert!(text.contains("(T-1)"), "{text}");
    assert_eq!(items.len(), 2);
    assert!(earlier.is_some());

    // Fetch older cursor window using `before = earlier`: strictly older items, zero overlap, masked secret!
    let BoardReply::History { items: older, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::History {
                of: Some("w1".into()),
                page: None,
                find: None,
                tools: true,
                before: earlier.clone(),
                limit: Some(20),
            },
        )
        .unwrap()
    else {
        panic!("expected History reply");
    };
    assert!(!older.is_empty());
    let newer_ids: std::collections::HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert!(older.iter().all(|i| !newer_ids.contains(i.id.as_str())), "zero duplicates across cursor pages");
    let combined: Vec<_> = older.into_iter().chain(items).collect();
    assert!(combined.iter().any(|i| i.kind == cf_proto::HistoryItemKind::Tool
        && i.meta.as_ref().and_then(|m| m.tool.as_deref()) == Some("Read")));
    assert!(combined.iter().all(|i| !i.text.contains("sk-live-secret")));
}

/// Regression test for the worker queue AB-BA freeze:
/// `BoardCall::TaskNew` (with `op_id`) holds SQLite's `ledger.atomic()` lock and touches
/// `self.slots()`, while terminal OSC 7501 status reports (`reported()`) used to hold
/// `self.slots()` while calling `ledger`/`board` methods. Forces both paths to overlap
/// across hundreds of iterations and fails loudly if any lock cycle stalls beyond 10s.
#[tokio::test]
async fn a2_no_abba_deadlock_between_task_new_and_pane_status_reports() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let project_dir = tmp.path().join("abba-proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd { dir: project_dir.to_string_lossy().into_owned(), name: Some("p".into()) },
    )
    .unwrap();
    rt.handle(
        None,
        Some("p"),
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
        Some("p"),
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
        Some("p"),
        None,
        None,
        BoardCall::TaskNew {
            title: "Seed task".into(),
            brief: "Seed".into(),
            assignee: Some("w1".into()),
            tier: None,
            role: None,
            needs: None,
            after: None,
        },
    )
    .unwrap();

    let chief = rt.board.ledger().member_by_name(1, "chief").unwrap().unwrap();
    let w1 = rt.board.ledger().member_by_name(1, "w1").unwrap().unwrap();
    let worker_key = PaneKey { member: w1.id, task: Some(1) };
    let chief_key = PaneKey::own(chief.id);

    {
        let mut slots = rt.slots();
        let mut w_pane =
            dummy_live_pane("pane-w1-t1", "grant-w1-t1", Telling::new(Way::Typed { enter_after_ms: 250 }, 400, 10_000));
        w_pane.to_keep = Some((Some(1), "mock".to_owned(), "sess-w1-t1".to_owned()));
        slots.entry(worker_key).or_default().live = Some(w_pane);

        let mut c_pane =
            dummy_live_pane("pane-chief", "grant-chief", Telling::new(Way::Typed { enter_after_ms: 250 }, 400, 10_000));
        c_pane.to_keep = Some((None, "mock".to_owned(), "sess-chief".to_owned()));
        slots.entry(chief_key).or_default().live = Some(c_pane);
    }

    const ITERS: usize = 200;
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let (tx, rx) = std::sync::mpsc::channel::<&'static str>();

    let rt_a = Arc::clone(&rt);
    let b_a = Arc::clone(&barrier);
    let tx_a = tx.clone();
    let handle_a = std::thread::spawn(move || {
        b_a.wait();
        for i in 0..ITERS {
            rt_a.handle(
                None,
                Some("p"),
                None,
                Some(&format!("op-abba-{i}")),
                BoardCall::TaskNew {
                    title: format!("Concurrent task {i}"),
                    brief: "Overlap ledger.atomic() with slots()".into(),
                    assignee: Some("w1".into()),
                    tier: None,
                    role: None,
                    needs: None,
                    after: None,
                },
            )
            .unwrap();
        }
        let _ = tx_a.send("task_new");
    });

    let rt_b = Arc::clone(&rt);
    let b_b = Arc::clone(&barrier);
    let tx_b = tx;
    let handle_b = std::thread::spawn(move || {
        b_b.wait();
        for i in 0..ITERS {
            // Re-arm `to_keep` so `conversation_set` + `conversation_launched` run on every pass.
            {
                let mut slots = rt_b.slots();
                if let Some(live) = slots.get_mut(&worker_key).and_then(|s| s.live.as_mut()) {
                    live.to_keep = Some((Some(1), "mock".to_owned(), format!("sess-w1-{i}")));
                }
                if let Some(live) = slots.get_mut(&chief_key).and_then(|s| s.live.as_mut()) {
                    live.to_keep = Some((None, "mock".to_owned(), format!("sess-chief-{i}")));
                }
            }
            rt_b.reported(worker_key, "pane-w1-t1", Some((ProgramState::Idle, None)));
            rt_b.reported(worker_key, "pane-w1-t1", Some((ProgramState::Working, None)));
            rt_b.reported(worker_key, "pane-w1-t1", Some((ProgramState::Done, None)));
            rt_b.reported(chief_key, "pane-chief", Some((ProgramState::Idle, None)));
            rt_b.reported(chief_key, "pane-chief", Some((ProgramState::Working, None)));
            rt_b.reported(chief_key, "pane-chief", Some((ProgramState::Done, None)));
        }
        let _ = tx_b.send("reported");
    });

    barrier.wait();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut finished = Vec::new();
    while finished.len() < 2 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let who = rx
            .recv_timeout(remaining)
            .expect("deadlock detected: TaskNew and reported() stalled waiting on ledger/slots locks");
        finished.push(who);
    }
    handle_a.join().unwrap();
    handle_b.join().unwrap();

    let tasks = rt.board.ledger().tasks(1).unwrap();
    assert_eq!(tasks.len(), ITERS + 1, "all concurrent tasks must be recorded");
}

/// Regression test: two archived worker tasks sharing one harness session via `--after` must place
/// each task's replies ONCE under its own task heading in BOTH plain CLI text and structured
/// desktop History items (including cursor pagination and whole-second timestamps).
#[tokio::test]
async fn a2_worker_history_continued_tasks_via_after_never_duplicate_replies() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(1_700_000_001_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let project_dir = tmp.path().join("after-hist-proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd { dir: project_dir.to_string_lossy().into_owned(), name: Some("p".into()) },
    )
    .unwrap();
    rt.handle(
        None,
        Some("p"),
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
    let w1 = rt.board.ledger().member_by_name(1, "w1").unwrap().unwrap();

    // T-1 runs from 1_700_000_001_000 to 1_700_000_002_800 on `sess-shared`.
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::TaskNew {
            title: "First task".into(),
            brief: "Produce alpha".into(),
            assignee: Some("w1".into()),
            tier: None,
            role: None,
            needs: None,
            after: None,
        },
    )
    .unwrap();
    rt.board.ledger().conversation_set(w1.id, Some(1), "mock", "sess-shared", 1_700_000_001_100).unwrap();
    let t1_lines = [
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Person,
            text: "Prompt for task one".into(),
            at_ms: Some(1_700_000_001_500),
        },
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Agent,
            text: "Unique reply from T-1".into(),
            at_ms: Some(1_700_000_002_000),
        },
    ];
    rt.board
        .ledger()
        .said_copy(
            &cf_ledger::SaidCopy {
                member_id: w1.id,
                harness: "mock",
                conversation: "sess-shared",
                lines: Some(&t1_lines),
                from_start: true,
                missing: None,
            },
            1_700_000_002_100,
        )
        .unwrap();
    clock.advance(1_800); // now = 1_700_000_002_800
    rt.board.task_finish(&Caller::Member(w1.clone()), Some(1), "done one").unwrap();
    rt.board.accepted(1).unwrap();

    // T-2 continues T-1 via `--after T-1` from 1_700_000_003_400 to 1_700_000_005_000 on `sess-shared`.
    // Include a whole-second rounded timestamp (`1_700_000_003_000`, like Devin) to verify it stays in T-2!
    clock.advance(600); // now = 1_700_000_003_400
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::TaskNew {
            title: "Second task".into(),
            brief: "Produce beta".into(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: Some("T-1".into()),
        },
    )
    .unwrap();
    rt.board.ledger().conversation_set(w1.id, Some(2), "mock", "sess-shared", 1_700_000_003_400).unwrap();
    let combined_lines = [
        t1_lines[0].clone(),
        t1_lines[1].clone(),
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Person,
            text: "Prompt for task two (whole-second ts)".into(),
            at_ms: Some(1_700_000_003_000),
        },
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Agent,
            text: "Unique reply from T-2".into(),
            at_ms: Some(1_700_000_004_200),
        },
    ];
    rt.board
        .ledger()
        .said_copy(
            &cf_ledger::SaidCopy {
                member_id: w1.id,
                harness: "mock",
                conversation: "sess-shared",
                lines: Some(&combined_lines),
                from_start: true,
                missing: None,
            },
            1_700_000_004_500,
        )
        .unwrap();
    clock.advance(1_600); // now = 1_700_000_005_000
    rt.board.task_finish(&Caller::Member(w1.clone()), Some(2), "done two").unwrap();
    rt.board.accepted(2).unwrap();

    // Read full History (CLI text + desktop structured items).
    let BoardReply::History { text, items, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::History {
                of: Some("w1".into()),
                page: None,
                find: None,
                tools: false,
                before: None,
                limit: Some(100),
            },
        )
        .unwrap()
    else {
        panic!("expected History reply");
    };

    // CLI plain text: each reply appears ONCE and strictly under its own task heading.
    let (t1_block, t2_block) = text.split_once("── w1 (T-2)").unwrap_or_else(|| panic!("missing T-2 heading:\n{text}"));
    assert!(t1_block.contains("── w1 (T-1)"), "missing T-1 heading:\n{text}");
    assert_eq!(t1_block.matches("Unique reply from T-1").count(), 1, "{text}");
    assert_eq!(t1_block.matches("Unique reply from T-2").count(), 0, "T-2 reply leaked into T-1:\n{text}");
    assert_eq!(t1_block.matches("Prompt for task two").count(), 0, "T-2 whole-sec prompt leaked into T-1:\n{text}");
    assert_eq!(t2_block.matches("Unique reply from T-2").count(), 1, "{text}");
    assert_eq!(t2_block.matches("Prompt for task two").count(), 1, "{text}");
    assert_eq!(t2_block.matches("Unique reply from T-1").count(), 0, "T-1 reply leaked into T-2:\n{text}");

    // Desktop structured History: each reply appears ONCE with its owning taskId and unique item id.
    let ids: std::collections::HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids.len(), items.len(), "every structured history item must have a unique id: {items:#?}");
    let r1: Vec<_> = items.iter().filter(|i| i.text.contains("Unique reply from T-1")).collect();
    let r2: Vec<_> = items.iter().filter(|i| i.text.contains("Unique reply from T-2")).collect();
    assert_eq!(r1.len(), 1, "T-1 reply duplicated in structured items: {items:#?}");
    assert_eq!(r2.len(), 1, "T-2 reply duplicated in structured items: {items:#?}");
    assert_eq!(r1[0].meta.as_ref().and_then(|m| m.task_id.as_deref()), Some("T-1"));
    assert_eq!(r2[0].meta.as_ref().and_then(|m| m.task_id.as_deref()), Some("T-2"));

    // Cursor pagination across the two continued tasks visits every item ONCE without duplicates.
    let mut walked: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..20 {
        let BoardReply::History { items: page_items, earlier, .. } = rt
            .handle(
                None,
                Some("p"),
                None,
                None,
                BoardCall::History {
                    of: Some("w1".into()),
                    page: None,
                    find: None,
                    tools: false,
                    before: cursor,
                    limit: Some(2),
                },
            )
            .unwrap()
        else {
            panic!("expected History reply");
        };
        walked.extend(page_items.into_iter().rev().map(|i| i.id));
        if earlier.is_none() {
            break;
        }
        cursor = earlier;
    }
    walked.reverse();
    let expected: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
    assert_eq!(walked, expected, "cursor pagination across continued tasks must match full stream exactly");
}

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
    assert!(at_rest().at_rest(rt.uptime_ms()) && !settling.at_rest(rt.uptime_ms()) && in_turn.in_turn());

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
                own_hands: false,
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
                own_hands: false,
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
            },
            5,
        )
        .unwrap();
    ledger.mark_read(&[msg.id], 6).unwrap();
    ledger.turn_began(chief.id, 6).unwrap();
    ledger.turn_read(chief.id, msg.id).unwrap();

    // First reopen after CutBy::Host with an empty inbox re-queues m-<n> and clears turns_under_way.
    assert_eq!(
        lifecycle::recover_cut_turn(ledger, chief.id, None).unwrap(),
        Some(lifecycle::CutTurnRecovery::Requeued(msg.id))
    );
    assert!(ledger.message(msg.id).unwrap().unwrap().read_at_ms.is_none());
    assert!(ledger.turn_under_way(chief.id).unwrap().is_none());
    // Second reopen does not loop.
    assert_eq!(lifecycle::recover_cut_turn(ledger, chief.id, None).unwrap(), None);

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
            },
            8,
        )
        .unwrap();
    ledger.turn_began(chief.id, 7).unwrap();
    ledger.turn_read(chief.id, msg.id).unwrap();
    let notice = lifecycle::recover_cut_turn(ledger, chief.id, None).unwrap();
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
    assert_eq!(lifecycle::recover_cut_turn(ledger, chief.id, None).unwrap(), None);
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
            },
            14,
        )
        .unwrap();
    ledger.turn_began(chief.id, 13).unwrap();
    ledger.turn_read(chief.id, q.id).unwrap();
    assert_eq!(lifecycle::recover_cut_turn(ledger, chief.id, None).unwrap(), None);
    assert!(ledger.message(q.id).unwrap().unwrap().read_at_ms.is_some());

    // Switch and Person cuts are consumed without double re-queuing.
    ledger.task_set_state(task.id, cf_proto::TaskState::Done, 15).unwrap();
    for code in [cf_engine::text::CutBy::Switch.code(), cf_engine::text::CutBy::Person.code()] {
        ledger.turn_cut(chief.id, 15, Some(msg.id), code).unwrap();
        assert_eq!(lifecycle::recover_cut_turn(ledger, chief.id, None).unwrap(), None);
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
                own_hands: false,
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
            },
            5,
        )
        .unwrap();
    ledger.mark_read(&[task_msg.id], 6).unwrap();
    ledger.turn_began(worker.id, 6).unwrap();
    ledger.turn_read(worker.id, task_msg.id).unwrap();
    assert_eq!(lifecycle::recover_cut_turn(ledger, worker.id, Some(t1.id)).unwrap(), None);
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
            },
            7,
        )
        .unwrap();
    ledger.mark_read(&[msg.id], 8).unwrap();
    ledger.turn_began(worker.id, 8).unwrap();
    ledger.turn_read(worker.id, msg.id).unwrap();

    // Starting t2's pane does not steal or drop t1's cut marker.
    assert_eq!(lifecycle::recover_cut_turn(ledger, worker.id, Some(t2.id)).unwrap(), None);
    assert!(ledger.turn_under_way(worker.id).unwrap().is_some());

    // Starting t1's pane while Working with nothing unread re-queues msg and clears turns_under_way.
    assert_eq!(
        lifecycle::recover_cut_turn(ledger, worker.id, Some(t1.id)).unwrap(),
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
            },
            9,
        )
        .unwrap();
    ledger.turn_began(worker.id, 9).unwrap();
    ledger.turn_read(worker.id, msg.id).unwrap();
    assert!(matches!(
        lifecycle::recover_cut_turn(ledger, worker.id, Some(t1.id)).unwrap(),
        Some(lifecycle::CutTurnRecovery::StandingNotice { message_id, .. }) if message_id == msg.id
    ));
    assert!(ledger.message(msg.id).unwrap().unwrap().read_at_ms.is_some());
    ledger.mark_read(&[nudge.id], 10).unwrap();

    // Once Done (or Waiting), cut marker is cleared without re-queuing.
    ledger.task_set_state(t1.id, cf_proto::TaskState::Done, 10).unwrap();
    ledger.turn_began(worker.id, 10).unwrap();
    ledger.turn_read(worker.id, msg.id).unwrap();
    assert_eq!(lifecycle::recover_cut_turn(ledger, worker.id, Some(t1.id)).unwrap(), None);
    assert!(ledger.message(msg.id).unwrap().unwrap().read_at_ms.is_some());
    assert!(ledger.turn_under_way(worker.id).unwrap().is_none());
}

/// A pane whose board line waits for its Enter, due now (`enter_after_ms: 0`).
#[cfg(unix)]
fn a_line_waiting_for_enter(pane_id: &str) -> LivePane {
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
    telling.status(0, Some(ProgramState::Idle));
    assert_eq!(telling.next(0, Some(1), false), Step::TypeLine { upto: 1 });
    telling.line_typed(0, 1);
    dummy_live_pane(pane_id, "rg-1", telling)
}

/// `A11-08` (`T-123 F4`, `T-125 F-01`): the Enter is recorded in the telling before it is
/// written with `slots()` let go, so the turn it starts (OSC 7501 `working`, heard while the
/// write is under way) ends the telling cleanly and no second Enter follows; a write that
/// fails is undone (`telling.failed()`); a pane whose input gate is held is skipped.
#[cfg(unix)]
#[tokio::test]
async fn a11_08_an_enter_is_recorded_before_its_write_and_a_failed_write_is_undone() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let mut cfg = PaneConfig::new("/bin/cat", tmp.path().to_string_lossy().into_owned());
    cfg.inherit = Some(Vec::new());
    let pane_id = rt.panes.spawn(cfg).unwrap();
    let key = PaneKey::own(1);
    rt.slots().insert(key, TerminalSlot { live: Some(a_line_waiting_for_enter(&pane_id)), ..Default::default() });

    // Another writer holds the pane's input: this pass leaves the pane as it is, and tries again soon.
    {
        let gate = rt.input_owner.gate(&pane_id);
        let _held = gate.lock().unwrap();
        rt.step(key);
    }
    assert!(rt.turn_contended.swap(false, std::sync::atomic::Ordering::AcqRel));
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&key).unwrap().live.as_mut().unwrap();
        let mut untouched = live.telling.clone();
        assert_eq!(untouched.next(rt.uptime_ms(), None, false), Step::PressEnter, "nothing was written");
    }

    // The Enter goes in; the turn it starts is heard: the telling is over, and no second Enter.
    rt.step(key);
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&key).unwrap().live.as_mut().unwrap();
        live.telling.status(rt.uptime_ms(), Some(ProgramState::Working));
        assert!(live.telling.in_turn());
        live.telling.status(rt.uptime_ms(), Some(ProgramState::Idle));
        assert_eq!(live.telling.next(rt.uptime_ms() + 60_000, None, false), Step::Nothing, "no second Enter");
    }
    rt.panes.kill(&pane_id);

    // A pane that is gone takes no Enter: the exact pre-write snapshot is restored (avoiding
    // double-typing the line, exhausting `TOLD_AGAIN`, or setting `command_failed`, `T-132 #2`).
    let gone = PaneKey::own(2);
    let initial = a_line_waiting_for_enter("gone-pane").telling;
    rt.slots().insert(gone, TerminalSlot { live: Some(a_line_waiting_for_enter("gone-pane")), ..Default::default() });
    rt.step(gone);
    rt.step(gone);
    let mut slots = rt.slots();
    let live = slots.get_mut(&gone).unwrap().live.as_mut().unwrap();
    assert_eq!(live.telling, initial, "failed Enter restores exact snapshot across retries");
    assert_eq!(live.telling.next(rt.uptime_ms(), Some(1), false), Step::PressEnter, "retries Enter, not TypeLine");
}

/// `A11-06`: a rest that holds work back in line wakes delivery when it ends, measured on the
/// board's own clock (wall-clock epoch ms, never the host's monotonic `pass_now`), and the pass
/// then gives the work.
#[tokio::test]
async fn a11_06_a_rest_holding_work_back_wakes_delivery_when_it_ends_and_the_work_is_given() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    // The first pass gives whatever a rest that ended while no host ran held back.
    rt.give_after_rest();
    assert_eq!(rt.next_delivery_deadline(rt.uptime_ms(), Instant::now()), None);

    let you = Caller::Person;
    let project = rt.board.project_add(&you, "/work/rest", None).unwrap();
    let chief = rt.board.member_add(&you, &project, "chief", MemberRole::Chief, "mock", None, &[], "p-chief").unwrap();
    let lead = rt.board.member_add(&you, &project, "lead1", MemberRole::Lead, "mock", None, &[], "p-lead1").unwrap();
    rt.board.record_cooldown(lead.id, 70_000, "quota").unwrap();
    let feature = rt
        .board
        .task_new_routed_with_needs(&Caller::Member(chief), &project, "F1", "", MemberRole::Lead, None, &[])
        .unwrap();
    assert_eq!(feature.state, cf_proto::TaskState::Lined);

    // 60 s of the board's clock to wait, whatever the host's monotonic clock says.
    let before = Instant::now();
    let wake = rt.next_delivery_deadline(1_000_000_000, before).unwrap();
    assert!(wake >= before + Duration::from_secs(59) && wake <= Instant::now() + Duration::from_secs(60), "{wake:?}");
    rt.give_after_rest();
    assert_eq!(rt.board.ledger().task(feature.id).unwrap().unwrap().state, cf_proto::TaskState::Lined, "not yet");

    clock.advance(60_000);
    rt.give_after_rest();
    let given = rt.board.ledger().task(feature.id).unwrap().unwrap();
    assert_eq!((given.state, given.assignee), (cf_proto::TaskState::Queued, Some(lead.id)));
    assert_eq!(rt.next_delivery_deadline(rt.uptime_ms(), Instant::now()), None);
}

/// `A11-08`: no terminal outlives the host that started it: a grant an earlier host issued is
/// revoked when the store is opened.
#[tokio::test]
async fn a11_08_a_host_opening_the_store_revokes_every_grant_an_earlier_host_issued() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    {
        let board = Board::new(Ledger::open(&path).unwrap(), Arc::new(ManualClock::at(1_000)));
        let project = board.project_add(&Caller::Person, "/work/old", None).unwrap();
        let chief =
            board.member_add(&Caller::Person, &project, "chief", MemberRole::Chief, "mock", None, &[], "p-c").unwrap();
        board.ledger().run_grant_issue("rg-earlier-host", chief.id, None, 1, 1_000).unwrap();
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
        rt.handle(Some("rg-earlier-host"), Some("old"), None, None, BoardCall::Show),
        Err(BoardError::NotAllowed(_))
    ));
}

/// `A11-07` (`T-125 F-08`): a fresh conversation's note goes once it is shown to be well: two
/// turns that end well after it has read; and a stop says nothing of it any more.
#[tokio::test]
async fn a11_07_a_fresh_conversations_note_goes_after_two_healthy_turns() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let key = PaneKey::own(77);
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 300 }, 0, 0);
    telling.status(0, Some(ProgramState::Idle));
    rt.slots().insert(
        key,
        TerminalSlot {
            live: Some(dummy_live_pane("p-fresh", "rg-fresh", telling)),
            note: Some(NEW_CONVERSATION.to_owned()),
            ..Default::default()
        },
    );
    let turn = |rt: &Arc<BoardRuntime>| {
        rt.reported(key, "p-fresh", Some((ProgramState::Working, None)));
        rt.reported(key, "p-fresh", Some((ProgramState::Idle, None)));
    };
    let note = |rt: &Arc<BoardRuntime>| rt.slots().get(&key).unwrap().note.clone();
    // Turns before it has read prove nothing.
    turn(&rt);
    turn(&rt);
    assert_eq!(note(&rt).as_deref(), Some(NEW_CONVERSATION));
    rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap().has_read = true;
    turn(&rt);
    assert_eq!(note(&rt).as_deref(), Some(NEW_CONVERSATION), "one turn is not two");
    turn(&rt);
    assert_eq!(note(&rt), None);

    // Ended by the person, what was said of its terminal is over; not where the start on a new
    // conversation it is said for still waits.
    rt.slots().get_mut(&key).unwrap().note = Some("Kept model picked via /model: x".to_owned());
    rt.end_panes_of(77);
    assert_eq!(rt.slots().get(&key).unwrap().note, None);
    {
        let mut slots = rt.slots();
        let slot = slots.get_mut(&key).unwrap();
        slot.note = Some(NEW_CONVERSATION.to_owned());
        slot.start_as_new = true;
    }
    rt.end_panes_of(77);
    assert_eq!(rt.slots().get(&key).unwrap().note.as_deref(), Some(NEW_CONVERSATION));
}

/// Every call of an agent's carries what its harness calls its session, and agy's hook says it
/// again at each turn's first model call: once written down, the same name is not written again,
/// and when its terminal was started on it stays the launch's (`A11-17`). Another name is.
#[tokio::test]
async fn a_session_heard_again_under_the_same_name_is_not_written_again() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let project_dir = tmp.path().join("same-session");
    std::fs::create_dir_all(&project_dir).unwrap();
    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd { dir: project_dir.to_string_lossy().into_owned(), name: Some("p".into()) },
    )
    .unwrap();
    rt.handle(
        None,
        Some("p"),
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
    let chief = rt.board.ledger().member_by_name(1, "chief").unwrap().unwrap();
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, 50_000).unwrap();
    let mut live = dummy_live_pane("chief-pane", "rg-chief", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    live.named_by_the_agent = Some((None, "mock".to_owned()));
    rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });
    let heard = |session: &str| {
        rt.handle(Some("rg-chief"), Some("p"), Some(session), None, BoardCall::Show).unwrap();
        let ledger = rt.board.ledger();
        (
            ledger.conversation_of(chief.id, None).unwrap(),
            ledger.conversation_launched_on(chief.id, None).unwrap().map(|launched| launched.at_ms),
        )
    };
    let (first, launched) = heard("s-1");
    assert_eq!(first, Some(("mock".to_owned(), "s-1".to_owned())));
    assert!(launched.is_some());
    // The board clock (injected) moves on: the launch time it writes is the board's.
    clock.advance(5);
    // The same name again: nothing written, the launch's time kept.
    assert_eq!(heard("s-1"), (first.clone(), launched));
    clock.advance(5);
    // Another: written, and the one left kept among the earlier ones.
    let (second, relaunched) = heard("s-2");
    assert_eq!(second, Some(("mock".to_owned(), "s-2".to_owned())));
    assert!(relaunched > launched, "{relaunched:?} {launched:?}");
    let earlier = rt.board.ledger().earlier_conversations(chief.id).unwrap();
    assert_eq!(earlier.iter().map(|e| e.name.as_deref()).collect::<Vec<_>>(), [Some("s-1")]);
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

/// A harness whose members share one quota bucket, or none (a BYOK harness's many providers).
struct BucketHarness(&'static str, Option<&'static str>);

impl Harness for BucketHarness {
    fn id(&self) -> &'static str {
        self.0
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        MockHarness(self.0).launch(member)
    }

    fn quota_bucket(&self, _model: Option<&str>) -> Option<&'static str> {
        self.1
    }
}

const NOW: u64 = 1_000_000;

fn bucket_runtime(tmp: &Path) -> Arc<BoardRuntime> {
    make_runtime_with(
        tmp,
        Arc::new(ManualClock::at(NOW)),
        vec![
            Arc::new(BucketHarness("shared", Some("default"))),
            Arc::new(BucketHarness("other", Some("default"))),
            Arc::new(BucketHarness("byok", None)),
            Arc::new(cf_harness::Agy),
        ],
    )
}

fn project_of(rt: &BoardRuntime, tmp: &Path, slug: &str) -> cf_ledger::Project {
    let dir = tmp.join(slug);
    std::fs::create_dir_all(&dir).unwrap();
    rt.board.ledger().project_add(slug, slug, &dir.to_string_lossy(), 1).unwrap()
}

fn member_on(
    rt: &BoardRuntime,
    project: &cf_ledger::Project,
    name: &str,
    role: MemberRole,
    harness: &str,
    model: Option<&str>,
    backup_of: Option<i64>,
) -> cf_ledger::Member {
    let pass = format!("p-{}-{name}", project.slug);
    rt.board
        .ledger()
        .member_add(
            &cf_ledger::NewMember {
                project_id: project.id,
                name,
                role,
                roles: &[],
                tier: role.has_tier().then_some(Tier::Standard),
                harness,
                model,
                model_name: None,
                effort: None,
                args: &[],
                pass: &pass,
                backup_of,
                own_hands: false,
            },
            1,
        )
        .unwrap()
}

fn rest_of(rt: &BoardRuntime, member: &cf_ledger::Member) -> Option<(u64, String)> {
    rt.board.active_cooldown(member.id).unwrap().map(|c| (c.until_ms, c.reason))
}

fn refusal(refused: cf_harness::record::Refused) -> cf_harness::record::Refusal {
    cf_harness::record::Refusal {
        refused,
        said: "limit".to_owned(),
        at_ms: Some(NOW),
        resets_at_ms: Some(NOW + 3_600_000),
    }
}

#[test]
fn only_a_spent_quota_or_credit_is_shared_with_the_bucket() {
    use cf_harness::record::Refused as R;
    for (refused, shared) in [(R::Quota, true), (R::Credits, true), (R::ModelUnavailable, false)] {
        let refusal = refusal(refused);
        let cooldown = Refused::cooldown(&refusal, NOW, "why");
        assert_eq!(cooldown.share_bucket, shared, "{refused:?}");
        assert_eq!(cooldown.until_ms, Refused::cooldown_until(&refusal, NOW), "{refused:?}");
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
        let until = Refused::cooldown_until(&refusal, NOW);
        rt.record_refusal_cooldown(source.id, Refused::cooldown(&refusal, NOW, "spent"));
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
        Cooldown { until_ms: NOW + 1_000, reason: "gemini spent", share_bucket: true },
    );
    assert_eq!(rest_of(&rt, &gemini_too), Some((NOW + 1_000, "gemini spent".to_owned())));
    assert_eq!(rest_of(&rt, &on_claude), None);
    assert_eq!(rest_of(&rt, &on_default), None);

    // On the harness's own default model the bucket is not known: the rest is the member's.
    rt.record_refusal_cooldown(on_default.id, Refused::cooldown(&quota, NOW, "spent"));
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

    rt.record_refusal_cooldown(byok.id, Refused::cooldown(&refusal(cf_harness::record::Refused::Quota), NOW, "spent"));
    assert!(rest_of(&rt, &byok).is_some());
    assert_eq!(rest_of(&rt, &byok_too), None);

    let gone_model = refusal(cf_harness::record::Refused::ModelUnavailable);
    rt.record_refusal_cooldown(source.id, Refused::cooldown(&gone_model, NOW, "model unavailable or moved"));
    assert_eq!(rest_of(&rt, &source).map(|(until, _)| until), Some(NOW + MANUAL_COOLDOWN_MS));
    assert_eq!(rest_of(&rt, &sibling), None);
    assert_eq!(rest_of(&rt, &backup), None);
    rt.board.clear_cooldown(source.id).unwrap();

    // The person's `use-backup`: the primary rests, its backup is cleared, nobody else rests.
    rt.board.record_cooldown(backup.id, NOW + 5_000, "spent").unwrap();
    rt.handle(None, Some("p"), None, None, BoardCall::MemberToBackup { name: "w1".to_owned(), now: true }).unwrap();
    assert_eq!(rest_of(&rt, &source).map(|(_, why)| why), Some("switched to backup by you".to_owned()));
    assert_eq!(rest_of(&rt, &backup), None);
    assert_eq!(rest_of(&rt, &sibling), None);
}

/// A routed task under way on `member`, as the board gives one.
fn routed_task_on(rt: &BoardRuntime, p: &cf_ledger::Project, member: &cf_ledger::Member) -> PaneKey {
    let ledger = rt.board.ledger();
    let task = ledger.task_add(p.id, "Build", "Build it.", 2).unwrap();
    ledger
        .task_set_route(task.id, Some(cf_ledger::Route { role: member.role, tier: member.tier, asked: None }))
        .unwrap();
    ledger.task_set_assignee(task.id, Some(member.id), 3).unwrap();
    ledger.task_set_state(task.id, cf_proto::TaskState::Working, 3).unwrap();
    PaneKey { member: member.id, task: Some(task.id) }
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
    let until = Refused::cooldown_until(&quota, NOW);

    // Its backup runs on the same spent bucket: it rests too, and the task stays.
    let key = routed_task_on(&rt, &p, &same);
    let outcome = rt.moved_to_backup_for(key, "quota reached", None, Some(Refused::cooldown(&quota, NOW, "spent")));
    assert_eq!(outcome, FailoverOutcome::NotEligible);
    assert_eq!(rest_of(&rt, &same_backup), Some((until, "spent".to_owned())));
    assert_eq!(rt.board.ledger().task(key.task.unwrap()).unwrap().unwrap().assignee, Some(same.id));
    // The sibling on the same bucket rested with it; its backup on another harness did not.
    assert_eq!(rest_of(&rt, &apart), Some((until, "spent".to_owned())));
    assert_eq!(rest_of(&rt, &apart_backup), None);

    // Its backup runs on another harness: the task moves to it, and the backup does not rest.
    let key = routed_task_on(&rt, &p, &apart);
    let outcome = rt.moved_to_backup_for(key, "quota reached", None, Some(Refused::cooldown(&quota, NOW, "spent")));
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
    let until = Refused::cooldown_until(&quota, NOW);
    let cooldown = Refused::cooldown(&quota, NOW, "spent");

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
    assert!(Refused::cooldown_until(&quota, NOW) < weekly);

    let cooldown = Refused::cooldown(&quota, NOW, "spent");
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

/// A terminal in its harness's error, its spent quota's recovery set for `until`.
fn errored_pane(pane_id: &str, until: Option<u64>) -> LivePane {
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
    telling.status(0, Some(ProgramState::Error));
    let mut live = dummy_live_pane(pane_id, "rg-q", telling);
    live.quota_error_until_ms = until;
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
    };
    rt.board.ledger().message_add(&note, 4).unwrap();
    assert!(rt.next_unread(key).is_some());
}

fn armed(rt: &BoardRuntime, key: PaneKey) -> Option<u64> {
    rt.slots().get(&key).and_then(|slot| slot.live.as_ref()).and_then(|live| live.quota_error_until_ms)
}

fn latched(rt: &BoardRuntime, key: PaneKey) -> bool {
    rt.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| live.quota_recover_on_unread)
}

#[test]
fn only_a_spent_quota_sets_a_recovery_for_a_terminal_whose_error_stood() {
    use cf_harness::record::Refused as R;
    let cooldown = Cooldown { until_ms: NOW + 5, reason: "spent", share_bucket: true };
    assert_eq!(quota_recovery_at(Some(&refusal(R::Quota)), Some(cooldown)), Some(NOW + 5));
    for refused in [R::Credits, R::ModelUnavailable] {
        assert_eq!(quota_recovery_at(Some(&refusal(refused)), Some(cooldown)), None, "{refused:?}");
    }
    // An error that is no provider's refusal.
    assert_eq!(quota_recovery_at(None, None), None);
    // At the reset the record said, as the member's rest is.
    let quota = refusal(R::Quota);
    let rest = Refused::cooldown(&quota, NOW, "spent");
    assert_eq!(quota_recovery_at(Some(&quota), Some(rest)), Some(NOW + 3_600_000));
}

#[tokio::test]
async fn a_terminal_left_in_a_quota_error_wakes_the_delivery_loop_with_nothing_in_line() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = bucket_runtime(tmp.path());
    let base = Instant::now();
    assert_eq!(rt.next_delivery_deadline(1_000, base), None);
    // No task waits in line, and no rest holds any back.
    assert_eq!(rt.board.next_cooldown_expiry().unwrap(), None);
    rt.slots().insert(
        PaneKey::own(1),
        TerminalSlot { live: Some(errored_pane("p1", Some(NOW + 5_000))), ..Default::default() },
    );
    let deadline = rt.next_delivery_deadline(1_000, base).unwrap();
    let wait = deadline.saturating_duration_since(Instant::now());
    assert!(wait > Duration::from_millis(4_000) && wait <= Duration::from_millis(5_000), "{wait:?}");
    // A terminal in an error that set none does not wake it.
    rt.slots().get_mut(&PaneKey::own(1)).unwrap().live.as_mut().unwrap().quota_error_until_ms = None;
    assert_eq!(rt.next_delivery_deadline(1_000, base), None);
}

#[tokio::test]
async fn a_quota_error_whose_rest_ended_is_recovered_once_and_only_where_work_waits() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = make_runtime_with(tmp.path(), Arc::clone(&clock), vec![Arc::new(BucketHarness("shared", None))]);
    let p = project_of(&rt, tmp.path(), "p");
    let paused = project_of(&rt, tmp.path(), "q");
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
    let later = worker(&p, "w7");
    let in_paused = worker(&paused, "w8");
    for key in [due, unset, not_in_error, stopped, resting, later, in_paused] {
        unread_in(&rt, if key == in_paused { &paused } else { &p }, key);
    }
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "shared", None, None);
    let lead_key = PaneKey::own(lead.id);
    unread_in(&rt, &p, lead_key);
    rt.board.ledger().member_set_stopped(stopped.member, true).unwrap();
    rt.board.record_cooldown(resting.member, NOW + 60_000, "spent").unwrap();
    rt.set_paused(paused.id, true);
    let at = |key: PaneKey, until: Option<u64>| {
        let mut live = errored_pane(&format!("p{}", key.member), until);
        if key == not_in_error {
            live.telling.status(1, Some(ProgramState::Idle));
        }
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
    };
    for key in [due, not_in_error, stopped, nothing_waits, resting, in_paused, lead_key] {
        at(key, Some(NOW - 1));
    }
    at(unset, None);
    at(later, Some(NOW + 1_000));

    // A worker's task terminal and a lead's own, each tried once for its refusal.
    let mut found = rt.quota_recoveries_due();
    found.sort_by_key(|(key, _)| key.member);
    let lead_pane = format!("p{}", lead.id);
    let due_pane = format!("p{}", due.member);
    assert_eq!(found, [(due, due_pane.clone()), (lead_key, lead_pane.clone())]);
    // Taken, each that was due, whatever came of it; one still resting is looked at again when
    // its rest ends; one not due yet is left as it is; one with nothing to read waits for what
    // comes.
    for key in [due, unset, not_in_error, stopped, nothing_waits, in_paused, lead_key] {
        assert_eq!(armed(&rt, key), None, "{key:?}");
    }
    for key in [due, unset, not_in_error, stopped, in_paused, lead_key, resting, later] {
        assert!(!latched(&rt, key), "{key:?}");
    }
    assert!(latched(&rt, nothing_waits));
    assert_eq!(armed(&rt, resting), Some(NOW + 60_000));
    assert_eq!(armed(&rt, later), Some(NOW + 1_000));
    assert_eq!(rt.quota_recoveries_due(), []);
    assert!(latched(&rt, nothing_waits));

    // Its terminal is ended, only while it is still that pane, for the next pass to start it
    // again on its conversation.
    assert!(rt.recover_after_quota_rest(due, &due_pane));
    assert!(rt.slots().get(&due).unwrap().live.is_none());
    assert!(!rt.recover_after_quota_rest(due, &due_pane));
    rt.slots().get_mut(&lead_key).unwrap().live = Some(errored_pane("p-started-by-the-person", None));
    assert!(!rt.recover_after_quota_rest(lead_key, &lead_pane));
    assert_eq!(rt.slots().get(&lead_key).unwrap().live.as_ref().unwrap().pane_id, "p-started-by-the-person");

    // Its rest over, the one still resting falls due then, as does the one set for later.
    clock.advance(60_000);
    let mut found = rt.quota_recoveries_due();
    found.sort_by_key(|(key, _)| key.member);
    assert_eq!(found, [(resting, format!("p{}", resting.member)), (later, format!("p{}", later.member))]);
    assert_eq!(rt.quota_recoveries_due(), []);
}

#[tokio::test]
async fn a_report_other_than_an_error_forgets_a_quota_recovery_and_try_again_now_makes_it_due() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = bucket_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "shared", None, None);
    let w3 = member_on(&rt, &p, "w3", MemberRole::Worker, "other", None, None);
    let w3_pane = format!("p{}", w3.id);
    let keys = [w1, w2, w3].map(|member| {
        let key = routed_task_on(&rt, &p, &member);
        unread_in(&rt, &p, key);
        rt.board.record_cooldown(member.id, NOW + 3_600_000, "spent").unwrap();
        let live = errored_pane(&format!("p{}", member.id), Some(NOW + 3_600_000));
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        key
    });

    // Still an error: kept. Anything else: forgotten.
    rt.reported(keys[2], &w3_pane, Some((ProgramState::Error, None)));
    assert_eq!(armed(&rt, keys[2]), Some(NOW + 3_600_000));
    rt.reported(keys[2], &w3_pane, Some((ProgramState::Idle, None)));
    assert_eq!(armed(&rt, keys[2]), None);

    // "Try again now" on w1: its rest and w2's (same harness and bucket) end, and both
    // terminals are recovered by the next pass, not at the old reset.
    assert_eq!(rt.quota_recoveries_due(), []);
    rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "w1".to_owned() }).unwrap();
    let mut found: Vec<PaneKey> = rt.quota_recoveries_due().into_iter().map(|(key, _)| key).collect();
    found.sort_by_key(|key| key.member);
    assert_eq!(found, [keys[0], keys[1]]);
}

#[tokio::test]
async fn a_terminal_ended_after_its_quota_rest_is_started_again_on_its_own_conversation() {
    struct Recording {
        seen: Arc<Mutex<Vec<String>>>,
    }
    impl Harness for Recording {
        fn id(&self) -> &'static str {
            "rec"
        }
        fn flags(&self) -> &'static [Flag] {
            &[]
        }
        fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
            let tag = match member.conversation {
                Some(cf_harness::Conversation::TakeUp { name }) => format!("takeup:{name}"),
                Some(cf_harness::Conversation::New { name }) => format!("new:{name}"),
                None => "none".to_owned(),
            };
            self.seen.lock().unwrap().push(tag);
            LaunchSpec { conversation: Named::AsAsked, ..MockHarness("rec").launch(member) }
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let harness = Arc::new(Recording { seen: Arc::clone(&seen) });
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![harness]);
    let p = project_of(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "rec", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    rt.board.ledger().conversation_set(w1.id, key.task, "rec", "sess-w1", 10).unwrap();
    unread_in(&rt, &p, key);
    rt.slots().insert(key, TerminalSlot { live: Some(errored_pane("p-q", Some(NOW - 1))), ..Default::default() });

    assert_eq!(rt.quota_recoveries_due(), [(key, "p-q".to_owned())]);
    assert!(rt.recover_after_quota_rest(key, "p-q"));
    // The next pass starts it again, on the conversation it was in, for what waits there.
    rt.deliver();
    assert_eq!(seen.lock().unwrap().as_slice(), ["takeup:sess-w1"]);
    assert!(rt.slots().get(&key).unwrap().live.as_ref().is_some_and(|live| live.pane_id != "p-q"));
}

/// A message from `from` that waits in `key`'s terminal.
fn message_in(
    rt: &BoardRuntime,
    p: &cf_ledger::Project,
    key: PaneKey,
    from: cf_ledger::Party,
    kind: cf_proto::MessageKind,
) {
    let message = cf_ledger::NewMessage {
        project_id: p.id,
        to: cf_ledger::Party::Member(key.member),
        from,
        task_id: key.task,
        kind,
        body: "news",
        reply_to: None,
    };
    rt.board.ledger().message_add(&message, 5).unwrap();
    assert!(rt.next_unread(key).is_some());
}

#[tokio::test]
async fn a_coordinator_whose_quota_rest_ended_with_nothing_to_read_is_recovered_by_the_first_message_that_comes() {
    let tmp = tempfile::tempdir().unwrap();
    let rt =
        make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(BucketHarness("shared", None))]);
    let p = project_of(&rt, tmp.path(), "p");
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "shared", None, None);
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "shared", None, None);
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let (lead_key, chief_key) = (PaneKey::own(lead.id), PaneKey::own(chief.id));
    let pane = |key: PaneKey| format!("p{}", key.member);
    for key in [lead_key, chief_key] {
        rt.slots()
            .insert(key, TerminalSlot { live: Some(errored_pane(&pane(key), Some(NOW - 1))), ..Default::default() });
    }

    // Its rest over with nothing to read: it waits for what comes, and sets no deadline (the
    // pass would find nothing each time it woke).
    assert_eq!(rt.quota_recoveries_due(), []);
    for key in [lead_key, chief_key] {
        assert_eq!((armed(&rt, key), latched(&rt, key)), (None, true), "{key:?}");
    }
    assert_eq!(rt.next_delivery_deadline(1_000, Instant::now()), None);
    // Still nothing: it waits on.
    assert_eq!(rt.quota_recoveries_due(), []);
    assert!(latched(&rt, lead_key) && latched(&rt, chief_key));
    // A report other than an error forgets it.
    rt.reported(chief_key, &pane(chief_key), Some((ProgramState::Idle, None)));
    assert!(!latched(&rt, chief_key));
    let mut again = errored_pane("p-chief-again", None);
    again.quota_recover_on_unread = true;
    rt.slots().get_mut(&chief_key).unwrap().live = Some(again);

    // A worker's question to the lead, the board's note to the Chief: neither leads it, and
    // each recovers its terminal, once.
    message_in(&rt, &p, lead_key, cf_ledger::Party::Member(worker.id), cf_proto::MessageKind::Question);
    message_in(&rt, &p, chief_key, cf_ledger::Party::Board, cf_proto::MessageKind::Note);
    let mut found = rt.quota_recoveries_due();
    found.sort_by_key(|(key, _)| key.member);
    assert_eq!(found, [(lead_key, pane(lead_key)), (chief_key, "p-chief-again".to_owned())]);
    assert!(!latched(&rt, lead_key) && !latched(&rt, chief_key));
    assert_eq!(rt.quota_recoveries_due(), []);
    assert!(rt.recover_after_quota_rest(lead_key, &pane(lead_key)));
    assert!(rt.slots().get(&lead_key).unwrap().live.is_none());
}

#[tokio::test]
async fn a_worker_cut_off_in_its_task_is_recovered_with_one_line_to_read_once_its_terminal_is_ended() {
    let tmp = tempfile::tempdir().unwrap();
    let rt =
        make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(BucketHarness("shared", None))]);
    let p = project_of(&rt, tmp.path(), "p");
    let worker = |name: &str| {
        let member = member_on(&rt, &p, name, MemberRole::Worker, "shared", None, None);
        routed_task_on(&rt, &p, &member)
    };
    let (mid, replaced, waited, started, rests_again) =
        (worker("w1"), worker("w2"), worker("w3"), worker("w4"), worker("w5"));
    unread_in(&rt, &p, waited);
    rt.board.record_cooldown(started.member, NOW + 3_600_000, "spent").unwrap();
    let pane = |key: PaneKey| format!("p{}", key.member);
    for (key, until) in
        [(mid, NOW - 1), (replaced, NOW - 1), (waited, NOW - 1), (started, NOW + 3_600_000), (rests_again, NOW - 1)]
    {
        rt.slots()
            .insert(key, TerminalSlot { live: Some(errored_pane(&pane(key), Some(until))), ..Default::default() });
    }
    let waiting = |key: PaneKey| rt.board.waiting_for(key.member, key.task).unwrap();

    // Its task under way and nothing to read: due all the same.
    let mut found = rt.quota_recoveries_due();
    found.sort_by_key(|(key, _)| key.member);
    let keys: Vec<PaneKey> = found.iter().map(|(key, _)| *key).collect();
    assert_eq!(keys, [mid, replaced, waited, rests_again]);

    // Ended, then written one line about its task, for the next pass to start it again.
    assert_eq!(waiting(mid), 0);
    assert!(rt.recover_after_quota_rest(mid, &pane(mid)));
    assert!(rt.slots().get(&mid).unwrap().live.is_none());
    assert_eq!(waiting(mid), 1);
    assert!(!rt.recover_after_quota_rest(mid, &pane(mid)));
    assert_eq!(waiting(mid), 1);
    // A terminal the person started again meanwhile: not ended, nor written to.
    rt.slots().get_mut(&replaced).unwrap().live = Some(errored_pane("p-started-by-the-person", None));
    assert!(!rt.recover_after_quota_rest(replaced, &pane(replaced)));
    assert_eq!(waiting(replaced), 0);
    // Something waited already: ended, with no line on top of it.
    assert!(rt.recover_after_quota_rest(waited, &pane(waited)));
    assert_eq!(waiting(waited), 1);
    // Rested again before it was ended: left as it is, and looked at again when that rest ends.
    rt.board.record_cooldown(rests_again.member, NOW + 60_000, "spent again").unwrap();
    assert!(!rt.recover_after_quota_rest(rests_again, &pane(rests_again)));
    assert_eq!(armed(&rt, rests_again), Some(NOW + 60_000));
    assert!(rt.slots().get(&rests_again).unwrap().live.is_some());
    assert_eq!(waiting(rests_again), 0);

    // "Try again now": due at once, and recovered the same way.
    assert_eq!(rt.quota_recoveries_due(), []);
    rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "w4".to_owned() }).unwrap();
    assert_eq!(rt.quota_recoveries_due(), [(started, pane(started))]);
    assert!(rt.recover_after_quota_rest(started, &pane(started)));
    assert_eq!(waiting(started), 1);
}

/// `task`'s conversation, written down as one its acceptance left (`earlier_conversations`).
fn archived(rt: &BoardRuntime, member: &cf_ledger::Member, task: i64, harness: &str, name: &str) {
    let earlier = cf_ledger::EarlierConversation {
        harness: harness.to_owned(),
        name: Some(name.to_owned()),
        model: None,
        effort: None,
        began_at_ms: None,
        ended_at_ms: 1,
        cut: false,
        task_id: Some(task),
    };
    rt.board.ledger().earlier_conversation_add(member.id, &earlier).unwrap();
}

/// A task of `p`'s that continues `after` (`--after`), when it does.
fn task_after(rt: &BoardRuntime, p: &cf_ledger::Project, after: Option<i64>) -> i64 {
    let task = rt.board.ledger().task_add(p.id, "round", "go on", 1).unwrap();
    rt.board.ledger().task_set_continue_from(task.id, after).unwrap();
    task.id
}

/// agy keeps its role rule's folder (`<launch_dir>/role`) in its saved conversation: a task that
/// takes up an agy conversation an earlier task began is started in the launch folder of the
/// first task of its `--after` chain that had it, and in its own for anything else.
#[tokio::test]
async fn an_agy_conversation_taken_up_after_an_earlier_task_starts_in_the_launch_folder_that_began_it() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let w = member_on(&rt, &p, "w1", MemberRole::Worker, "agy", None, None);
    let c = member_on(&rt, &p, "c1", MemberRole::Worker, "claude", None, None);
    let dir_of = |member: &cf_ledger::Member, task: i64| {
        tmp.path().join("launches").join("p").join(format!("{}.{}", member.name, cf_proto::board::task_label(task)))
    };
    let start_in = |member: &cf_ledger::Member, task: i64, kept: Option<&str>| {
        rt.launch_dir_for_start(&p, member, PaneKey { member: member.id, task: Some(task) }, kept)
    };

    // One continuation: T-1 (accepted, its conversation archived) -> T-2.
    let t1 = task_after(&rt, &p, None);
    let t2 = task_after(&rt, &p, Some(t1));
    archived(&rt, &w, t1, "agy", "conv-a");
    assert_eq!(start_in(&w, t2, Some("conv-a")), dir_of(&w, t1));
    // A new conversation, and another harness, keep their own.
    assert_eq!(start_in(&w, t2, None), dir_of(&w, t2));
    archived(&rt, &c, t1, "claude", "conv-a");
    assert_eq!(start_in(&c, t2, Some("conv-a")), dir_of(&c, t2));

    // Two hops: T-1 archived, T-2 still holding it, T-3 taking it up.
    let t3 = task_after(&rt, &p, Some(t2));
    rt.board.ledger().conversation_set(w.id, Some(t2), "agy", "conv-a", 1).unwrap();
    assert_eq!(start_in(&w, t3, Some("conv-a")), dir_of(&w, t1));

    // The walk stops at the task that began the conversation: T-4 had another one, T-5 began
    // `conv-b`, T-6 takes it up.
    let t4 = task_after(&rt, &p, None);
    let t5 = task_after(&rt, &p, Some(t4));
    let t6 = task_after(&rt, &p, Some(t5));
    archived(&rt, &w, t4, "agy", "conv-a");
    archived(&rt, &w, t5, "agy", "conv-b");
    assert_eq!(start_in(&w, t6, Some("conv-b")), dir_of(&w, t5));
    // ... and so for one of another harness: T-7's `conv-c` was claude's.
    let t7 = task_after(&rt, &p, None);
    let t8 = task_after(&rt, &p, Some(t7));
    let t9 = task_after(&rt, &p, Some(t8));
    archived(&rt, &w, t7, "claude", "conv-c");
    archived(&rt, &w, t8, "agy", "conv-c");
    assert_eq!(start_in(&w, t9, Some("conv-c")), dir_of(&w, t8));
    // A chain that comes round again (T-9 -> T-8 -> T-7 -> T-9) is walked once.
    rt.board.ledger().task_set_continue_from(t7, Some(t9)).unwrap();
    archived(&rt, &w, t7, "agy", "conv-c");
    assert_eq!(start_in(&w, t9, Some("conv-c")), dir_of(&w, t7));

    // Another terminal uses T-1's folder: running in it, or making it as it starts. Its own then.
    let other = PaneKey { member: w.id, task: Some(99) };
    let mut live = dummy_live_pane("p-other", "rg-other", Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
    live.launch_dir = dir_of(&w, t1);
    rt.slots().insert(other, TerminalSlot { live: Some(live), ..Default::default() });
    assert_eq!(start_in(&w, t2, Some("conv-a")), dir_of(&w, t2));
    rt.slots().insert(other, TerminalSlot { launching_dir: Some(dir_of(&w, t1)), ..Default::default() });
    assert_eq!(start_in(&w, t2, Some("conv-a")), dir_of(&w, t2));
    rt.slots().remove(&other);
    // Its own slot's start making it is no other terminal's.
    rt.slots().insert(
        PaneKey { member: w.id, task: Some(t2) },
        TerminalSlot { launching_dir: Some(dir_of(&w, t1)), ..Default::default() },
    );
    assert_eq!(start_in(&w, t2, Some("conv-a")), dir_of(&w, t1));
}

/// A finished terminal's launch folder is deleted only while no terminal uses it: one running
/// in it, or one whose start is making it.
#[tokio::test]
async fn a_launch_folder_a_terminal_uses_is_not_deleted() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let dir = tmp.path().join("launches").join("p").join("w1.T-1");
    std::fs::create_dir_all(dir.join("role")).unwrap();
    std::fs::write(dir.join("role").join("rule.md"), "the role").unwrap();
    let key = PaneKey { member: 1, task: Some(2) };

    let mut live = dummy_live_pane("p-2", "rg-2", Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
    live.launch_dir = dir.clone();
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
    assert!(!rt.remove_launch_dir_if_unused(&dir));
    assert!(dir.join("role").join("rule.md").is_file());

    rt.slots().insert(key, TerminalSlot { launching_dir: Some(dir.clone()), ..Default::default() });
    assert!(!rt.remove_launch_dir_if_unused(&dir));
    assert!(dir.is_dir());

    rt.slots().get_mut(&key).unwrap().launching_dir = None;
    assert!(rt.remove_launch_dir_if_unused(&dir));
    assert!(!dir.exists());
    // Gone already: nothing to do.
    assert!(!rt.remove_launch_dir_if_unused(&dir));
}

/// A task taking up an agy conversation an earlier task began is started in that task's launch
/// folder, made again; nothing holds it as being made once its pane is in its slot; and its
/// acceptance deletes the folder it ran in, not one it never made.
#[tokio::test]
async fn a_continued_agy_task_runs_in_the_folder_that_began_its_conversation_and_its_accept_deletes_it() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![Arc::new(MockHarness("agy"))]);
    let p = project_of(&rt, tmp.path(), "p");
    let w = member_on(&rt, &p, "w1", MemberRole::Worker, "agy", None, None);
    let new_task = |after: Option<&str>| {
        rt.handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::TaskNew {
                title: "Round".into(),
                brief: "Go".into(),
                assignee: after.is_none().then(|| "w1".into()),
                tier: None,
                role: None,
                needs: None,
                after: after.map(str::to_owned),
            },
        )
        .unwrap();
    };
    new_task(None);
    rt.board.ledger().conversation_set(w.id, Some(1), "agy", "conv-a", 10_000).unwrap();
    rt.board.task_finish(&Caller::Member(w.clone()), Some(1), "done 1").unwrap();
    rt.board.accepted(1).unwrap();
    new_task(Some("T-1"));

    let launches = tmp.path().join("launches").join("p");
    let key = PaneKey { member: w.id, task: Some(2) };
    rt.start_pane_with(&w, key, None, lifecycle::ConvCheck::Checked("conv-a".to_owned(), true));
    {
        let slots = rt.slots();
        let slot = slots.get(&key).unwrap();
        assert_eq!(slot.live.as_ref().map(|live| live.launch_dir.clone()), Some(launches.join("w1.T-1")));
        assert_eq!(slot.launching_dir, None);
    }
    assert!(launches.join("w1.T-1").is_dir());
    assert!(!launches.join("w1.T-2").exists());

    // Accepted with no conversation of its own to copy: its folder is deleted at once.
    rt.board.task_finish(&Caller::Member(w.clone()), Some(2), "done 2").unwrap();
    rt.board.ledger().conversation_forget(w.id, Some(2)).unwrap();
    rt.accept(&Caller::Person, &p, 2).unwrap();
    assert!(!launches.join("w1.T-1").exists());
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

/// A new session asked for while a command of its harness's runs waits for the terminal to be
/// at rest, as a Switch does (`switch_when_at_rest`): its turn is not under way, and yet it is
/// not at rest.
#[tokio::test]
async fn a_new_session_waits_while_a_command_of_its_harness_runs_between_turns() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    rt.board.ledger().conversation_set(chief.id, None, "mock", "sess-old", 1_000).unwrap();
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
    telling.status(0, Some(ProgramState::Idle));
    let mut live = dummy_live_pane("chief-pane", "rg-chief", telling);
    live.command_running = true;
    assert!(!live.telling.in_turn() && live.telling.at_rest(rt.uptime_ms()));
    rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });

    let reply = rt.handle(None, Some("p"), None, None, BoardCall::MemberNewSession { name: "chief".into() }).unwrap();
    assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{reply:?}");
    // Waits: the Switch is kept, the pane runs on, its conversation is not left yet.
    assert_eq!(rt.board.ledger().switches().unwrap().iter().map(|(id, _)| *id).collect::<Vec<_>>(), [chief.id]);
    assert_eq!(
        rt.slots().get(&PaneKey::own(chief.id)).and_then(|slot| slot.live.as_ref()).map(|live| live.pane_id.clone()),
        Some("chief-pane".to_owned())
    );
    assert_eq!(rt.board.ledger().conversation_of(chief.id, None).unwrap(), Some(("mock".into(), "sess-old".into())));
}
