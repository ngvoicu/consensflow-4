//! The delivery loop: when it wakes and sleeps, how a line and its Enter reach a terminal, and
//! no lock cycle between a call that writes a task and a terminal's report.

use super::*;

#[tokio::test]
async fn notify_driven_delivery_sleeps_indefinitely_when_idle_and_computes_exact_deadlines() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let base = Instant::now();

    // Idle runtime with no live panes has NO timer deadline: run() sleeps indefinitely on Notify.
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(1_000), base), None);

    // Insert a settling idle pane -> exact settle_ms deadline, then None once settled.
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 300 }, 500, 0);
    telling.status(0, Some(ProgramState::Idle));
    let key = PaneKey::own(1);
    rt.slots().insert(key, TerminalSlot { live: Some(dummy_live_pane("p1", "rg-1", telling)), ..Default::default() });
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(100), base), Some(base + Duration::from_millis(400)));
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(600), base), None);

    // After typing a line at 600ms, next deadline is exact enter_after_ms (600 + 300 = 900 -> +300ms).
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&key).unwrap().live.as_mut().unwrap();
        assert_eq!(live.telling.next(600, Some(1), false), Step::TypeLine { upto: 1 });
        live.telling.line_typed(600, 1);
    }
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(600), base), Some(base + Duration::from_millis(300)));

    // After person keys at 700ms, Enter at 900ms (+200ms) is earlier than PERSON_QUIET_MS (+10_000ms).
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&key).unwrap().live.as_mut().unwrap();
        live.telling.keys(700, b"x");
    }
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(700), base), Some(base + Duration::from_millis(200)));
    // Past enter_after_ms (at 950ms), only PERSON_QUIET_MS (700 + 10_000 = 10_700 -> +9750ms) remains.
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(950), base), Some(base + Duration::from_millis(9_750)));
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
            for_feature: None,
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
                    for_feature: None,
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
        for _ in 0..ITERS {
            // Re-arm `to_keep` so `conversation_set` + `conversation_launched` run on every pass.
            // The same names each pass: the first-idle write skips a name other than the one
            // written down already (a session begun anew), which would leave all but one undone.
            {
                let mut slots = rt_b.slots();
                if let Some(live) = slots.get_mut(&worker_key).and_then(|s| s.live.as_mut()) {
                    live.to_keep = Some((Some(1), "mock".to_owned(), "sess-w1".to_owned()));
                }
                if let Some(live) = slots.get_mut(&chief_key).and_then(|s| s.live.as_mut()) {
                    live.to_keep = Some((None, "mock".to_owned(), "sess-chief".to_owned()));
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
        assert_eq!(untouched.next(rt.uptime_ms().as_u64(), None, false), Step::PressEnter, "nothing was written");
    }

    // The Enter goes in; the turn it starts is heard: the telling is over, and no second Enter.
    rt.step(key);
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&key).unwrap().live.as_mut().unwrap();
        live.telling.status(rt.uptime_ms().as_u64(), Some(ProgramState::Working));
        assert!(live.telling.in_turn());
        live.telling.status(rt.uptime_ms().as_u64(), Some(ProgramState::Idle));
        let later = rt.uptime_ms().saturating_add_ms(60_000).as_u64();
        assert_eq!(live.telling.next(later, None, false), Step::Nothing, "no second Enter");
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
    assert_eq!(
        live.telling.next(rt.uptime_ms().as_u64(), Some(1), false),
        Step::PressEnter,
        "retries Enter, not TypeLine"
    );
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
        .task_new_routed_with_needs(&Caller::Member(chief), &project, "F1", "", MemberRole::Lead, None, &[], None)
        .unwrap();
    assert_eq!(feature.state, cf_proto::TaskState::Lined);

    // 60 s of the board's clock to wait, whatever the host's monotonic clock says.
    let before = Instant::now();
    let wake = rt.next_delivery_deadline(UptimeMs::from_raw(1_000_000_000), before).unwrap();
    assert!(wake >= before + Duration::from_secs(59) && wake <= Instant::now() + Duration::from_secs(60), "{wake:?}");
    rt.give_after_rest();
    assert_eq!(rt.board.ledger().task(feature.id).unwrap().unwrap().state, cf_proto::TaskState::Lined, "not yet");

    clock.advance(60_000);
    rt.give_after_rest();
    let given = rt.board.ledger().task(feature.id).unwrap().unwrap();
    assert_eq!((given.state, given.assignee), (cf_proto::TaskState::Queued, Some(lead.id)));
    assert_eq!(rt.next_delivery_deadline(rt.uptime_ms(), Instant::now()), None);
}

/// `T-417`: a terminal whose first turn may still begin (Codex while its thread starts, its
/// Enters used up) is shown as starting, and whoever decides on its task is not told the board
/// stopped retrying; once that while is over and no turn began, they are.
#[tokio::test]
async fn no_stopped_retrying_note_is_written_while_a_first_turn_may_still_begin() {
    const FIRST_TURN: u64 = 180_000;
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    // Its brief waits for it.
    rt.board
        .ledger()
        .message_add(
            &cf_ledger::NewMessage {
                project_id: p.id,
                to: cf_ledger::Party::Member(w1.id),
                from: cf_ledger::Party::Member(chief.id),
                task_id: key.task,
                kind: cf_proto::MessageKind::Task,
                body: "Build it.",
                reply_to: None,
            },
            NOW,
        )
        .unwrap();
    let newest = rt.next_unread(key);
    assert!(newest.is_some());
    let stopped_retrying = || {
        rt.board
            .ledger()
            .messages_of(p.id)
            .unwrap()
            .into_iter()
            .filter(|m| m.from == cf_ledger::Party::Board && m.body.contains("stopped retrying"))
            .count()
    };

    // Typed, and Enter pressed as often as the board does, by the telling's own times (the
    // host counts them from its start, which no test clock moves).
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0).with_first_turn_within_ms(FIRST_TURN);
    telling.status(0, Some(ProgramState::Idle));
    assert_eq!(telling.next(0, newest, false), Step::TypeLine { upto: newest.unwrap() });
    telling.line_typed(0, newest.unwrap());
    let mut presses = 0;
    for now in (0..60_000).step_by(1_000) {
        if telling.next(now, newest, false) == Step::PressEnter {
            telling.enter_pressed(now);
            presses += 1;
        }
    }
    assert_eq!(presses, 1 + cf_engine::telling::ENTER_AGAIN);
    rt.slots()
        .insert(key, TerminalSlot { live: Some(dummy_live_pane("p-w1", "rg-w1", telling)), ..Default::default() });

    // Inside its first turn's while: starting, and nobody is told anything.
    let held = rt.slots()[&key].live.as_ref().unwrap().telling.held(rt.uptime_ms().as_u64(), newest);
    assert_eq!(held, Some(cf_engine::Hold::Starting));
    rt.tell_of_what_did_not_arrive(key);
    assert_eq!(stopped_retrying(), 0);

    // The while is over and no turn began: given up on, and said once.
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&key).unwrap().live.as_mut().unwrap();
        assert_eq!(live.telling.next(FIRST_TURN, newest, false), Step::Nothing);
    }
    rt.tell_of_what_did_not_arrive(key);
    rt.tell_of_what_did_not_arrive(key);
    assert_eq!(stopped_retrying(), 1);
}

/// A read before Working holds the next message, but a line already in the
/// prompt is still owed its Enter. Sending it must leave the receipt intact.
#[cfg(unix)]
#[tokio::test]
async fn an_early_read_does_not_cancel_an_owed_enter() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let key = PaneKey::own(chief.id);
    rt.board.ledger().run_grant_issue("rg-1", chief.id, None, 1, 10_000).unwrap();
    for body in ["first", "second"] {
        rt.board.say(&Caller::Person, &p, "chief", body).unwrap();
    }
    let mut cfg = PaneConfig::new("/bin/cat", tmp.path().to_string_lossy().into_owned());
    cfg.inherit = Some(Vec::new());
    let pane = rt.panes.spawn(cfg).unwrap();
    rt.slots().insert(key, TerminalSlot { live: Some(a_line_waiting_for_enter(&pane)), ..Default::default() });
    let read = || rt.handle(Some("rg-1"), Some("p"), None, None, BoardCall::Inbox).unwrap();
    assert!(matches!(read(), BoardReply::Inbox { again: false, more: 1, .. }));
    rt.step(key);
    let mut telling = rt.slots()[&key].live.as_ref().unwrap().telling.clone();
    assert_eq!(telling.next(rt.uptime_ms().as_u64(), None, false), Step::Nothing);
    rt.reported(key, &pane, Some((ProgramState::Working, None)));
    assert!(matches!(read(), BoardReply::Inbox { again: true, more: 1, .. }));
    rt.panes.kill(&pane);
}

#[cfg(unix)]
#[tokio::test]
async fn sibling_conflict_leaves_an_enter_owed_before_the_hold() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let (a, b) = (routed_task_on(&rt, &p, &worker), routed_task_on(&rt, &p, &worker));
    let ledger = rt.board.ledger();
    let answer = ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: p.id,
                to: Party::Member(worker.id),
                from: Party::Person,
                task_id: a.task,
                kind: cf_proto::MessageKind::Answer,
                body: "A",
                reply_to: None,
            },
            3,
        )
        .unwrap();
    ledger.mark_read(&[answer.id], 4).unwrap();
    ledger.turn_cut(worker.id, 4, Some(answer.id), text::CutBy::Host.code()).unwrap();
    let mut cfg = PaneConfig::new("/bin/cat", tmp.path().to_string_lossy().into_owned());
    cfg.inherit = Some(Vec::new());
    let pane = rt.panes.spawn(cfg).unwrap();
    rt.slots().insert(b, TerminalSlot { live: Some(a_line_waiting_for_enter(&pane)), ..Default::default() });
    assert!(rt.sibling_owns_turn(b).unwrap());
    rt.step(b);
    assert!(!rt.slots()[&b].live.as_ref().unwrap().telling.line_waits_for_enter());
    rt.panes.kill(&pane);
}
