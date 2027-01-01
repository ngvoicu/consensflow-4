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

/// `SW-02` Gap 5: a live pane whose board link holds ordinary delivery (`MayStep::Hold`) still
/// needs its rest-transition deadlines (`settle_ms`, `PERSON_QUIET_MS`, `early_read.deliver_at`)
/// whenever a pending `switches` row or `slot.change_at_rest`
/// waits for the terminal to come to rest. File-door polling stays gated behind `!held`, and a
/// genuinely idle or non-waiting held pane returns `None`.
#[tokio::test]
async fn sw02_held_pane_keeps_rest_deadlines_only_for_switch_and_change() {
    use crate::board::member_link::LinkState;

    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let mut rt = make_runtime(tmp.path(), Arc::clone(&clock));
    Arc::get_mut(&mut rt).unwrap().began = Instant::now() - Duration::from_secs(60);
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let w1_b = member_on(&rt, &p, "w1-b", MemberRole::Worker, "mock", None);
    let w1_key = routed_task_on(&rt, &p, &w1);
    let chief_key = PaneKey::own(chief.id);
    let ledger = rt.board.ledger();
    let base = Instant::now();

    let held_pane = |pane_id: &str, role: MemberRole, state: LinkState, first: FirstAttempt, telling: Telling| {
        let mut live = dummy_live_pane(pane_id, "rg-held", telling);
        let mut link = MemberLink::pending(1, role, EpochMs::from_raw(10_000));
        link.state = state;
        live.link = Some(link);
        live.first = first;
        live
    };

    // 1. Pending `switches` row on a held (`LinkState::Unverified`) pane.
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 300 }, 500, 0);
    telling.status(100, Some(ProgramState::Idle));
    rt.slots().insert(
        chief_key,
        TerminalSlot {
            live: Some(held_pane("p-chief", MemberRole::Chief, LinkState::Unverified, FirstAttempt::Done, telling)),
            ..Default::default()
        },
    );
    // Without any rest-gated work, a held pane sleeps indefinitely (no spurious wakeups).
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(200), base), None);

    ledger
        .switch_set(
            chief.id,
            &cf_ledger::Switch {
                harness: "mock".to_owned(),
                model: Some("next".to_owned()),
                effort: None,
                model_name: None,
                asked_at_ms: 10_000,

                skip_history: false,
            },
        )
        .unwrap();

    // 1a. `settle_ms` (100 + 500 = 600 -> +400ms from 200ms).
    assert_eq!(
        rt.next_delivery_deadline(UptimeMs::from_raw(200), base),
        Some(base + Duration::from_millis(400)),
        "pending switch on held pane must keep settle_ms deadline"
    );
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(700), base), None, "settled held pane sleeps");

    // 1b. `PERSON_QUIET_MS` (keys at 700, cleared with Esc -> 700 + 10_000 = 10_700).
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&chief_key).unwrap().live.as_mut().unwrap();
        live.telling.keys(700, b"\x1b");
    }
    assert_eq!(
        rt.next_delivery_deadline(UptimeMs::from_raw(1_000), base),
        Some(base + Duration::from_millis(700 + cf_engine::telling::PERSON_QUIET_MS - 1_000)),
        "pending switch on held pane must keep PERSON_QUIET_MS deadline"
    );
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(700 + cf_engine::telling::PERSON_QUIET_MS), base), None);

    // 1c. `early_read.deliver_at` on a held pane with a pending switch.
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&chief_key).unwrap().live.as_mut().unwrap();
        live.early_read = Some(EarlyRead {
            message_id: 1,
            began: EpochMs::from_raw(10_000),
            deliver_at: UptimeMs::from_raw(12_500),
            next_line: false,
        });
    }
    assert_eq!(
        rt.next_delivery_deadline(UptimeMs::from_raw(11_000), base),
        Some(base + Duration::from_millis(1_500)),
        "pending switch on held pane must keep early_read.deliver_at deadline"
    );
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(12_500), base), None);

    // 1d. `LinkState::Pending` + `FirstAttempt::Submitted`: settle_ms must beat the 180s link deadline.
    {
        let mut slots = rt.slots();
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 300 }, 500, 0);
        telling.status(1_000, Some(ProgramState::Idle));
        slots.insert(
            chief_key,
            TerminalSlot {
                live: Some(held_pane(
                    "p-chief",
                    MemberRole::Chief,
                    LinkState::Pending,
                    FirstAttempt::Submitted { at: UptimeMs::from_raw(0) },
                    telling,
                )),
                ..Default::default()
            },
        );
    }
    assert_eq!(
        rt.next_delivery_deadline(UptimeMs::from_raw(1_100), base),
        Some(base + Duration::from_millis(400)),
        "pending switch on Pending+Submitted pane must wake at settle_ms rather than 180s link deadline"
    );

    // Clearing the switch returns an Unverified held pane to sleeping indefinitely.
    ledger.switch_clear(chief.id).unwrap();
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&chief_key).unwrap().live.as_mut().unwrap();
        live.link.as_mut().unwrap().state = LinkState::Unverified;
    }
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(1_100), base), None);

    // 2. `slot.change_at_rest` on a held pane keeps `early_read` and `settle_ms`, but never polls `file_doors`.
    let door_file = tmp.path().join("pending.door");
    std::fs::write(&door_file, "read inbox").unwrap();
    {
        let mut slots = rt.slots();
        let mut telling = Telling::new(Way::File, 500, 0);
        telling.status(20_000, Some(ProgramState::Idle));
        let mut live = held_pane("p-chief", MemberRole::Chief, LinkState::Unverified, FirstAttempt::Done, telling);
        live.door = DeliveryDoor::File { path: door_file };
        live.early_read = Some(EarlyRead {
            message_id: 2,
            began: EpochMs::from_raw(10_000),
            deliver_at: UptimeMs::from_raw(20_300),
            next_line: false,
        });
        slots.insert(chief_key, TerminalSlot { live: Some(live), change_at_rest: true, ..Default::default() });
    }
    assert_eq!(
        rt.next_delivery_deadline(UptimeMs::from_raw(20_100), base),
        Some(base + Duration::from_millis(200)),
        "change_at_rest on held pane keeps early_read deadline"
    );
    assert_eq!(
        rt.next_delivery_deadline(UptimeMs::from_raw(20_300), base),
        Some(base + Duration::from_millis(200)),
        "change_at_rest on held pane keeps settle_ms deadline"
    );
    assert_eq!(
        rt.next_delivery_deadline(UptimeMs::from_raw(20_500), base),
        None,
        "held pane with file door must stay gated behind !held and sleep once settled"
    );
    rt.slots().remove(&chief_key);

    // 3. A preserved legacy stage has no authority to move this worker when it comes to rest.
    let run = cf_ledger::StopRun {
        member_id: w1.id,
        task_id: w1_key.task,
        pane_id: "p-w1".to_owned(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    let stage = ledger
        .pending_handoff_stage(
            cf_ledger::HandoffRequest {
                task_id: w1_key.task.unwrap(),
                from_member: w1.id,
                to_member: w1_b.id,
                why: "reassigned by the user",
                asked_by: Party::Person,
                run: cf_ledger::HandoffRun::AwaitTurn(&run),
                reservation: None,
            },
            None,
            None,
            10_000,
        )
        .unwrap();
    {
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 300 }, 500, 0);
        telling.status(30_000, Some(ProgramState::Idle));
        telling.keys(30_100, b"\x1b");
        rt.slots().insert(
            w1_key,
            TerminalSlot {
                live: Some(held_pane("p-w1", MemberRole::Worker, LinkState::Unverified, FirstAttempt::Done, telling)),
                ..Default::default()
            },
        );
    }
    for at in [30_200, 30_500, 30_100 + cf_engine::telling::PERSON_QUIET_MS] {
        assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(at), base), None);
    }
    rt.deliver();
    let task = w1_key.task.unwrap();
    assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(w1.id));
    assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap().stage_id, stage);
    assert!(!rt.slots().contains_key(&PaneKey { member: w1_b.id, task: Some(task) }));
    ledger.pending_after_turn_block(w1_key.task.unwrap(), stage).unwrap();
    assert_eq!(rt.next_delivery_deadline(UptimeMs::from_raw(30_200), base), None);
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
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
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
            checks: None,
            specs: None,
            blind: false,
        },
    )
    .unwrap();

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
                    checks: None,
                    specs: None,
                    blind: false,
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

    let project = project_of(&rt, tmp.path(), "rest");
    let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "mock", None);
    let worker = member_on(&rt, &project, "worker1", MemberRole::Worker, "mock", None);
    rt.board.record_cooldown(worker.id, 70_000, "quota").unwrap();
    let task = rt
        .board
        .task_new_routed_with_needs(
            &Caller::Member(chief),
            &project,
            "F1",
            "",
            MemberRole::Worker,
            Some(Tier::Standard),
            &[],
        )
        .unwrap();
    assert_eq!(task.state, cf_proto::TaskState::Lined);

    // 60 s of the board's clock to wait, whatever the host's monotonic clock says.
    let before = Instant::now();
    let wake = rt.next_delivery_deadline(UptimeMs::from_raw(1_000_000_000), before).unwrap();
    assert!(wake >= before + Duration::from_secs(59) && wake <= Instant::now() + Duration::from_secs(60), "{wake:?}");
    rt.give_after_rest();
    assert_eq!(rt.board.ledger().task(task.id).unwrap().unwrap().state, cf_proto::TaskState::Lined, "not yet");

    clock.advance(60_000);
    rt.give_after_rest();
    let given = rt.board.ledger().task(task.id).unwrap().unwrap();
    assert_eq!((given.state, given.assignee), (cf_proto::TaskState::Queued, Some(worker.id)));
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
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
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
                subject_member_id: None,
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
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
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
    let p = project_with_chief(&rt, tmp.path(), "p");
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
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
                subject_member_id: None,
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

#[cfg(unix)]
mod member_calls {
    use super::*;
    use crate::board::fixture::{Pane, State, Team};
    use crate::server::{board_refusal, WireFrame};
    use cf_proto::HostResponse;

    pub(super) fn project_scratch() -> tempfile::TempDir {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch");
        std::fs::create_dir_all(&root).unwrap();
        tempfile::tempdir_in(cf_base::paths::canonical(root).unwrap()).unwrap()
    }

    fn ask() -> BoardCall {
        BoardCall::Ask { task_id: None, question: "Which job?".to_owned() }
    }

    fn call(
        team: &Team,
        scope: &BoundMember,
        pane: &Pane,
        op: &str,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        team.rt.handle_member(scope, Some(&pane.pass), None, Some("fixture-session"), Some(op), call)
    }

    #[tokio::test]
    async fn route_codes_reach_the_wire() {
        let tmp = project_scratch();
        let (rt, db) = file_runtime(tmp.path());
        let team = Team::with_runtime(tmp.path(), rt);
        let pane = team.spawn("worker", MemberRole::Worker);
        let (scope, _) = team.ready(&pane);
        let check = |action, expected: &str| {
            let res = board_refusal(call(&team, &scope, &pane, "fixture-op", action).unwrap_err());
            let bytes = serde_json::to_vec(&WireFrame::Response { id: 21, res }).unwrap();
            let WireFrame::Response { id: 21, res: HostResponse::Error { code, message } } =
                serde_json::from_slice(&bytes).unwrap()
            else {
                panic!("expected a wire error")
            };
            assert_eq!(code, expected);
            assert!(!message.contains(&pane.pass));
            match expected {
                "not-allowed" => assert_eq!(message, "only the person may dismiss a question"),
                "store-failed" => assert_eq!(message, "board store failed"),
                _ => assert_eq!(message, "member board connection refused"),
            }
        };
        check(BoardCall::QuestionDismiss { message_id: "m-1".into() }, "not-allowed");
        team.unassign(&pane);
        check(BoardCall::Show { tasks: None }, "scope-mismatch");
        team.rt.board.ledger().task_set_assignee(pane.key.task.unwrap(), Some(pane.key.member), 3).unwrap();
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.execute_batch("ALTER TABLE run_grants RENAME TO missing_grants").unwrap();
        check(BoardCall::Started, "store-failed");
        team.wrong_generation(&pane);
        check(BoardCall::Inbox, "pane-gone");
        team.untouched(&pane);
    }

    #[tokio::test]
    async fn inbox_on_member_line_requires_bound_grant() {
        let tmp = project_scratch();
        let team = Team::new(tmp.path());
        let older = team.spawn("worker", MemberRole::Worker);
        let ledger = team.rt.board.ledger();
        // A valid grant alone cannot route a plain Ask or Inbox to a missing pane.
        team.uninstall(&older);
        for action in [ask(), BoardCall::Inbox] {
            let result = team.rt.handle(Some(&older.pass), None, Some("bad"), Some("fixture-op"), action);
            assert_eq!(result.unwrap_err().code(), "pane-gone");
        }
        team.install(&older);
        team.untouched(&older);
        assert!(ledger.unanswered_questions_from(older.key.member).unwrap().is_empty());
        // A separate plain Ask can succeed on an opted-in run without proving
        // its line, consuming the first attempt or acknowledging the head.
        team.rt.handle(Some(&older.pass), None, None, Some("plain-ask"), ask()).unwrap();
        assert_eq!(ledger.unanswered_questions_from(older.key.member).unwrap().len(), 1);
        assert_eq!(team.state(&older), (State::Pending, None));
        team.untouched(&older);
        let pane = team.sibling(&older);
        let (scope, conn) = team.ready(&pane);
        let first = team.rt.next_unread(older.key).unwrap();
        let second = team.rt.next_unread(pane.key).unwrap();
        assert_ne!(first, second);
        for pass in [None, Some(older.pass.as_str()), Some("wrong")] {
            let result = team.rt.handle_member(&scope, pass, None, Some("bad"), Some("fixture-op"), BoardCall::Inbox);
            assert_eq!(result.unwrap_err().code(), "scope-mismatch");
        }
        let plain = || team.rt.handle(Some(&pane.pass), None, Some("bad"), Some("fixture-op"), BoardCall::Inbox);
        assert_eq!(plain().unwrap_err().code(), "link-not-ready");
        assert_eq!(team.state(&pane), (State::Ready, Some(conn.id)));
        assert_eq!(team.state(&older), (State::Pending, None));
        assert_eq!(ledger.unread_for_member(pane.key.member).unwrap().len(), 2);
        let read = call(&team, &scope, &pane, "fixture-op", BoardCall::Inbox).unwrap();
        assert!(matches!(read, BoardReply::Inbox { again: false, .. }));
        assert_eq!(plain().unwrap_err().code(), "link-not-ready");
        assert_eq!(team.rt.next_unread(older.key), Some(first));
        assert_eq!(team.rt.next_unread(pane.key), None);
        assert_eq!(ledger.turn_under_way(pane.key.member).unwrap(), Some((10_000, Some(second), 0)));
        assert!(ledger.conversation_of(older.key.member, older.key.task).unwrap().is_none());
        assert_eq!(ledger.conversation_of(pane.key.member, pane.key.task).unwrap().unwrap().1, "fixture-session");
        // A sibling already owns this turn. Its refusal is a board decision
        // and leaves both current lines and the original receipt alone.
        let (other, other_conn) = team.ready(&older);
        let delivery = || {
            let slots = team.rt.slots();
            [older.key, pane.key].map(|key| {
                let slot = &slots[&key];
                assert!(slot.link_incident.is_none());
                let live = slot.live.as_ref().unwrap();
                (
                    live.telling.clone(),
                    live.first,
                    live.has_read,
                    live.early_read,
                    live.read_this_turn.as_ref().and_then(Brought::kept),
                    live.submitted_after,
                    slot.told_unread,
                    slot.newest_seen,
                )
            })
        };
        let before = delivery();
        let receipt = |key: PaneKey, op: &str| {
            let scope = cf_ledger::project_incarnation_receipt_scope(
                &team.project,
                &format!("m:{}:t:{}", key.member, key.task.unwrap()),
            );
            ledger.operation_receipt_get(&scope, op).unwrap()
        };
        let original = receipt(pane.key, "fixture-op").unwrap();
        let mut changes = team.rt.subscribe();
        // Consume Ready's permit before watching for a spurious delivery wake.
        let mut prior = std::pin::pin!(team.rt.wake.notified());
        assert!(prior.as_mut().enable());
        let mut wake = std::pin::pin!(team.rt.wake.notified());
        assert!(!wake.as_mut().enable());
        let err = call(&team, &other, &older, "other", BoardCall::Inbox).unwrap_err();
        assert_eq!(err.code(), "refused");
        assert!(!wake.as_mut().enable());
        assert!(matches!(changes.try_recv(), Err(broadcast::error::TryRecvError::Empty)));
        assert_eq!(team.state(&older), (State::Ready, Some(other_conn.id)));
        assert_eq!(team.state(&pane), (State::Ready, Some(conn.id)));
        assert_eq!(delivery(), before);
        assert!(receipt(older.key, "other").is_none());
        assert_eq!(receipt(pane.key, "fixture-op"), Some(original));
        assert_eq!(ledger.turn_under_way(pane.key.member).unwrap(), Some((10_000, Some(second), 0)));
        assert_eq!(team.rt.next_unread(pane.key), None);
        assert_eq!(team.rt.next_unread(older.key), Some(first));
        assert!(!team.rt.slots()[&older.key].live.as_ref().unwrap().has_read);
        assert!(ledger.conversation_of(older.key.member, older.key.task).unwrap().is_none());
    }

    #[tokio::test]
    async fn only_current_line_can_replay_and_same_turn_takes_one_head() {
        let tmp = project_scratch();
        let team = Team::new(tmp.path());
        let pane = team.spawn("worker", MemberRole::Worker);
        let (scope, _) = team.ready(&pane);
        let ledger = team.rt.board.ledger();
        let mut next = ledger.unread_for_member(pane.key.member).unwrap().remove(0);
        next.body = "next".to_owned();
        let second = ledger
            .message_add(
                &cf_ledger::NewMessage {
                    project_id: next.project_id,
                    from: next.from,
                    to: next.to,
                    task_id: next.task_id,
                    kind: next.kind,
                    body: &next.body,
                    reply_to: None,
                    subject_member_id: None,
                },
                2,
            )
            .unwrap();
        let read = call(&team, &scope, &pane, "fixture-op", BoardCall::Inbox).unwrap();
        let BoardReply::Inbox { messages, more: 1, again: false, .. } = &read else { panic!("expected first head") };
        assert_eq!(messages.len(), 1);
        assert_eq!(team.rt.next_unread(pane.key), Some(second.id));
        team.rt.slots().get_mut(&pane.key).unwrap().told_unread = true;
        let (current, _) = team.ready(&pane);
        for action in [BoardCall::Inbox, ask(), BoardCall::Started, BoardCall::RoleBrief] {
            let result =
                team.rt.handle_member(&scope, Some(&pane.pass), None, Some("stale"), Some("fixture-op"), action);
            assert_eq!(result.unwrap_err().code(), "connection-replaced");
        }
        assert_eq!(call(&team, &current, &pane, "fixture-op", BoardCall::Inbox).unwrap(), read);
        let again = call(&team, &current, &pane, "another", BoardCall::Inbox).unwrap();
        let mut expected = read;
        // The second call reads the same message from the store, now stamped
        // with the first call's receipt. Identity, content and brief stay exact.
        if let BoardReply::Inbox { messages, again, .. } = &mut expected {
            *again = true;
            assert_eq!(messages[0].read_at_ms, None);
            messages[0].read_at_ms = Some(10_000);
        }
        assert_eq!(again, expected);
        assert_eq!(team.rt.next_unread(pane.key), Some(second.id));
        assert!(team.rt.slots()[&pane.key].told_unread);
        let asked = call(&team, &current, &pane, "ask", ask()).unwrap();
        assert_eq!(call(&team, &current, &pane, "ask", ask()).unwrap(), asked);
        assert_eq!(ledger.unanswered_questions_from(pane.key.member).unwrap().len(), 1);
        team.revoke(&pane);
        for (op, action) in [("fixture-op", BoardCall::Inbox), ("ask", ask()), ("look", BoardCall::Started)] {
            let result = team.rt.handle_member(&current, Some(&pane.pass), None, Some("stale"), Some(op), action);
            assert_eq!(result.unwrap_err().code(), "grant-invalid");
        }
        assert_eq!(ledger.conversation_of(pane.key.member, pane.key.task).unwrap().unwrap().1, "fixture-session");
    }

    #[tokio::test]
    async fn lost_grant_at_receipt_rolls_back_bound_inbox_and_ask() {
        let tmp = project_scratch();
        let (rt, db) = file_runtime(tmp.path());
        let team = Team::with_runtime(tmp.path(), rt);
        let pane = team.spawn("worker", MemberRole::Worker);
        let (scope, _) = team.ready(&pane);
        let ledger = team.rt.board.ledger();
        let original = ledger.task(pane.key.task.unwrap()).unwrap().unwrap();
        let head = team.rt.next_unread(pane.key);
        let mut changes = team.rt.subscribe();
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER lose_grant AFTER INSERT ON operation_receipts BEGIN
          UPDATE run_grants SET revoked_at_ms = 10001;
          END;",
        )
        .unwrap();
        for action in [BoardCall::Inbox, ask()] {
            assert_eq!(call(&team, &scope, &pane, "fixture-op", action).unwrap_err().code(), "grant-invalid");
            team.untouched(&pane);
            assert_eq!(team.rt.next_unread(pane.key), head);
            assert_eq!(ledger.task(original.id).unwrap().unwrap(), original);
            assert!(ledger.unanswered_questions_from(pane.key.member).unwrap().is_empty());
            assert!(matches!(changes.try_recv(), Err(broadcast::error::TryRecvError::Empty)));
        }
        conn.execute_batch("DROP TRIGGER lose_grant").unwrap();
        call(&team, &scope, &pane, "fixture-op", BoardCall::Inbox).unwrap();
        team.read(&pane);
        assert!(changes.try_recv().is_ok());
    }
    // Pause the real session probe between authentication and the board turn.
    // The test can take the turn here, so no sleeps or guesses about lock order.
    struct Probe {
        entered: std::sync::mpsc::Sender<()>,
        release: Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl Harness for Probe {
        fn id(&self) -> &'static str {
            "mock"
        }
        fn flags(&self) -> &'static [Flag] {
            &[]
        }
        fn launch(&self, _: &MemberLaunch<'_>) -> LaunchSpec {
            unreachable!()
        }
        fn names_a_conversation(&self, _: &[String]) -> bool {
            self.entered.send(()).unwrap();
            self.release.lock().unwrap().recv_timeout(Duration::from_secs(10)).unwrap();
            true
        }
    }

    #[tokio::test]
    async fn ask_on_replaced_run_is_refused_once() {
        for (case, action, expected) in [
            ("legacy", ask(), "pane-gone"),
            ("restart", ask(), "pane-gone"),
            ("replace", ask(), "connection-replaced"),
            ("revoke", BoardCall::Inbox, "grant-invalid"),
            ("close", BoardCall::Inbox, "connection-replaced"),
            ("replace", BoardCall::RoleBrief, "connection-replaced"),
            ("role", BoardCall::Started, "scope-mismatch"),
            ("reassign", BoardCall::Show { tasks: None }, "scope-mismatch"),
            ("shutdown", ask(), "pane-gone"),
        ] {
            let tmp = project_scratch();
            let (entered, waiting) = std::sync::mpsc::channel();
            let (resume, release) = std::sync::mpsc::channel();
            let probe = Arc::new(Probe { entered, release: Mutex::new(release) });
            let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![probe]);
            let team = Team::with_runtime(tmp.path(), rt.clone());
            let pane = team.spawn("worker", MemberRole::Worker);
            let key = pane.key;
            let (scope, conn) = team.ready(&pane);
            let scope = if case == "legacy" {
                team.opt_out(&pane);
                None
            } else {
                Some(scope)
            };
            let ledger = rt.board.ledger();
            ledger.conversation_set(key.member, key.task, "mock", "kept", 1).unwrap();
            let task = ledger.task(key.task.unwrap()).unwrap().unwrap();
            let pass = pane.pass.clone();
            let run = rt.clone();
            let pending = tokio::task::spawn_blocking(move || match scope.as_ref() {
                Some(scope) => run.handle_member(scope, Some(&pass), None, Some("stale"), Some("fixture-op"), action),
                None => run.handle(Some(&pass), None, Some("stale"), Some("fixture-op"), action),
            });
            waiting.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(rt.turn.try_lock().is_ok());
            match case {
                "legacy" | "restart" => {
                    let replacement = team.restart(&pane);
                    if case == "legacy" {
                        team.opt_out(&replacement);
                    }
                }
                "replace" => {
                    team.ready(&pane);
                }
                "revoke" => team.revoke(&pane),
                "close" => conn.close(),
                "role" => team.change_role(&pane),
                "reassign" => team.unassign(&pane),
                "shutdown" => rt.closing(),
                _ => unreachable!(),
            }
            resume.send(()).unwrap();
            assert_eq!(pending.await.unwrap().unwrap_err().code(), expected, "{case}");
            assert!(ledger.unanswered_questions_from(key.member).unwrap().is_empty());
            assert_eq!(ledger.unread_for_member(key.member).unwrap().len(), 1);
            let bare = format!("m:{}:t:{}", key.member, task.id);
            let scoped = cf_ledger::project_incarnation_receipt_scope(&team.project, &bare);
            assert!(ledger.operation_receipt_get(&bare, "fixture-op").unwrap().is_none());
            assert!(ledger.operation_receipt_get(&scoped, "fixture-op").unwrap().is_none());
            assert!(ledger.turn_under_way(key.member).unwrap().is_none());
            assert_eq!(ledger.conversation_of(key.member, key.task).unwrap().unwrap().1, "kept");
            if case != "reassign" {
                assert_eq!(ledger.task(task.id).unwrap().unwrap(), task);
            }
            let slots = rt.slots();
            let live = slots[&key].live.as_ref().unwrap();
            assert!(!live.has_read && !live.session_used);
            assert_eq!(live.acked, AckedRevisions::default());
            assert_eq!(live.telling, Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
        }
    }
}

#[cfg(unix)]
mod links {
    use super::*;
    use crate::board::member_link::{LinkLoss, LinkState};
    use crate::board::watchers::TurnEnd;
    use cf_proto::{MessageKind, TaskState};
    use FirstAttempt::*;
    use ProgramState::{Blocked, Error, Idle, Working};

    /// Same host, ledger, grant and process proof as the member socket fixtures.
    /// A cat PTY stays live across human Enters. Automated writes are recorded
    /// at reservation, so we can fail a write and control each completion.
    struct Run {
        rt: Arc<BoardRuntime>,
        key: PaneKey,
        pane: String,
        pid: u32,
        grant: &'static str,
        role: MemberRole,
        owner: i64,
        project: Project,
        clock: Arc<ManualClock>,
        inbox_calls: std::cell::Cell<usize>,
        team: fixture::Team,
        _tmp: tempfile::TempDir,
    }

    type Connection = (BoundMember, LinkConn);

    impl Run {
        fn new(role: MemberRole) -> Self {
            Self::with_harnesses(role, vec![])
        }

        fn with_harnesses(role: MemberRole, harnesses: Vec<Arc<dyn Harness>>) -> Self {
            Self::in_env(role, harnesses, &[])
        }

        /// On a host whose terminals are started with `vars` too, as from the person's login shell.
        fn in_env(role: MemberRole, harnesses: Vec<Arc<dyn Harness>>, vars: &[(&str, &str)]) -> Self {
            let tmp = member_calls::project_scratch();
            let clock = Arc::new(ManualClock::at(10_000));
            let mut rt = make_runtime_with(tmp.path(), clock.clone(), harnesses);
            let unshared = Arc::get_mut(&mut rt).unwrap();
            vars.iter().for_each(|&(name, value)| unshared.cfg.env.set(name, value));
            // Leave room for an older, expired 180s deadline before a current loss.
            unshared.began = Instant::now() - Duration::from_secs(300);
            let team = fixture::Team::with_runtime(tmp.path(), rt.clone());
            let project = rt.board.ledger().project(1).unwrap().unwrap();
            let owner = rt.board.ledger().chief(project.id).unwrap().unwrap().id;
            let member = match role {
                MemberRole::Chief => rt.board.ledger().chief(project.id).unwrap().unwrap(),
                _ => member_on(&rt, &project, "seat", role, "mock", None),
            };
            let key = if member.standing() {
                PaneKey::own(member.id)
            } else {
                let key = routed_task_on(&rt, &project, &member);
                rt.board.ledger().task_set_given_by(key.task.unwrap(), Some(owner)).unwrap();
                key
            };
            let grant = "rg-test";
            let (pane, pid) = Self::install(&rt, &project, key, role, grant, 7);
            Self {
                rt,
                key,
                pane,
                pid,
                grant,
                role,
                owner,
                project,
                clock,
                inbox_calls: std::cell::Cell::new(0),
                team,
                _tmp: tmp,
            }
        }

        fn install(
            rt: &BoardRuntime,
            project: &Project,
            key: PaneKey,
            role: MemberRole,
            pass: &str,
            generation: i64,
        ) -> (String, u32) {
            let mut cfg = PaneConfig::new("/bin/cat", project.dir.clone()).with_env(rt.env());
            cfg.inherit = Some(Vec::new());
            let pane = rt.panes.spawn(cfg).unwrap();
            let program = rt.panes.get(&pane).unwrap().program().unwrap();
            let pid = program.pid;
            rt.programs().known.push(MemberProgram {
                member_id: key.member,
                pane_id: pane.clone(),
                program,
                identity: None,
            });
            rt.board.ledger().run_grant_issue(pass, key.member, key.task, generation, 1).unwrap();
            let mut live = dummy_live_pane(&pane, pass, Telling::new(Way::Typed { enter_after_ms: 300 }, 0, 0));
            live.supports_mcp = true;
            live.telling.status(0, Some(Idle));
            let mut link = MemberLink::pending(generation, role, rt.wall_now());
            link.writes = Some(Default::default());
            live.link = Some(link);
            rt.slots().entry(key).or_default().live = Some(live);
            (pane, pid)
        }

        fn worker() -> Self {
            let run = Self::new(MemberRole::Worker);
            run.queue("m1");
            run
        }

        fn unbriefed(&self) {
            self.live(|live| {
                live.acked = AckedRevisions::default();
                live.telling.ask_for_role_boot();
            });
        }

        fn writes(&self) -> Vec<(Step, &'static str)> {
            self.live(|live| live.link.as_ref().unwrap().writes.as_ref().unwrap().actions.clone())
        }

        fn live<T>(&self, f: impl FnOnce(&mut LivePane) -> T) -> T {
            f(self.rt.slots().get_mut(&self.key).unwrap().live.as_mut().unwrap())
        }

        fn first(&self) -> FirstAttempt {
            self.live(|live| live.first)
        }

        fn state(&self) -> LinkState {
            self.live(|live| live.link.as_ref().unwrap().state)
        }

        fn shown(&self) -> Option<cf_proto::BoardLinkState> {
            let member = self.rt.board.ledger().member(self.key.member).unwrap().unwrap();
            let links = self.rt.member_view(&member, Viewer::Person).unwrap().board_links?;
            links.iter().find(|link| link.task == self.key.task.map(cf_proto::board::task_label)).map(|link| link.state)
        }

        fn incident(&self) -> Option<LinkIncident> {
            self.rt.slots()[&self.key].link_incident
        }

        fn telling(&self) -> Telling {
            self.live(|live| live.telling.clone())
        }

        fn actions(&self) -> Vec<Step> {
            self.writes()
                .into_iter()
                .map(|(step, pointer)| {
                    assert_eq!(pointer, text::POINTER_MCP);
                    step
                })
                .collect()
        }

        fn note(&self, key: PaneKey, from: Party, body: &str) -> i64 {
            self.rt
                .board
                .ledger()
                .message_add(
                    &cf_ledger::NewMessage {
                        project_id: self.project.id,
                        to: Party::Member(key.member),
                        from,
                        task_id: key.task,
                        kind: MessageKind::Note,
                        body,
                        reply_to: None,
                        subject_member_id: None,
                    },
                    1,
                )
                .unwrap()
                .id
        }

        /// A message it reads in a turn of its own, in its place in line: the board's, as the
        /// team's about one task come together (`T-415`).
        fn queue(&self, body: &str) -> i64 {
            self.note(self.key, Party::Board, body)
        }

        fn owner_inbox(&self) -> Vec<cf_ledger::Message> {
            self.rt.board.ledger().unread_for_member(self.owner).unwrap()
        }

        fn unread(&self) -> Vec<i64> {
            self.rt
                .board
                .ledger()
                .unread_for_member(self.key.member)
                .unwrap()
                .into_iter()
                .filter(|m| m.task_id == self.key.task)
                .map(|m| m.id)
                .collect()
        }

        fn task(&self) -> cf_ledger::Task {
            self.rt.board.ledger().task(self.key.task.unwrap()).unwrap().unwrap()
        }

        fn ready(&self) -> Connection {
            self.reconnect(None)
        }

        fn bind(&self, prior: Option<u64>) -> Connection {
            let conn = LinkConn::new();
            let scope =
                self.rt.bind_member(self.pid, conn.clone(), Some(self.grant.into()), Some(self.role), prior).unwrap();
            (scope, conn)
        }

        fn reconnect(&self, prior: Option<u64>) -> Connection {
            let bound = self.bind(prior);
            self.rt.ready_member(&bound.0).unwrap();
            bound
        }

        fn close(&self, (scope, conn): &Connection) -> UptimeMs {
            conn.close();
            self.rt.member_closed(scope);
            self.live(|live| live.link.as_ref().unwrap().lost_at.unwrap())
        }

        fn fault(&self) {
            let result = self.rt.bind_member(self.pid, LinkConn::new(), None, None, None);
            assert!(matches!(result, Err(cf_proto::HostErrorCode::MemberContextMissing)));
        }

        fn call(&self, scope: &BoundMember, op: &str, call: BoardCall) -> Result<BoardReply, BoardError> {
            if matches!(call, BoardCall::Inbox) {
                self.inbox_calls.set(self.inbox_calls.get() + 1);
            }
            self.rt.handle_member(scope, Some(self.grant), None, None, Some(op), call)
        }

        fn read(&self, scope: &BoundMember, op: &str, again: bool) -> cf_proto::board::MessageView {
            let BoardReply::Inbox { mut messages, again: replay, .. } = self.call(scope, op, BoardCall::Inbox).unwrap()
            else {
                panic!("expected Inbox")
            };
            assert_eq!(replay, again);
            assert_eq!(messages.len(), 1);
            messages.remove(0)
        }

        fn step(&self, at: u64) {
            self.rt.step_at(self.key, || UptimeMs(at));
        }

        fn pass(&self, at: u64) {
            self.rt.more_may_have_arrived(self.key);
            self.step(at);
            self.rt.tell_of_what_did_not_arrive(self.key);
        }

        fn keys(&self, at: u64, bytes: &[u8]) {
            self.rt.write_person_input_at(&self.pane, bytes, || UptimeMs(at)).unwrap();
        }

        fn status(&self, state: ProgramState) {
            assert!(self.rt.record_report(self.key, &self.pane, Some((state, None))).is_none());
        }

        fn done(&self) -> TurnEnd {
            self.rt.record_report(self.key, &self.pane, Some((ProgramState::Done, None))).unwrap()
        }

        fn callback(&self, end: TurnEnd, said: Option<&str>) {
            self.rt.turn_ended_as_known(end, None, said, Some((7, None, 2)));
        }

        fn deadline(&self, now: u64) -> Option<u64> {
            let base = Instant::now();
            self.rt
                .next_delivery_deadline(UptimeMs(now), base)
                .map(|at| now + u64::try_from(at.duration_since(base).as_millis()).unwrap())
        }

        fn line(&self) {
            self.pass(1_000);
            assert!(matches!(self.first(), LineAwaitingEnter { .. }));
            assert_eq!(self.actions(), [Step::TypeLine { upto: self.unread()[0] }]);
        }

        fn submitted(&self) {
            self.line();
            self.pass(1_299);
            assert_eq!(self.actions().len(), 1);
            self.pass(1_300);
            assert_eq!(self.first(), Submitted { at: UptimeMs(1_300) });
            assert_eq!(self.actions()[1..], [Step::PressEnter]);
        }

        fn attempts_frozen(&self, since: u64) {
            let before = self.telling();
            let writes = self.actions();
            for delta in [300, 4000, 8000, 12000, 16000, 200_000] {
                self.pass(since + delta);
                assert_eq!(self.actions(), writes);
                assert_eq!(self.telling(), before);
            }
            assert!(!self.rt.slots()[&self.key].told_unread);
            assert!(self.owner_inbox().is_empty());
        }

        fn queue_door(taken_within_ms: u64) -> DeliveryDoor {
            DeliveryDoor::Command {
                program: "synthetic".into(),
                args: vec!["{session}".into(), "{line}".into()],
                enter_after_ms: 300,
                taken_within_ms,
            }
        }

        /// A terminal idle since 0 behind the queue door, its conversation not proven yet.
        fn unproven_command(&self, taken_within_ms: u64) {
            self.live(|live| {
                live.door = Self::queue_door(taken_within_ms);
                live.telling = Telling::new(way_of(&live.door), 0, 0);
                live.telling.status(0, Some(Idle));
            });
        }

        fn prove(&self) {
            self.live(|live| assert!(live.telling.thread_proved("current", cf_engine::Proof::Call)));
        }

        fn command(&self) {
            self.unproven_command(2_000);
            self.prove();
        }

        fn command_ended(&self, outcome: cf_engine::Outcome) {
            let (run_gen, token) = self.live(|live| {
                let dispatch = live.dispatch.as_ref().expect("expected in-flight dispatch");
                (dispatch.run_gen, dispatch.token)
            });
            self.rt.command_ended(self.key, &self.pane, run_gen, token, outcome, None);
        }
    }

    #[tokio::test]
    async fn role_boot_once_then_empty_inbox_commits_role_rules_and_team() {
        for role in [MemberRole::Chief, MemberRole::Counsel] {
            let r = Run::new(role);
            r.unbriefed();
            let ledger = r.rt.board.ledger();
            let rules = cf_proto::GlobalRules { all: "Follow project conventions.".to_owned(), ..Default::default() };
            ledger.project_rules_set(r.project.id, &rules).unwrap();
            member_on(&r.rt, &r.project, "w1", MemberRole::Worker, "mock", None);
            assert!(r.unread().is_empty());
            r.step(1_000);
            r.step(1_299);
            assert!(r.telling().line_waits_for_enter());
            // The delivery loop must find this pane for Enter even with no mail.
            r.rt.deliver();
            r.rt.deliver();
            let boot = text::role_boot(true);
            assert_eq!(r.writes(), [(Step::TypeLine { upto: 0 }, boot), (Step::PressEnter, boot)]);
            assert!(!r.live(|live| live.wants_role_boot()));
            let conn = r.ready();
            r.status(Working);
            let BoardReply::Inbox { messages, brief: Some(brief), standing: Some(team), more: 0, .. } =
                r.call(&conn.0, "boot", BoardCall::Inbox).unwrap()
            else {
                panic!("expected brief and team with the first empty inbox");
            };
            assert!(messages.is_empty());
            let member = ledger.member(r.key.member).unwrap().unwrap();
            assert_eq!(brief, r.rt.role_brief_for(&member, role, text::Channel::Mcp));
            assert!(brief.contains("Follow project conventions.") && team.contains("@w1: worker"));
            r.live(|live| {
                assert!(live.has_read && live.team_told.is_some() && !live.wants_role_boot());
            });
            assert_eq!(r.live(|live| live.acked), r.rt.brief_of(&member, r.key).revisions());
            let end = r.done();
            r.callback(end, None);
            r.rt.deliver();
            assert_eq!(r.writes().len(), 2);
        }
    }

    /// Mail that waited through the launch is read in the turn the harness starts on: no line is
    /// typed before that turn, nor after it.
    #[tokio::test]
    async fn role_boot_at_launch_types_no_second_line_for_waiting_mail() {
        for turn_begins in [true, false] {
            let r = Run::new(MemberRole::Chief);
            r.live(|live| {
                live.acked = AckedRevisions::default();
                live.telling.role_boot_launched(1_000);
            });
            let mail = r.note(r.key, Party::Person, "waiting since before the launch");
            let until = 1_000 + cf_engine::telling::DOOR_GRACE_MS;
            assert_eq!(r.deadline(1_000), Some(until));
            r.step(until - 1);
            assert!(r.writes().is_empty());
            if turn_begins {
                let conn = r.ready();
                r.status(Working);
                let BoardReply::Inbox { messages, brief: Some(_), .. } =
                    r.call(&conn.0, "boot", BoardCall::Inbox).unwrap()
                else {
                    panic!("expected the mail and the brief in the first turn");
                };
                assert_eq!(messages.len(), 1);
                let end = r.done();
                r.callback(end, None);
                r.rt.deliver();
                assert!(r.writes().is_empty());
            } else {
                r.step(until);
                assert_eq!(r.writes(), [(Step::TypeLine { upto: mail }, text::POINTER_MCP)]);
            }
        }
    }

    #[tokio::test]
    async fn role_boot_handles_mail_arriving_before_enter_or_before_the_read() {
        for before_enter in [true, false] {
            let r = Run::new(MemberRole::Chief);
            r.unbriefed();
            r.step(1_000);
            let send = || r.note(r.key, Party::Person, "Please start work.");
            if before_enter {
                send();
            }
            r.pass(1_300);
            if !before_enter {
                send();
            }
            let boot = text::role_boot(true);
            assert!(boot.contains("Act on any messages. Only if the inbox is empty"));
            assert_eq!(r.writes(), [(Step::TypeLine { upto: 0 }, boot), (Step::PressEnter, boot)]);
            let conn = r.ready();
            r.status(Working);
            let message = r.read(&conn.0, "boot", false);
            assert_eq!(message.body, "Please start work.");
            assert!(r.unread().is_empty());
            r.callback(r.done(), None);
            r.rt.deliver();
            assert_eq!(r.writes().len(), 2);
        }
    }

    #[tokio::test]
    async fn role_boot_finishes_its_line_before_a_pending_change_at_rest() {
        for connected in [false, true] {
            let r = Run::new(MemberRole::Chief);
            let _conn = connected.then(|| r.ready());
            r.unbriefed();
            r.step(1_000);
            assert!(r.telling().role_boot_in_prompt());
            r.rt.slots().get_mut(&r.key).unwrap().change_at_rest = true;
            r.rt.deliver();
            assert_eq!(r.writes()[1].0, Step::PressEnter);
            assert!(r.rt.slots()[&r.key].change_at_rest);
            let conn = _conn.unwrap_or_else(|| r.ready());
            r.status(Working);
            r.call(&conn.0, "boot", BoardCall::Inbox).unwrap();
            r.callback(r.done(), None);
            r.rt.deliver();
            assert!(!r.rt.slots()[&r.key].change_at_rest);
            assert!(r.live(|live| live.is_at_rest(r.rt.uptime_ms())));
            assert_eq!(r.writes().len(), 2);
        }
    }

    #[tokio::test]
    async fn role_boot_finishes_a_pending_first_line_before_a_deferred_switch() {
        for ready_before_enter in [false, true] {
            let r = Run::with_harnesses(MemberRole::Chief, vec![Arc::new(MockHarness("mock"))]);
            r.unbriefed();
            r.step(1_000);
            assert!(matches!(r.first(), LineAwaitingEnter { .. }));
            let switch = BoardCall::MemberSwitch {
                name: "chief".into(),
                harness: "mock".into(),
                model: Some("next-model".into()),
                effort: None,
                read: None,
                now: false,
                skip_history: true,
            };
            let reply = r.rt.handle(None, Some(&r.project.slug), None, None, switch).unwrap();
            assert!(matches!(reply, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::Deferred), .. }));
            let connection = ready_before_enter.then(|| r.ready());
            r.rt.deliver();
            assert!(matches!(r.first(), Submitted { .. }));
            assert_eq!(r.writes().len(), 2);
            assert_eq!(r.writes()[1].0, Step::PressEnter);
            let ledger = r.rt.board.ledger();
            assert!(ledger.switch_of(r.key.member).unwrap().is_some());
            let conn = connection.unwrap_or_else(|| r.ready());
            r.status(Working);
            r.call(&conn.0, "boot", BoardCall::Inbox).unwrap();
            r.callback(r.done(), None);
            r.rt.deliver();
            assert!(ledger.switch_of(r.key.member).unwrap().is_none());
            assert_eq!(ledger.member(r.key.member).unwrap().unwrap().model.as_deref(), Some("next-model"));
        }
    }

    #[tokio::test]
    async fn role_boot_expiry_recovers_a_lost_link_in_the_same_pass() {
        let r = Run::new(MemberRole::Chief);
        r.unbriefed();
        let conn = r.ready();
        let at = r.rt.uptime_ms().as_u64() - 10_000;
        r.step(at - 300);
        r.step(at);
        r.close(&conn);
        // Backdate the real loss so its deadline precedes boot expiry.
        r.live(|live| live.link.as_mut().unwrap().lost_at = Some(UptimeMs(at + 100)));
        let mail = r.note(r.key, Party::Person, "Please start work.");
        let loss_due = UptimeMs(at + 2_100);
        r.rt.links_due(loss_due);
        assert!(r.rt.lost_links_due(loss_due).is_empty());
        assert_eq!(r.deadline(loss_due.as_u64()), Some(at + cf_engine::telling::TYPED_GRACE_MS));
        r.rt.deliver();
        assert!(r.incident().unwrap().relaunched);
        assert!(r.rt.board.ledger().run_grant_lookup(r.grant).unwrap().unwrap().revoked_at_ms.is_some());
        assert_eq!(r.unread(), [mail]);
        tokio::time::timeout(Duration::from_secs(5), async {
            while r.rt.slots()[&r.key].stop_guard.is_some() {
                r.rt.wake.notified().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn role_boot_silent_pane_returns_to_rest_without_resending() {
        for connected in [false, true] {
            let r = Run::new(MemberRole::Counsel);
            let _conn = connected.then(|| r.ready());
            r.unbriefed();
            // Put submission in the past, well inside the pending link's own timeout.
            let at = r.rt.uptime_ms().as_u64() - 10_000;
            r.step(at - 300);
            r.step(at);
            let until = at + cf_engine::telling::TYPED_GRACE_MS;
            assert_eq!(r.deadline(at), Some(until));
            assert!(!r.live(|live| live.is_at_rest(UptimeMs(until - 1))));
            r.rt.deliver();
            r.rt.deliver();
            assert!(r.live(|live| live.is_at_rest(r.rt.uptime_ms()) && !live.has_read && !live.wants_role_boot()));
            assert_eq!(r.writes().len(), 2);
        }
    }

    #[tokio::test]
    async fn role_boot_yields_to_mail_person_input_or_an_early_read() {
        let worker = Run::worker();
        worker.unbriefed();
        worker.submitted();
        assert!(!worker.live(|live| live.wants_role_boot()));
        worker.attempts_frozen(1_300);

        let native = Run::new(MemberRole::Chief);
        native.rt.deliver();
        assert!(native.writes().is_empty());

        let r = Run::new(MemberRole::Counsel);
        r.unbriefed();
        r.live(|live| {
            live.telling = Telling::new(Way::Typed { enter_after_ms: 300 }, 500, 0);
            live.telling.status(0, Some(Idle));
        });
        r.step(499);
        r.keys(499, b"\x1b[B");
        assert!(!r.live(|live| live.wants_role_boot()));
        r.step(60_000);
        assert!(r.writes().is_empty());

        let r = Run::new(MemberRole::Chief);
        r.unbriefed();
        let conn = r.ready();
        r.call(&conn.0, "early", BoardCall::Inbox).unwrap();
        assert!(!r.live(|live| live.wants_role_boot()));
        r.rt.deliver();
        assert!(r.writes().is_empty());
    }

    #[tokio::test]
    async fn role_boot_standalone_person_enter_preserves_submission_grace() {
        for enter in [b"\r".as_slice(), b"\x1b[13u", b"\x1b[13;1u"] {
            let r = Run::new(MemberRole::Chief);
            r.unbriefed();
            r.step(1_000);
            r.keys(1_100, enter);
            assert_eq!(r.first(), Submitted { at: UptimeMs(1_100) });
            assert!(r.telling().role_boot_submitted());
            assert!(!r.telling().prompt_held());
            assert_eq!(r.deadline(1_100), Some(1_100 + cf_engine::telling::TYPED_GRACE_MS));
            r.step(1_300);
            assert_eq!(r.writes().len(), 1);
        }
    }

    #[tokio::test]
    async fn role_boot_never_enters_a_line_the_person_has_touched() {
        let r = Run::new(MemberRole::Chief);
        r.unbriefed();
        let _conn = r.ready();
        r.step(1_000);
        assert!(r.telling().line_waits_for_enter());
        r.keys(1_100, b"\x1b[D");
        assert!(!r.live(|live| live.wants_role_boot()));
        assert!(!r.telling().role_boot_submitted());
        assert!(r.telling().prompt_held());
        // Even a new message after the quiet period cannot enter the person's line.
        r.note(r.key, Party::Person, "new mail");
        r.rt.deliver();
        assert_eq!(r.writes().len(), 1);
        r.keys(60_000, b"\x03");
        r.rt.deliver();
        assert_eq!(r.writes()[1], (Step::TypeLine { upto: r.unread()[0] }, text::POINTER_MCP));
    }

    #[tokio::test]
    async fn role_boot_respects_command_reminders_and_uses_a_proven_thread_once() {
        let r = Run::new(MemberRole::Chief);
        r.unproven_command(2_000);
        r.unbriefed();
        let ledger = r.rt.board.ledger();
        let result = ledger
            .reminder_set(&cf_ledger::Reminder {
                member_id: r.key.member,
                task_id: None,
                head: 1,
                run_gen: 1,
                thread: "prior".into(),
                sent_at_ms: 100,
            })
            .unwrap();
        assert_eq!(result, cf_ledger::ReminderSet::Written);
        r.rt.deliver();
        assert!(r.writes().is_empty());

        let run = Run::new(MemberRole::Chief);
        run.command();
        run.unbriefed();
        run.rt.deliver();
        run.rt.deliver();
        assert_eq!(
            run.writes(),
            [(
                Step::Run { session: "current".into(), upto: 0, selection: run.telling().selection() },
                text::role_boot(true)
            )]
        );
        assert!(!run.live(|live| live.wants_role_boot()));
        run.command_ended(cf_engine::Outcome::Exit(true));
        let conn = run.ready();
        run.call(&conn.0, "boot", BoardCall::Inbox).unwrap();
        assert!(run.rt.board.ledger().reminder_of(run.key.member, None).unwrap().is_none());
    }

    #[tokio::test]
    async fn first_pointer_once_then_held() {
        let r = Run::worker();
        r.submitted();
        r.attempts_frozen(1_300);
        r.queue("coordinator");
        let first = r.note(r.key, Party::Person, "ahead");
        assert_eq!(r.rt.next_unread(r.key), Some(first));
        r.rt.on_session_switched(r.key, "cleared");
        r.attempts_frozen(1_300);
        r.ready();
        r.ready();
        r.attempts_frozen(1_300);
        assert_eq!(r.actions().len(), 2);
    }

    #[tokio::test]
    async fn first_attempt_rechecks_pause_stop_handoff() {
        let r = Run::worker();
        let ledger = r.rt.board.ledger();
        for at in [1_000, 1_300] {
            let before = r.first();
            r.rt.set_paused(r.project.id, true);
            r.step(at);
            r.rt.set_paused(r.project.id, false);
            ledger.member_set_stopped(r.key.member, true).unwrap();
            r.step(at);
            ledger.member_set_stopped(r.key.member, false).unwrap();
            stage_handoff(ledger, r.key.task.unwrap(), r.key.member, r.owner);
            r.step(at);
            discard_handoff(ledger, r.key.task.unwrap());
            r.rt.closing.store(true, std::sync::atomic::Ordering::SeqCst);
            r.step(at);
            r.rt.closing.store(false, std::sync::atomic::Ordering::SeqCst);
            assert_eq!(r.first(), before);
            r.step(at);
            assert_ne!(r.first(), before);
        }
        assert_eq!(r.actions().len(), 2);
    }

    fn sibling(r: &Run) -> (PaneKey, i64) {
        let member = r.rt.board.ledger().member(r.key.member).unwrap().unwrap();
        let key = routed_task_on(&r.rt, &r.project, &member);
        let id = r.note(key, Party::Person, "other");
        r.rt.slots().entry(key).or_default().live =
            Some(dummy_live_pane("other", "rg-sibling", Telling::new(Way::Typed { enter_after_ms: 300 }, 0, 0)));
        (key, id)
    }

    #[tokio::test]
    async fn first_enter_held_for_sibling_and_person_keys() {
        for edit in [false, true] {
            let r = Run::worker();
            r.line();
            let (_, id) = sibling(&r);
            let ledger = r.rt.board.ledger();
            ledger.turn_cut(r.key.member, 1, Some(id), text::CutBy::Host.code()).unwrap();
            r.step(1_300);
            assert!(matches!(r.first(), LineAwaitingEnter { .. }));
            if edit {
                r.keys(1_301, b"x");
            }
            ledger.turn_ended(r.key.member).unwrap();
            r.step(20_000);
            assert_eq!(r.first(), if edit { Cancelled } else { Submitted { at: UptimeMs(20_000) } });
            assert_eq!(r.actions().len(), if edit { 1 } else { 2 });
        }
    }

    #[tokio::test]
    async fn known_session_uses_one_run_no_enter() {
        use cf_engine::Outcome;
        for outcome in [Outcome::Exit(true), Outcome::Exit(false), Outcome::TimedOut, Outcome::NotStarted] {
            let r = Run::worker();
            r.command();
            let selection = r.live(|live| live.telling.selection());
            r.step(1_000);
            assert_eq!(r.first(), Submitted { at: UptimeMs(1_000) });
            assert_eq!(r.actions(), [Step::Run { session: "current".into(), upto: r.unread()[0], selection }]);
            r.command_ended(outcome);
            assert_eq!(
                r.rt.board.ledger().reminder_of(r.key.member, r.key.task).unwrap().is_some(),
                outcome != Outcome::NotStarted
            );
            assert_eq!(r.deadline(1_000), Some(181_000));
            r.attempts_frozen(1_000);
            r.ready();
            r.attempts_frozen(1_000);
        }
    }

    #[tokio::test]
    async fn held_steps_take_nothing() {
        for hold in 0..3 {
            let r = Run::worker();
            match hold {
                0 => {
                    r.close(&r.ready());
                }
                1 => {
                    r.submitted();
                    r.rt.links_due(UptimeMs(181_300));
                    assert_eq!(r.state(), LinkState::Unverified);
                }
                _ => {
                    r.submitted();
                }
            }
            let writes = r.actions();
            let head = r.unread()[0];
            for phase in 0..7 {
                let way = if phase == 4 { Way::File } else { Way::Typed { enter_after_ms: 300 } };
                r.live(|live| {
                    let mut t = Telling::new(way, 0, 0);
                    t.status(0, Some(Idle));
                    match phase {
                        1 => t.line_typed(0, head),
                        2 => {
                            t.line_typed(0, head);
                            t.enter_pressed(0);
                        }
                        3 => t.handed_in(0, head),
                        4 => live.door = DeliveryDoor::File { path: r._tmp.path().join("door") },
                        5 => {
                            t.line_typed(0, head);
                            t.enter_pressed(0);
                            t.status(1, Some(Working));
                            t.status(2, Some(Idle));
                        }
                        _ => {}
                    }
                    live.telling = t;
                });
                if phase == 6 {
                    r.command();
                }
                let before = r.telling();
                r.pass(200_000);
                assert_eq!(r.telling(), before);
                assert_eq!(r.actions(), writes);
                assert!(!r.rt.slots()[&r.key].told_unread);
            }
        }
    }

    #[tokio::test]
    async fn stale_ready_with_closed_conn_is_held() {
        let r = Run::worker();
        let conn = r.ready();
        r.pass(1_000);
        conn.1.close();
        assert_eq!(r.state(), LinkState::Ready);
        r.attempts_frozen(1_000);
        assert!(r.telling().line_waits_for_enter());
        r.rt.member_closed(&conn.0);
        r.ready();
        r.pass(1_300);
        assert_eq!(r.actions()[1..], [Step::PressEnter]);
    }

    #[tokio::test]
    async fn loss_freezes_in_flight_markers() {
        let r = Run::worker();
        let conn = r.ready();
        r.pass(1_000);
        r.pass(1_300);
        r.close(&conn);
        r.attempts_frozen(1_300);
        let before = r.telling();
        r.ready();
        assert_eq!(r.telling(), before);
        r.pass(5_299);
        assert_eq!(r.actions().len(), 2);
        r.pass(5_300);
        assert_eq!(r.actions()[2..], [Step::PressEnter]);
    }

    #[tokio::test]
    async fn late_proof_sends_nothing_while_outstanding() {
        let r = Run::worker();
        r.submitted();
        let before = r.telling();
        r.close(&r.ready());
        r.ready();
        assert_eq!(r.telling(), before);
        r.attempts_frozen(1_300);
        assert_eq!(r.first(), Submitted { at: UptimeMs(1_300) });
    }

    #[tokio::test]
    async fn restriction_survives_resend_ambiguous_write_callbacks() {
        for enter in [false, true] {
            let r = Run::worker();
            if enter {
                r.line();
            }
            r.live(|live| live.link.as_mut().unwrap().writes.as_mut().unwrap().fail = true);
            r.step(1_300);
            assert_eq!(r.first(), if enter { Submitted { at: UptimeMs(1_300) } } else { Cancelled });
            r.queue("behind");
            r.note(r.key, Party::Person, "new head");
            r.rt.on_session_switched(r.key, "changed");
            r.status(Working);
            let end = r.done();
            assert!(end.failed);
            r.ready();
            r.callback(end, Some("failed"));
            assert!(r.task().said.is_none());
            r.attempts_frozen(1_300);
            assert_eq!(r.actions().len(), if enter { 2 } else { 1 });
        }
        let r = Run::worker();
        r.command();
        r.step(1_000);
        r.rt.on_session_switched(r.key, "changed");
        r.command_ended(cf_engine::Outcome::TimedOut);
        r.attempts_frozen(1_000);
    }

    #[tokio::test]
    async fn cancelled_line_is_held_for_person() {
        for keys in [
            b"x".as_slice(),
            b"\x1b[D",
            b"\x1b[A",
            b"\x1b[200~\r\x1b[201~",
            b"all\r",
            b"\x7f",
            b"\x1b[3~",
            b"\x15",
            b"\x0b",
            b"\x17",
        ] {
            let r = Run::worker();
            r.line();
            r.keys(1_100, keys);
            assert_eq!(r.first(), Cancelled);
            assert!(r.telling().prompt_held());
            r.keys(1_150, b"\r");
            assert_eq!(r.first(), Cancelled);
            assert_eq!(r.deadline(1_200), None);
            r.rt.links_due(UptimeMs(300_000));
            assert!(r.incident().is_none());
            r.attempts_frozen(1_200);
        }
        for cause in 0..4 {
            let r = Run::worker();
            r.line();
            match cause {
                0 => r.rt.on_session_switched(r.key, "new"),
                1 => r.live(|live| live.telling.line_typed(1_001, 7)),
                2 => r.live(|live| live.telling.session("another")),
                _ => r.rt.board.ledger().run_grant_revoke_token("rg-test", 2).unwrap(),
            }
            r.step(1_300);
            assert_eq!(r.first(), Cancelled);
            assert_eq!(r.deadline(1_300), None);
            r.attempts_frozen(1_300);
        }
        for (rollback, release) in [(false, b"\r".as_slice()), (true, b"\x1b[13u")] {
            let r = Run::worker();
            if rollback {
                r.live(|live| live.link.as_mut().unwrap().writes.as_mut().unwrap().fail = true);
                r.step(1_000);
                r.live(|live| live.link.as_mut().unwrap().writes.as_mut().unwrap().fail = false);
                assert!(!r.telling().line_waits_for_enter());
            } else {
                r.line();
                r.keys(1_100, b"\x7f");
            }
            assert_eq!(r.first(), Cancelled);
            assert!(r.telling().prompt_held());
            let (scope, _) = r.ready();
            assert!(r.telling().prompt_held());
            assert_eq!(r.shown(), Some(cf_proto::BoardLinkState::PromptHeld));
            let next = r.queue("m2");
            r.status(Working);
            r.read(&scope, "read", false);
            assert_eq!(r.first(), Done);
            r.status(Idle);
            r.ready();
            r.status(Blocked);
            r.keys(1_200, b"\r");
            r.status(Idle);
            for keys in [b"\x1b[I".as_slice(), b"\x1b[200~", b"\r", b"\x1b[201~", b"all\r", b"\x1b[3~"] {
                r.keys(1_250, keys);
                assert!(r.telling().prompt_held());
            }
            assert_eq!(r.shown(), Some(cf_proto::BoardLinkState::PromptHeld));
            r.attempts_frozen(1_300);
            r.keys(202_000, release);
            assert!(!r.telling().prompt_held());
            assert_eq!(r.shown(), None);
            r.pass(213_000);
            assert_eq!(r.actions().len(), 2);
            assert_eq!(r.actions()[1], Step::TypeLine { upto: next });
        }
    }

    #[tokio::test]
    async fn person_enter_submits_first_attempt() {
        for key in [b"\r".as_slice(), b"\x1b[13u", b"\x1b[13;1u"] {
            let r = Run::worker();
            r.keys(1, b"\r");
            assert_eq!(r.first(), Unused);
            r.live(|live| live.telling = Telling::new(Way::Typed { enter_after_ms: 300 }, 0, 0));
            r.status(Idle);
            r.line();
            r.status(Blocked);
            r.keys(1_050, b"\r");
            assert!(matches!(r.first(), LineAwaitingEnter { .. }));
            r.status(Idle);
            r.keys(1_075, b"\x1b[I");
            assert!(matches!(r.first(), LineAwaitingEnter { .. }));
            assert!(r.rt.write_person_input_at("gone", b"\r", || UptimeMs(1_090)).is_err());
            r.keys(1_100, key);
            assert_eq!(r.first(), Submitted { at: UptimeMs(1_100) });
            assert!(!r.telling().prompt_held());
            assert_eq!(r.shown(), Some(cf_proto::BoardLinkState::Connecting));
            r.keys(1_200, b"\r");
            r.keys(1_205, b"edit");
            r.queue("another");
            r.note(r.key, Party::Person, "ahead");
            assert_eq!(r.deadline(1_205), Some(181_100));
            assert_eq!(r.deadline(181_099), Some(181_100));
            r.rt.links_due(UptimeMs(181_099));
            assert_eq!(r.state(), LinkState::Pending);
            r.attempts_frozen(1_100);
            let (scope, _) = r.ready();
            assert_eq!(r.deadline(1_205), None);
            r.attempts_frozen(1_100);
            assert_eq!(r.actions().len(), 1);
            r.read(&scope, "read", false);
            r.keys(2_000, b"\r");
            assert_eq!(r.first(), Done);
        }
        let r = Run::worker();
        r.ready();
        r.keys(1, b"\r");
        assert_eq!(r.first(), NotNeeded);

        let r = Run::worker();
        r.line();
        let pane = r.rt.panes.get(&r.pane).unwrap();
        pane.kill();
        assert!(pane.wait_ended());
        assert_eq!(r.rt.write_person_input(&r.pane, b"\r").unwrap_err().0, "write-failed");
        assert!(matches!(r.first(), LineAwaitingEnter { .. }));
        assert_eq!(r.live(|live| live.link_deadline()), None);
    }

    #[tokio::test]
    async fn held_terminal_keeps_first_chance() {
        let r = Run::worker();
        let ledger = r.rt.board.ledger();
        let at = 500_000;
        r.rt.slots().get_mut(&r.key).unwrap().stop_guard =
            Some(StopGuard { pane_id: "prior".into(), run_gen: 6, state: StopState::Ending });
        r.step(at);
        r.rt.slots().get_mut(&r.key).unwrap().stop_guard = None;
        ledger.task_set_assignee(r.key.task.unwrap(), None, 2).unwrap();
        r.step(at);
        ledger.task_set_assignee(r.key.task.unwrap(), Some(r.key.member), 3).unwrap();
        stage_handoff(ledger, r.key.task.unwrap(), r.key.member, r.owner);
        r.step(at);
        discard_handoff(ledger, r.key.task.unwrap());
        r.keys(1, b"draft");
        r.step(at);
        r.rt.links_due(UptimeMs(at));
        assert_eq!(r.first(), Unused);
        assert!(r.actions().is_empty());
        r.keys(at, b"\x15");
        r.step(at + 9_999);
        assert_eq!(r.first(), Unused);
        r.step(at + 10_000);
        assert!(matches!(r.first(), LineAwaitingEnter { .. }));
    }

    #[tokio::test]
    async fn only_fresh_verified_read_completes_first() {
        let r = Run::worker();
        let (other, id) = sibling(&r);
        let ledger = r.rt.board.ledger();
        r.submitted();
        let conn = r.ready();
        let before = r.first();
        r.live(|live| live.telling.more_arrived());
        r.rt.on_session_switched(r.key, "new");
        let denied = r.call(&conn.0, "denied", BoardCall::QuestionDismiss { message_id: "m-1".into() });
        assert_eq!(denied.unwrap_err().code(), "not-allowed");
        ledger.turn_cut(other.member, 1, Some(id), text::CutBy::Host.code()).unwrap();
        assert_eq!(r.call(&conn.0, "conflict", BoardCall::Inbox).unwrap_err().code(), "refused");
        assert_eq!(r.first(), before);
        ledger.turn_ended(other.member).unwrap();
        r.status(Working);
        let read = r.read(&conn.0, "first", false);
        assert_eq!(r.first(), Done);
        let next = r.queue("next");
        r.close(&conn);
        let (scope, _) = r.ready();
        let incident = r.incident().unwrap();
        assert_eq!(r.read(&scope, "first", false), read);
        let replay = r.read(&scope, "again", true);
        assert_eq!((replay.id, replay.body), (read.id, read.body));
        assert_eq!(r.unread(), [next]);
        assert_eq!(r.incident(), Some(incident));
        assert_eq!(r.rt.next_unread(other), Some(id));
        r.pass(2_000);
        assert_eq!(r.actions().len(), 2);
    }

    #[tokio::test]
    async fn no_deadline_churn() {
        let r = Run::worker();
        r.submitted();
        assert_eq!(r.deadline(1_300), Some(181_300));
        assert_eq!(r.deadline(181_300), None);
        r.rt.links_due(UptimeMs(181_300));
        let mut changes = r.rt.subscribe();
        for at in [181_301, 300_000, 900_000] {
            r.rt.links_due(UptimeMs(at));
            assert_eq!(r.deadline(at), None);
        }
        assert!(changes.try_recv().is_err());
        assert_eq!(r.owner_inbox().len(), 1);
    }

    /// A worker's lost or unproven link is told to the counsel that gave its task, once, whatever
    /// holds its start back. A legacy sibling may still be stopping.
    #[tokio::test]
    async fn member_guard_priority_on_unverified_notice() {
        use text::StartHold::{EndUnconfirmed, Ending};
        for (hold, lost) in
            [(Some(EndUnconfirmed), false), (Some(Ending), false), (None, false), (Some(EndUnconfirmed), true)]
        {
            let r = Run::new(MemberRole::Worker);
            let rt = &r.rt;
            let ledger = rt.board.ledger();
            let seat = ledger.member(r.key.member).unwrap().unwrap();
            r.note(r.key, Party::Member(r.owner), "Read me.");
            r.submitted();
            let due = if lost { r.close(&r.ready()).saturating_add_ms(2_000) } else { UptimeMs(181_300) };
            let mut guards = Vec::new();
            if hold.is_some() {
                let other = routed_task_on(rt, &r.project, &seat);
                guards.push((other, "ending", 8));
                BoardRuntime::stop_guard_begin(rt.slots().entry(other).or_default(), "ending", 8);
            }
            if hold == Some(EndUnconfirmed) {
                let old = routed_task_on(rt, &r.project, &seat);
                BoardRuntime::stop_guard_begin(rt.slots().entry(old).or_default(), "old", 9);
                rt.stop_guard_end(old, "old", 9, false);
                ledger.task_set_state(old.task.unwrap(), TaskState::Finished, NOW).unwrap();
                rt.forget_slot(old);
                guards.push((old, "old", 9));
            }
            let tasks = ledger.tasks(r.project.id).unwrap();
            let unread = r.unread();
            let grant = ledger.run_grant_lookup(r.grant).unwrap().unwrap();
            assert!(r.owner_inbox().is_empty());
            rt.links_due(due);
            let incident = r.incident().unwrap();
            assert!(incident.noticed && !incident.relaunched);
            // Lifting the hold after sending must neither rewrite nor repeat the notice.
            for (key, pane, generation) in guards {
                rt.stop_guard_end(key, pane, generation, true);
            }
            rt.links_due(due.saturating_add_ms(1));
            assert_eq!(r.incident(), Some(incident));
            assert_eq!(ledger.tasks(r.project.id).unwrap(), tasks);
            assert_eq!(r.unread(), unread);
            assert!(ledger.run_grant_lookup(r.grant).unwrap() == Some(grant));
            assert!(ledger.unread_for_person(r.project.id).unwrap().is_empty());
            let notes = r.owner_inbox();
            assert_eq!(notes.len(), 1);
            let note = &notes[0];
            assert_eq!((note.from, note.task_id, note.kind), (Party::Board, r.key.task, MessageKind::Note));
            let label = cf_proto::board::task_label(r.key.task.unwrap());
            let body = &note.body;
            if lost {
                assert_eq!(
                    body,
                    &format!(
                        "@seat lost its board connection on {label}. Messages stay queued. Resending does not help. \
                     The board restarts this terminal on the same task once, only when nothing is in flight. \
                     The Board shows when the user is needed."
                    )
                );
            } else {
                assert!(body.ends_with("Only the user can inspect it.") && !body.contains("cf4 "), "{body}");
            }
        }
    }

    #[tokio::test]
    async fn deadline_gives_unverified_and_one_notice() {
        for person in [true, false] {
            let r = Run::worker();
            r.line();
            let at = if person {
                r.keys(1_123, b"\r");
                1_123
            } else {
                r.step(1_300);
                1_300
            };
            assert_eq!(r.deadline(at), Some(at + 180_000));
            r.rt.links_due(UptimeMs(at + 179_999));
            assert_eq!(r.state(), LinkState::Pending);
            assert!(r.incident().is_none());
            assert!(r.owner_inbox().is_empty());
            r.rt.links_due(UptimeMs(at + 180_000));
            assert_eq!(r.state(), LinkState::Unverified);
            assert!(r.incident().unwrap().noticed);
            let before = r.actions();
            r.rt.links_due(UptimeMs(at + 180_001));
            r.pass(at + 360_000);
            assert_eq!(r.actions(), before);
            let notices = r.owner_inbox();
            assert_eq!(notices.len(), 1);
            assert!(notices[0].body.contains("not proof of failure"));
            assert!(notices[0].body.contains("Only the user can inspect it."));
            assert!(!notices[0].body.contains("cf4 screen"));
        }
    }

    #[tokio::test]
    async fn no_demand_seat_never_times_out() {
        let r = Run::new(MemberRole::Chief);
        r.step(300_000);
        r.rt.links_due(UptimeMs(600_000));
        assert_eq!(r.deadline(600_000), None);
        r.queue("first");
        r.status(Blocked);
        r.step(800_000);
        r.rt.links_due(UptimeMs(1_000_000));
        assert_eq!(r.first(), Unused);
        assert!(r.incident().is_none());
        r.status(Idle);
        r.step(1_000_001);
        assert!(matches!(r.first(), LineAwaitingEnter { .. }));
    }

    #[tokio::test]
    async fn proof_without_read_awaits_receipt() {
        let r = Run::worker();
        r.submitted();
        r.rt.links_due(UptimeMs(181_299));
        r.ready();
        r.rt.links_due(UptimeMs(181_300));
        assert_eq!(r.state(), LinkState::Ready);
        assert_eq!(r.deadline(1_300), None);
        assert!(r.incident().is_none());
        assert_eq!(r.first(), Submitted { at: UptimeMs(1_300) });
        r.attempts_frozen(1_300);
    }

    #[tokio::test]
    async fn ordinary_refusal_opens_nothing() {
        let r = Run::worker();
        let (scope, _) = r.ready();
        assert_eq!(
            r.call(&scope, "no", BoardCall::QuestionDismiss { message_id: "m-1".into() }).unwrap_err().code(),
            "not-allowed"
        );
        r.rt.links_due(UptimeMs(500_000));
        assert!(r.incident().is_none());
        assert!(r.owner_inbox().is_empty());
    }

    #[tokio::test]
    async fn unverified_never_restarts() {
        let r = Run::worker();
        r.step(1_000);
        r.rt.links_due(UptimeMs(1_000_000));
        assert!(r.incident().is_none());
        r.step(1_000_001);
        r.rt.links_due(UptimeMs(1_180_001));
        r.rt.links_due(UptimeMs(3_000_000));
        assert_eq!(r.state(), LinkState::Unverified);
        assert!(!r.incident().unwrap().relaunched);
        assert_eq!(r.live(|l| l.pane_id.clone()), r.pane);
        assert_eq!(r.actions().len(), 2);
    }

    fn worker_in_active_project() -> Run {
        let r = Run::worker();
        r.team.spawn("chief", MemberRole::Chief);
        let messages = r.owner_inbox();
        r.rt.board.ledger().mark_read(&messages.iter().map(|m| m.id).collect::<Vec<_>>(), NOW).unwrap();
        assert!(!r.rt.is_paused(r.project.id));
        r
    }

    fn resume_project(r: &Run) -> (Vec<String>, Vec<cf_proto::board::NotStarted>) {
        let reply = r.rt.handle(None, Some(&r.project.slug), None, None, BoardCall::ProjectResume).unwrap();
        let BoardReply::ProjectResumed { started, not_started, .. } = reply else { panic!("expected resume") };
        assert!(started.iter().any(|name| name == "chief"));
        (started, not_started)
    }

    #[tokio::test]
    async fn project_resume_preserves_loss_before_settle() {
        let r = worker_in_active_project();
        let lost = r.close(&r.ready());
        let incident = r.incident().unwrap();
        let before = r.live(|live| (live.pane_id.clone(), live.first, live.telling.clone(), live.link.clone()));
        let queued = r.unread();
        let task = r.task();
        let grant = r.rt.board.ledger().run_grant_lookup("rg-test").unwrap().unwrap();
        r.rt.links_due(lost.saturating_add_ms(1_999));
        let (started, failures) = resume_project(&r);
        assert!(failures.is_empty() && started.iter().any(|name| name == "seat"));
        assert!(r.owner_inbox().is_empty());
        assert_eq!(r.live(|live| live.link_deadline()), Some(lost.saturating_add_ms(2_000)));
        assert_eq!(r.live(|live| (live.pane_id.clone(), live.first, live.telling.clone(), live.link.clone())), before);
        assert_eq!(r.unread(), queued);
        assert_eq!(r.task(), task);
        assert!(r.rt.board.ledger().run_grant_lookup("rg-test").unwrap() == Some(grant));
        r.rt.links_due(lost.saturating_add_ms(2_000));
        assert_eq!(r.owner_inbox().len(), 1);
        assert_eq!(r.incident(), Some(LinkIncident { noticed: true, ..incident }));
    }

    #[tokio::test]
    async fn project_resume_does_not_rearm_a_noticed_loss() {
        let r = worker_in_active_project();
        let lost = r.close(&r.ready());
        r.rt.links_due(lost.saturating_add_ms(2_000));
        assert_eq!(r.owner_inbox().len(), 1);
        // Model the allowance already spent on this run. Ready alone does not close it.
        r.rt.slots().get_mut(&r.key).unwrap().link_incident.as_mut().unwrap().relaunched = true;
        let incident = r.incident().unwrap();
        let (_, failures) = resume_project(&r);
        assert!(failures.is_empty());
        let next = r.close(&r.ready());
        r.rt.links_due(next.saturating_add_ms(2_000));
        assert_eq!(r.owner_inbox().len(), 1);
        assert_eq!(r.incident(), Some(incident));
        let conn = r.ready();
        r.read(&conn.0, "fresh", false);
        assert!(r.incident().is_none());
        let next = r.close(&conn);
        r.rt.links_due(next.saturating_add_ms(2_000));
        assert_eq!(r.owner_inbox().len(), 2);
    }

    #[tokio::test]
    async fn project_resume_leaves_failed_relaunch_for_the_person() {
        let r = worker_in_active_project();
        let conn = r.ready();
        r.read(&conn.0, "fresh", false);
        let lost = r.close(&conn);
        r.rt.links_due(lost.saturating_add_ms(2_000));
        assert!(r.rt.end_pane(r.key));
        let failed = LinkIncident { relaunched: true, restart_failed: Some("failed"), ..r.incident().unwrap() };
        r.rt.slots().get_mut(&r.key).unwrap().link_incident = Some(failed);
        let task = r.task();
        let marker = r.rt.board.ledger().turn_under_way(r.key.member).unwrap();
        assert!(r.unread().is_empty());
        let (started, failures) = resume_project(&r);
        assert!(!started.iter().any(|name| name == "seat"));
        assert!(failures.iter().any(|failure| failure.member == "seat" && !failure.why.is_empty()));
        assert!(r.unread().is_empty(), "Resume must not call started_again");
        assert_eq!(r.task(), task);
        assert_eq!(r.rt.board.ledger().turn_under_way(r.key.member).unwrap(), marker);
        assert_eq!(r.incident(), Some(failed));
        assert!(r.rt.slots()[&r.key].live.is_none());
        assert_eq!(r.rt.slots()[&r.key].failed_starts, 0);
        let stop = BoardCall::MemberStop { name: "seat".into() };
        r.rt.handle(None, Some(&r.project.slug), None, None, stop).unwrap();
        assert!(r.incident().is_none());
    }

    #[tokio::test]
    async fn one_notice_across_flaps() {
        let r = Run::worker();
        let lost = r.close(&r.ready());
        r.rt.links_due(lost.saturating_add_ms(1_999));
        r.ready();
        r.rt.links_due(lost.saturating_add_ms(2_000));
        assert!(r.owner_inbox().is_empty());
        for _ in 0..2 {
            let at = r.close(&r.ready());
            r.rt.links_due(at.saturating_add_ms(2_000));
            assert_eq!(r.owner_inbox().len(), 1);
            assert!(r.incident().unwrap().noticed);
        }
        let start = BoardCall::MemberStart { name: "seat".into() };
        let reply = r.rt.handle(None, Some(&r.project.slug), None, None, start).unwrap();
        assert!(matches!(reply, BoardReply::MemberStarted { failed: None, .. }));
        assert!(r.incident().is_none());
        let lost = r.close(&r.ready());
        r.rt.slots().get_mut(&r.key).unwrap().live = None;
        r.rt.links_due(lost.saturating_add_ms(2_000));
        assert_eq!(r.owner_inbox().len(), 1);
        r.rt.end_panes_of(r.key.member);
        assert!(r.incident().is_none());
        r.rt.forget_slot(r.key);
        assert!(!r.rt.slots().contains_key(&r.key));
    }

    #[tokio::test]
    async fn unverified_then_lost_is_one_incident() {
        let r = Run::worker();
        r.submitted();
        r.rt.links_due(UptimeMs(181_300));
        let first = r.incident().unwrap();
        assert_eq!(first.last_warning, (text::BoardLinkNotice::Unverified, r.rt.wall_now()));
        r.clock.advance(250);
        r.fault();
        r.rt.links_due(UptimeMs(400_000));
        let last_warning = (text::BoardLinkNotice::Lost, r.rt.wall_now());
        assert_eq!(r.incident(), Some(LinkIncident { last_warning, ..first }));
        assert_eq!(r.owner_inbox().len(), 1);
        assert_eq!(r.state(), LinkState::Lost(LinkLoss::MemberContextMissing));
    }

    #[tokio::test]
    async fn new_incident_after_fresh_read() {
        let r = Run::worker();
        let at = r.close(&r.ready());
        r.rt.links_due(at.saturating_add_ms(2_000));
        let conn = r.ready();
        assert!(r.incident().unwrap().noticed);
        r.read(&conn.0, "fresh", false);
        assert!(r.incident().is_none());
        let at = r.close(&conn);
        assert!(!r.incident().unwrap().noticed);
        r.rt.links_due(at.saturating_add_ms(2_000));
        assert_eq!(r.owner_inbox().len(), 2);
    }

    #[tokio::test]
    async fn wall_clock_jump_sends_no_second_notice() {
        let r = Run::worker();
        let at = r.close(&r.ready());
        r.clock.advance(86_400_000);
        r.rt.links_due(at.saturating_add_ms(1_999));
        assert!(r.owner_inbox().is_empty());
        r.rt.links_due(at.saturating_add_ms(2_000));
        r.clock.advance(86_400_000);
        r.rt.links_due(at.saturating_add_ms(2_001));
        assert_eq!(r.owner_inbox().len(), 1);
        assert_eq!(r.deadline(at.0 + 2_001), None);
    }

    #[tokio::test]
    async fn lost_settle_counts_from_current_loss() {
        for unverified in [false, true] {
            let r = Run::worker();
            if unverified {
                r.submitted();
                // Stop between the transition and the send to expose the earlier clock.
                assert!(r.rt.slots().get_mut(&r.key).unwrap().unverify_if_due(UptimeMs(181_300), r.rt.wall_now()));
            } else {
                r.close(&r.ready());
            }
            let incident = r.incident().unwrap();
            r.clock.advance(600_000);
            let at = r.close(&r.ready());
            let last_warning = (text::BoardLinkNotice::Lost, r.rt.wall_now());
            let expected = LinkIncident { last_warning, ..incident };
            assert_eq!(r.incident(), Some(expected));
            assert_eq!(r.deadline(at.0), Some(at.0 + 2_000));
            r.rt.links_due(at.saturating_add_ms(1_999));
            assert!(r.owner_inbox().is_empty());
            r.clock.advance(250);
            r.fault();
            assert_eq!(r.incident(), Some(expected));
            assert_eq!(r.state(), LinkState::Lost(LinkLoss::MemberContextMissing));
            assert_eq!(r.deadline(at.0), Some(at.0 + 2_000));
            r.rt.links_due(at.saturating_add_ms(2_000));
            assert_eq!(r.owner_inbox().len(), 1);
        }
    }

    #[tokio::test]
    async fn notice_leaves_task_flags_and_siblings() {
        let r = Run::worker();
        let ledger = r.rt.board.ledger();
        let (other, id) = sibling(&r);
        ledger.task_set_nudged(r.key.task.unwrap(), true).unwrap();
        ledger.task_set_said(r.key.task.unwrap(), Some("kept")).unwrap();
        ledger.task_set_told(r.key.task.unwrap(), true).unwrap();
        let task = r.task();
        let at = r.close(&r.ready());
        r.rt.links_due(at.saturating_add_ms(2_000));
        assert_eq!(r.task(), task);
        assert_eq!(r.owner_inbox().len(), 1);
        assert_eq!(r.rt.next_unread(other), Some(id));
        for msg in ledger.unread_for_member(r.key.member).unwrap() {
            assert!(!msg.said_unreached);
        }
    }

    #[tokio::test]
    async fn sibling_untouched_by_link() {
        let r = Run::worker();
        let (other, id) = sibling(&r);
        let untouched = || {
            let slots = r.rt.slots();
            let slot = &slots[&other];
            (
                slot.newest_seen,
                slot.told_unread,
                slot.told_kind,
                slot.link_incident,
                slot.live.as_ref().unwrap().telling.clone(),
            )
        };
        let before = untouched();
        let at = r.close(&r.ready());
        r.rt.links_due(at.saturating_add_ms(2_000));
        r.pass(at.0 + 3_000);
        let (scope, _) = r.ready();
        r.read(&scope, "ok", false);
        assert_eq!(untouched(), before);
        assert_eq!(r.rt.next_unread(other), Some(id));
    }

    fn miss(r: &Run, at: u64) {
        r.pass(at);
        r.pass(at + 300);
        r.status(Working);
        let end = r.done();
        assert!(!end.failed);
        r.callback(end, None);
        r.rt.tell_of_what_did_not_arrive(r.key);
    }

    /// `ITR-03`: what follows a turn of the board's that ended in an error, by the host's uptime.
    mod error_retry {
        use super::*;
        use cf_engine::telling::ERROR_RETRY_DELAY_MS;
        use cf_harness::record::{Refusal, Refused};

        /// When the turn the board begins at `AT` has failed, and the retry of it is due.
        const AT: u64 = 400_000;
        const STOOD: u64 = AT + 3_000;
        const DUE: u64 = STOOD + ERROR_RETRY_DELAY_MS;

        fn ready(role: MemberRole) -> (Run, Connection) {
            let r = Run::new(role);
            r.queue("m1");
            let conn = r.ready();
            (r, conn)
        }

        /// The harness of the turn under way reports an error, which has stood by `at`.
        fn errs(r: &Run, at: u64, refusal: Option<Refusal>) {
            r.status(Error);
            let seq = r.live(|live| live.error_seq);
            let said = Some("API Error: 500".to_owned());
            r.rt.error_stood_at(r.key, &r.pane, seq, said, (refusal, None), || UptimeMs(at));
        }

        /// The board's line typed and entered at `at`, and the turn it begins.
        fn told(r: &Run, at: u64) {
            r.pass(at);
            r.pass(at + 300);
            r.status(Working);
        }

        fn lines(r: &Run) -> Vec<i64> {
            let typed = |step| if let Step::TypeLine { upto } = step { Some(upto) } else { None };
            r.actions().into_iter().filter_map(typed).collect()
        }

        fn retry_at(r: &Run, now: u64) -> Option<u64> {
            r.telling().next_deadline_ms(now)
        }

        #[tokio::test]
        async fn an_unread_failed_turn_is_told_once_more_at_its_minute_and_no_more() {
            for role in [MemberRole::Worker, MemberRole::Counsel] {
                for goes_idle in [false, true] {
                    let (r, conn) = ready(role);
                    let head = r.unread()[0];
                    told(&r, AT);
                    errs(&r, STOOD, None);
                    if goes_idle {
                        r.status(Idle);
                    }
                    // The loop sleeps until then, and a pass before then does nothing.
                    assert_eq!(r.deadline(STOOD), Some(DUE), "{role:?} {goes_idle}");
                    for at in [STOOD, DUE - 1] {
                        r.pass(at);
                        assert_eq!(lines(&r), [head], "{role:?} {goes_idle} at {at}");
                    }
                    r.pass(DUE);
                    assert_eq!(lines(&r), [head, head], "{role:?} {goes_idle}");
                    assert_eq!(r.telling().told(), (Some(head), 1));
                    r.pass(DUE + 300);
                    r.status(Working);
                    if goes_idle {
                        // It reads this time: nothing more is owed.
                        r.read(&conn.0, "read", false);
                        r.callback(r.done(), None);
                    } else {
                        errs(&r, DUE + 3_000, None);
                        assert_eq!(r.unread(), [head]);
                    }
                    assert_eq!(retry_at(&r, DUE + 3_000), None);
                    for at in [DUE + 3_000, DUE + 63_000, DUE + 600_000] {
                        r.pass(at);
                    }
                    // What else comes of that turn (a nudge of its open task) is no retry.
                    let of_head = lines(&r).into_iter().filter(|upto| *upto == head).count();
                    assert_eq!(of_head, 2, "{role:?} {goes_idle}");
                }
            }
        }

        /// The turn the board's line begins at `at` on agy, as agy 1.5.31 ran it against a local
        /// gateway (`ITR-04`): each model call finds its answer or ends in a 404, and where its
        /// `Stop` hook has the turn go on, agy calls again and reports nothing of it. How many
        /// calls it made, and whether the last found its answer: agy then reports `done`, and
        /// `error` where it did not.
        fn agy_turn(r: &Run, at: u64, found: &[bool]) -> (usize, bool) {
            const NOT_FOUND: &str = "generating and executing: NOT_FOUND (code 404): Requested entity was not found.";
            told(r, at);
            for (call, found) in found.iter().enumerate() {
                let (ended, error) = if *found { ("NO_TOOL_CALL", "") } else { ("ERROR", NOT_FOUND) };
                let event = serde_json::json!({
                    "hookEventName": "Stop", "conversationId": "c", "rootConversationId": "c",
                    "terminationReason": ended, "continuationActive": call > 0, "fullyIdle": true, "error": error,
                });
                if cf_harness::agy::stop_answer(event.to_string().as_bytes()).is_none() {
                    return (call + 1, *found);
                }
                assert!(r.telling().in_turn());
                assert_eq!(retry_at(r, at + 300), None);
            }
            panic!("agy went on past its last answer");
        }

        /// `ITR-04` beside `ITR-03`: a turn that went on after a 404 and ended well is no failed
        /// turn, so its minute is never counted. One whose 404 stays is told once more at its
        /// minute, as any other, and no more: a turn makes two model calls at the most.
        #[tokio::test]
        async fn a_turn_agy_goes_on_with_after_a_404_owes_no_retry_and_one_it_cannot_is_retried_once() {
            for role in [MemberRole::Worker, MemberRole::Counsel] {
                let of_head = |r: &Run, head| lines(r).into_iter().filter(|upto| *upto == head).count();

                // It went on, and read its message.
                let (r, conn) = ready(role);
                let head = r.unread()[0];
                assert_eq!(agy_turn(&r, AT, &[false, true]), (2, true));
                r.read(&conn.0, "read", false);
                r.callback(r.done(), None);
                assert_eq!(retry_at(&r, STOOD), None, "{role:?}");
                for at in [STOOD, AT + ERROR_RETRY_DELAY_MS, DUE, DUE + 600_000] {
                    r.pass(at);
                }
                assert_eq!(of_head(&r, head), 1, "{role:?}");

                // It went on, and ended without reading: told again at once, as after any turn
                // that did not read, and that was its one more time.
                let (r, _conn) = ready(role);
                let head = r.unread()[0];
                assert_eq!(agy_turn(&r, AT, &[false, true]), (2, true));
                r.callback(r.done(), None);
                assert_eq!(agy_turn(&r, STOOD, &[true]), (1, true));
                assert_eq!(r.telling().told(), (Some(head), 1), "{role:?}");
                r.callback(r.done(), None);
                for at in [STOOD + 3_000, DUE, DUE + 600_000] {
                    r.pass(at);
                }
                assert_eq!(of_head(&r, head), 2, "{role:?}");

                // Its 404 stayed: the error stands, and the minute is counted from there.
                let (r, _conn) = ready(role);
                let head = r.unread()[0];
                assert_eq!(agy_turn(&r, AT, &[false, false]), (2, false));
                errs(&r, STOOD, None);
                assert_eq!(retry_at(&r, STOOD), Some(DUE), "{role:?}");
                r.pass(DUE - 1);
                assert_eq!(of_head(&r, head), 1, "{role:?}");
                assert_eq!(agy_turn(&r, DUE, &[false, false]), (2, false));
                assert_eq!(r.telling().told(), (Some(head), 1), "{role:?}");
                errs(&r, DUE + 3_000, None);
                assert_eq!(retry_at(&r, DUE + 3_000), None, "{role:?}");
                for at in [DUE + 3_000, DUE + 63_000, DUE + 600_000] {
                    r.pass(at);
                }
                assert_eq!(of_head(&r, head), 2, "{role:?}");
            }
        }

        #[tokio::test]
        async fn a_retry_is_called_off_by_keys_a_read_a_turn_or_another_owner() {
            for case in ["keys", "read", "turn", "reassigned", "cancelled"] {
                let (r, conn) = ready(MemberRole::Worker);
                let head = r.unread()[0];
                told(&r, AT);
                errs(&r, STOOD, None);
                assert_eq!(retry_at(&r, STOOD), Some(DUE), "{case}");
                let ledger = r.rt.board.ledger();
                let task = r.key.task.unwrap();
                match case {
                    "keys" => r.keys(STOOD + 1_000, b"\x1b"),
                    "read" => assert_eq!(r.read(&conn.0, "read", false).id, format!("m-{head}")),
                    "turn" => r.status(Working),
                    "reassigned" => {
                        let to = member_on(&r.rt, &r.project, "w2", MemberRole::Worker, "mock", None);
                        ledger.message_set_withheld(head, Some(cf_proto::Withheld::Replaced)).unwrap();
                        ledger.task_set_assignee(task, Some(to.id), 5).unwrap();
                    }
                    _ => ledger.task_set_state(task, TaskState::Cancelled, 5).unwrap(),
                }
                for at in [STOOD + 20_000, DUE, DUE + 600_000] {
                    r.pass(at);
                }
                assert_eq!(lines(&r), [head], "{case}");
                assert_eq!(retry_at(&r, DUE), None, "{case}");
            }
        }

        #[tokio::test]
        async fn what_the_person_writes_goes_ahead_and_the_retry_is_not_made_beside_it() {
            let (r, conn) = ready(MemberRole::Worker);
            let head = r.unread()[0];
            told(&r, AT);
            errs(&r, STOOD, None);
            let first = r.note(r.key, Party::Person, "first this");
            told(&r, STOOD + 1_000);
            assert_eq!(lines(&r), [head, first]);
            assert_eq!(retry_at(&r, STOOD + 2_000), None);
            r.read(&conn.0, "first", false);
            r.callback(r.done(), None);
            // The one it went ahead of is told anew after it, at once.
            r.pass(STOOD + 9_000);
            assert_eq!(lines(&r), [head, first, head]);
        }

        #[tokio::test]
        async fn no_retry_of_a_refusal_a_rest_a_read_turn_the_persons_own_or_no_turn() {
            let refused = [Refused::Usage, Refused::Credits, Refused::Rate, Refused::ModelUnavailable];
            let cases = refused.map(Some).into_iter().chain([None]).flat_map(|refused| match refused {
                Some(_) => vec![("refused", refused)],
                None => ["rested", "read", "early read", "person", "no turn"].map(|case| (case, None)).to_vec(),
            });
            for (case, refused) in cases {
                let (r, conn) = ready(MemberRole::Worker);
                let head = r.unread()[0];
                match case {
                    "early read" => {
                        r.read(&conn.0, "read", false);
                        r.status(Working);
                    }
                    // Told before it and not read, its own turn begins with what the person sent.
                    "person" => {
                        told(&r, AT);
                        r.keys(AT + 1_000, b"go on\r");
                        r.callback(r.done(), None);
                        r.status(Working);
                    }
                    // The turn the board's line began ended by itself before the error.
                    "no turn" => {
                        told(&r, AT);
                        r.callback(r.done(), None);
                    }
                    _ => told(&r, AT),
                }
                if case == "read" {
                    r.read(&conn.0, "read", false);
                }
                if case == "rested" {
                    // The second error in a row rests the member.
                    assert!(!r.rt.error_streaks.record(r.key.member, 2));
                }
                let before = lines(&r);
                errs(&r, STOOD, refused.map(refusal));
                if refused.is_none() {
                    let rests = r.rt.board.active_cooldown(r.key.member).unwrap().is_some();
                    assert_eq!(rests, case == "rested", "{case}");
                }
                // A refusal may end the terminal: nothing is told there either.
                let live = r.rt.slots()[&r.key].live.is_some();
                assert!(live || refused.is_some(), "{case}");
                if live {
                    assert_eq!(retry_at(&r, STOOD + 20_000), None, "{case} {refused:?}");
                    for at in [STOOD + 20_000, DUE, DUE + 600_000] {
                        r.pass(at);
                    }
                    assert_eq!(lines(&r), before, "{case} {refused:?}");
                }
                assert!(before.iter().all(|upto| *upto == head));
            }
        }

        /// `ITR-03`: a `Refused::Rate`, `Refused::ModelUnavailable`, or error-streak `rested`
        /// failure followed by the harness returning `Error -> Idle` must NOT fall back to
        /// ordinary `TOLD_AGAIN` retry.
        #[tokio::test]
        async fn no_retry_after_refusal_or_rest_followed_by_error_to_idle() {
            for (case, refused) in [
                ("rate", Some(Refused::Rate)),
                ("model_unavailable", Some(Refused::ModelUnavailable)),
                ("rested", None),
            ] {
                let (r, _conn) = ready(MemberRole::Worker);
                let head = r.unread()[0];
                told(&r, AT);
                if case == "rested" {
                    assert!(!r.rt.error_streaks.record(r.key.member, 2));
                }
                let before = lines(&r);
                errs(&r, STOOD, refused.map(refusal));
                assert!(r.rt.slots()[&r.key].live.is_some(), "{case}");
                r.status(Idle);
                assert_eq!(retry_at(&r, STOOD + 20_000), None, "{case}");
                for at in [STOOD + 20_000, DUE, DUE + 600_000] {
                    assert_eq!(r.telling().next(at, Some(head), false), Step::Nothing, "{case} at {at}");
                    r.pass(at);
                }
                assert_eq!(lines(&r), before, "{case}");
            }
        }
    }

    #[tokio::test]
    async fn loss_blocks_owed_enter() {
        let r = Run::worker();
        r.line();
        r.fault();
        r.attempts_frozen(1_000);
        r.ready();
        r.rt.set_paused(r.project.id, true);
        r.step(1_300);
        assert_eq!(r.actions().len(), 1);
        r.rt.set_paused(r.project.id, false);
        r.step(1_400);
        assert_eq!(r.actions()[1..], [Step::PressEnter]);
        r.attempts_frozen(1_400);

        // A verified, repeated telling already in the prompt keeps only its own Enter.
        let r = Run::worker();
        let head = r.unread()[0];
        let conn = r.ready();
        miss(&r, 1_000);
        r.pass(2_000);
        assert_eq!(r.telling().told(), (Some(head), 1));
        assert!(r.telling().line_waits_for_enter());
        r.close(&conn);
        r.attempts_frozen(2_000);
        r.ready();
        assert_eq!(r.telling().told(), (Some(head), 0));
        assert!(r.telling().line_waits_for_enter());
        miss(&r, 2_300);
        assert_eq!(r.actions()[3..], [Step::PressEnter]);
        assert!(r.owner_inbox().is_empty());
        miss(&r, 3_000);
        assert_eq!(r.actions()[4..], [Step::TypeLine { upto: head }, Step::PressEnter]);
        assert_eq!(r.owner_inbox().len(), 1);
        assert_eq!(r.rt.slots()[&r.key].told_kind, Some(GaveUp::NotRead));
    }

    #[tokio::test]
    async fn late_proof_tells_exhausted_head_once() {
        let r = Run::worker();
        let conn = r.ready();
        miss(&r, 1_000);
        miss(&r, 2_000);
        assert_eq!(r.telling().told(), (Some(r.unread()[0]), 1));
        r.close(&conn);
        r.ready();
        assert_eq!(r.telling().told(), (None, 0));
        r.pass(3_000);
        r.ready();
        r.pass(3_100);
        assert_eq!(r.actions()[4..], [Step::TypeLine { upto: r.unread()[0] }]);
    }

    fn record_only() {
        // Standing seats finish their turn even if the board link is down.
        for terminal in [ProgramState::Done, Error] {
            for fail in [true, false] {
                let r = Run::new(MemberRole::Counsel);
                let ledger = r.rt.board.ledger();
                let counsel = ledger.member(r.key.member).unwrap().unwrap();
                let conn = r.ready();
                r.status(Working);
                if fail {
                    r.close(&conn);
                }
                if terminal == Error {
                    r.status(Error);
                    let seq = r.live(|live| live.error_seq);
                    r.rt.error_stood(r.key, &r.pane, seq, Some("independent".into()), (None, None));
                    assert!(!r.live(|live| live.error_check || live.telling.in_turn()));
                    assert!(ledger
                        .unread_for_member(ledger.chief(r.project.id).unwrap().unwrap().id)
                        .unwrap()
                        .is_empty());
                    let person_notes = ledger.unread_for_person(r.project.id).unwrap();
                    assert!(person_notes.iter().any(|m| m.body.contains("independent")), "{person_notes:?}");
                } else {
                    // A standing seat checks for a refusal at each turn's end
                    // too; the record reader's callback ends that check.
                    let end = r.done();
                    assert!(end.refusal_first);
                    assert!(r.live(|live| live.refusal_check));
                    if fail {
                        r.ready();
                    }
                    r.callback(end, Some("turn"));
                    assert!(!r.live(|live| live.refusal_check));
                }
                assert!(ledger.turn_under_way(counsel.id).unwrap().is_none());
            }
        }

        // A worker whose task was reported done uses the same branch. Reopen
        // it before the callback to make any unexpected task.said visible.
        for mode in ["failed", "stale", "new run", "healthy", "unlinked"] {
            let r = Run::worker();
            let ledger = r.rt.board.ledger();
            let task = r.key.task.unwrap();
            let conn = r.ready();
            if mode == "unlinked" {
                r.live(|live| live.link = None);
            }
            r.status(Working);
            if mode == "failed" {
                r.close(&conn);
            }
            ledger.task_set_state(task, TaskState::Done, 3).unwrap();
            let end = r.done();
            assert!(!end.refusal_first);
            assert!(!r.live(|live| live.refusal_check));
            if mode == "failed" {
                r.ready();
            }
            if mode == "stale" {
                r.status(Working);
                let newer = r.done();
                assert!(!newer.refusal_first);
            }
            if mode == "new run" {
                r.live(|live| live.link.as_mut().unwrap().run_gen += 1);
            }
            ledger.task_set_state(task, TaskState::Working, 4).unwrap();
            r.callback(end, Some("words"));
            let healthy = matches!(mode, "healthy" | "unlinked");
            assert_eq!(r.task().said.as_deref(), healthy.then_some("words"));
            assert_eq!(r.live(|live| live.last_seen_reply.is_some()), !matches!(mode, "stale" | "new run"));
        }
    }

    fn turn_edges() {
        for mode in [
            "already lost",
            "closed",
            "pending",
            "lazy",
            "early read",
            "read then loss",
            "recovered read",
            "swap",
            "background",
        ] {
            let r = Run::worker();
            if mode == "lazy" {
                r.submitted();
            }
            if mode == "background" {
                r.line();
            }
            let conn = (!matches!(mode, "pending" | "lazy" | "background")).then(|| r.ready());
            if mode == "already lost" {
                r.close(conn.as_ref().unwrap());
            }
            if mode == "early read" {
                r.read(&conn.as_ref().unwrap().0, "early", false);
            }
            r.status(Working);
            match mode {
                "already lost" => {
                    r.fault();
                    r.ready();
                }
                "lazy" | "swap" => {
                    r.ready();
                }
                "closed" => conn.as_ref().unwrap().1.close(),
                "read then loss" => {
                    r.read(&conn.as_ref().unwrap().0, "read", false);
                    // A refused Finish can clear the replay buffer.
                    r.live(|live| live.read_this_turn = None);
                    r.close(conn.as_ref().unwrap());
                }
                "early read" => {
                    r.close(conn.as_ref().unwrap());
                }
                "recovered read" => {
                    r.close(conn.as_ref().unwrap());
                    r.read(&r.ready().0, "read", false);
                }
                _ => {}
            }
            let end = r.done();
            let failed = matches!(mode, "already lost" | "closed" | "background");
            assert_eq!(end.failed, failed, "{mode}");
            if mode == "background" {
                assert!(matches!(r.first(), LineAwaitingEnter { .. }));
            }
            r.callback(end, Some("result"));
            assert_eq!(r.task().said.as_deref(), (!failed).then_some("result"), "{mode}");
        }
    }

    fn held_write() {
        let r = Run::worker();
        let (other, _) = sibling(&r);
        let conn = r.ready();
        let original = r.unread()[0];
        miss(&r, 1_000);
        miss(&r, 2_000);
        assert!(r.rt.slots()[&r.key].told_unread);
        let owner = r.rt.board.ledger().member(r.owner).unwrap().unwrap();
        let newest = r.rt.board.say_about(&Caller::Member(owner), &r.project, "seat", "write", r.key.task).unwrap().id;
        assert!(!r.task().told);
        let before = r.telling();
        // Force the hold between the ledger lookups and the last slots check.
        r.rt.check_newest(r.key, || {
            r.close(&conn);
        });
        r.pass(3_000);
        assert_eq!(r.rt.slots()[&r.key].newest_seen, Some(original));
        assert!(r.rt.slots()[&r.key].told_unread);
        assert_eq!(r.telling(), before);
        r.ready();
        r.rt.more_may_have_arrived(r.key);
        assert!(!r.rt.slots()[&r.key].told_unread);
        assert_eq!(r.rt.slots()[&r.key].newest_seen, Some(newest));
        miss(&r, 4_000);
        assert_eq!(r.owner_inbox().len(), 1);
        miss(&r, 5_000);
        assert_eq!(r.owner_inbox().len(), 2);
        r.pass(6_000);
        assert_eq!(r.owner_inbox().len(), 2);
        r.queue("earlier");
        let mut later = 0;
        r.rt.check_newest(r.key, || {
            later = r.queue("later");
            r.rt.more_may_have_arrived(r.key);
            r.rt.slots().get_mut(&r.key).unwrap().told_unread = true;
        });
        let slots = r.rt.slots();
        assert_eq!(slots[&r.key].newest_seen, Some(later));
        assert!(slots[&r.key].told_unread);
        assert_eq!(slots[&other].newest_seen, None);
        assert!(!slots[&other].told_unread);
    }

    #[tokio::test]
    async fn no_unread_blame_while_held() {
        held_write();
        record_only();
        turn_edges();
    }

    // BC-14. Automated actions are observed where step_at reserves them.
    // Bind, proof and loss go through the host's member checks and link_event.
    // Only the IPC suite can observe the child's frames or the resulting bytes.
    impl Run {
        fn timed_worker() -> Self {
            let r = Self::worker();
            r.timed_door(DeliveryDoor::TypedLine { enter_after_ms: 300 });
            r
        }

        fn timed_door(&self, door: DeliveryDoor) {
            self.live(|live| {
                live.telling = Telling::new(way_of(&door), 1_500, 0).with_first_turn_within_ms(180_000);
                live.door = door;
                live.telling.status(0, Some(Idle));
            });
        }

        fn wait_for_settle(&self, idle: u64) {
            let before = self.actions();
            assert_eq!(self.deadline(idle), Some(idle + 1_500));
            self.pass(idle + 1_499);
            assert_eq!(self.actions(), before);
            assert_eq!(self.deadline(idle + 1_499), Some(idle + 1_500));
        }

        fn pointer(&self, at: u64) {
            let mut expected = self.actions();
            expected.push(Step::TypeLine { upto: self.rt.next_unread(self.key).unwrap() });
            self.pass(at);
            assert_eq!(self.actions(), expected);
            assert_eq!(self.deadline(at), Some(at + 300));
            self.pass(at + 299);
            assert_eq!(self.actions(), expected);
            assert_eq!(self.deadline(at + 299), Some(at + 300));
        }

        fn enter(&self, at: u64) {
            let mut expected = self.actions();
            expected.push(Step::PressEnter);
            self.pass(at);
            assert_eq!(self.actions(), expected);
        }

        fn timed_line(&self) {
            self.wait_for_settle(0);
            self.pointer(1_500);
            assert!(matches!(self.first(), LineAwaitingEnter { .. }));
        }

        fn timed_submit(&self) {
            self.timed_line();
            self.enter(1_800);
            assert_eq!(self.first(), Submitted { at: UptimeMs(1_800) });
            assert_eq!(self.deadline(1_800), Some(181_800));
        }

        fn fresh_head(&self, scope: &BoundMember, op: &str) {
            let before = self.unread();
            let msg = self.read(scope, op, false);
            assert_eq!(msg.id, cf_proto::board::message_label(before[0]));
            assert_eq!(self.unread(), before[1..]);
            let ledger = self.rt.board.ledger();
            assert!(ledger.message(before[0]).unwrap().unwrap().read_at_ms.is_some());
            assert_eq!(ledger.turn_under_way(self.key.member).unwrap().unwrap().1, Some(before[0]));
            assert!(self.incident().is_none());
        }

        fn healthy_done(&self) {
            let end = self.done();
            assert!(!end.failed);
            self.callback(end, Some("done"));
            assert!(self.rt.board.ledger().turn_under_way(self.key.member).unwrap().is_none());
        }

        // Working, Done and its callback are real reports. The following Idle
        // changes only Telling's timing origin, since record_report uses host uptime.
        fn idle_again(&self, at: u64) {
            self.healthy_done();
            self.live(|live| assert!(!live.telling.status(at, Some(Idle))));
            self.wait_for_settle(at);
        }

        fn expires_once(&self, at: u64) {
            let before = self.actions();
            let ids = self.unread();
            let task = self.task();
            assert_eq!(self.first(), Submitted { at: UptimeMs(at) });
            for delta in [4_000, 8_000, 12_000, 16_000, 30_000, 179_999] {
                self.rt.links_due(UptimeMs(at + delta));
                self.pass(at + delta);
                assert_eq!(self.deadline(at + delta), Some(at + 180_000));
                assert_eq!(self.state(), LinkState::Pending);
                assert!(self.incident().is_none() && self.owner_inbox().is_empty());
                assert_eq!(self.actions(), before);
                assert_eq!(self.unread(), ids);
            }
            for delta in [180_000, 180_001, 360_000] {
                self.rt.links_due(UptimeMs(at + delta));
                self.pass(at + delta);
                assert_eq!(self.state(), LinkState::Unverified);
                assert_eq!(self.deadline(at + delta), None);
                let incident = self.incident().unwrap();
                assert!(incident.noticed && !incident.relaunched);
                assert_eq!(self.owner_inbox().len(), 1);
                assert!(self.owner_inbox()[0].body.contains("not proof of failure"));
                assert_eq!(self.live(|live| live.pane_id.clone()), self.pane);
                assert_eq!(self.task(), task);
                assert_eq!(self.unread(), ids);
                assert_eq!(self.actions(), before);
                assert!(!self.rt.slots()[&self.key].told_unread);
            }
        }
    }

    #[tokio::test]
    async fn early_start_delivers_once_ms() {
        let r = Run::timed_worker();
        let id = r.unread()[0];
        let conn = r.ready();
        assert_eq!(r.first(), NotNeeded);
        assert_eq!(r.unread(), [id]);
        assert!(!r.live(|live| live.has_read || live.session_used));
        assert!(r.rt.board.ledger().turn_under_way(r.key.member).unwrap().is_none());
        r.wait_for_settle(0);
        r.pointer(1_500);
        r.enter(1_800);
        assert_eq!(r.deadline(1_800), Some(5_800));
        r.status(Working);
        r.fresh_head(&conn.0, "early");
        r.healthy_done();
        r.pass(5_800);
        assert_eq!(r.actions(), [Step::TypeLine { upto: id }, Step::PressEnter]);
        assert_eq!(r.first(), NotNeeded);
    }

    #[tokio::test]
    async fn second_assignment_after_acceptance_ms() {
        let mut r = Run::timed_worker();
        r.timed_submit();
        let old = r.ready();
        r.status(Working);
        r.fresh_head(&old.0, "a");
        r.call(
            &old.0,
            "finish",
            BoardCall::TaskFinish { task_id: None, result: "finished".into(), outcome: None, memory: None },
        )
        .unwrap();
        r.healthy_done();
        let task_id = cf_proto::board::task_label(r.key.task.unwrap());
        r.rt.handle(None, Some(&r.project.slug), None, None, BoardCall::TaskAccept { task_id, outcome: None }).unwrap();
        assert_eq!(r.task().state, TaskState::Finished);
        let ledger = r.rt.board.ledger();
        assert!(ledger.run_grant_lookup("rg-test").unwrap().unwrap().revoked_at_ms.is_some());

        // The fixture installs B under a new pane and pass on the same host.
        let worker = ledger.member(r.key.member).unwrap().unwrap();
        let previous = (r.key, r.pane.clone());
        r.key = routed_task_on(&r.rt, &r.project, &worker);
        r.grant = "rg-next";
        (r.pane, r.pid) = Run::install(&r.rt, &r.project, r.key, r.role, r.grant, 8);
        assert_ne!(r.key.task, previous.0.task);
        assert_ne!(r.pane, previous.1);
        r.timed_door(DeliveryDoor::TypedLine { enter_after_ms: 300 });
        let b = r.queue("b");
        let stale = r.rt.handle_member(&old.0, Some("rg-test"), None, None, Some("late"), BoardCall::Inbox);
        assert_eq!(stale.unwrap_err().code(), "pane-gone");
        assert_eq!((r.state(), r.first()), (LinkState::Pending, Unused));
        r.timed_submit();
        let new = r.ready();
        old.1.close();
        r.rt.member_closed(&old.0);
        assert_eq!(r.state(), LinkState::Ready);
        assert_eq!(r.unread(), [b]);
        r.status(Working);
        r.fresh_head(&new.0, "b");
        assert_eq!(r.first(), Done);
    }

    #[tokio::test]
    async fn on_demand_start_delivers_once_ms() {
        for proof in ["before Enter", "during turn", "proof only", "after Done"] {
            let r = Run::timed_worker();
            r.timed_line();
            let before = (proof == "before Enter").then(|| r.ready());
            r.enter(1_800);
            r.status(Working);
            let during = (proof == "during turn").then(|| r.ready());
            assert_eq!(r.first(), Submitted { at: UptimeMs(1_800) });
            if let Some(conn) = before.or(during) {
                r.pass(1_801);
                assert_eq!(r.actions().len(), 2);
                r.fresh_head(&conn.0, "first");
                assert_eq!(r.first(), Done);
                r.healthy_done();
                assert_eq!(r.task().said.as_deref(), Some("done"));
            } else {
                // No receipt in either case. Only the turn with proof at
                // Done may supply its words, even if both are Ready later.
                let pending = proof == "after Done";
                if !pending {
                    r.ready();
                }
                let end = r.done();
                assert_eq!(end.failed, pending);
                if pending {
                    r.ready();
                }
                r.callback(end, Some("late"));
                assert_eq!(r.task().said.as_deref(), (!pending).then_some("late"));
                r.queue("coordinator");
                let head = r.note(r.key, Party::Person, "new head");
                assert_eq!(r.rt.next_unread(r.key), Some(head));
                r.rt.on_session_switched(r.key, "cleared");
                r.ready();
                r.attempts_frozen(1_800);
                assert_eq!(r.first(), Submitted { at: UptimeMs(1_800) });
                assert_eq!(r.deadline(1_800), None);
            }
            assert_eq!(r.actions().len(), 2);
        }
    }

    #[tokio::test]
    async fn on_demand_known_session_one_run_ms() {
        use cf_engine::Outcome;
        for outcome in [Outcome::Exit(true), Outcome::Exit(false), Outcome::TimedOut, Outcome::NotStarted] {
            let r = Run::timed_worker();
            r.timed_door(Run::queue_door(30_000));
            r.live(|live| assert!(live.telling.thread_proved("current", cf_engine::Proof::Call)));
            let selection = r.live(|live| live.telling.selection());
            r.wait_for_settle(0);
            r.pass(1_500);
            let only = [Step::Run { session: "current".into(), upto: r.unread()[0], selection }];
            assert_eq!(r.actions(), only);
            assert_eq!(r.first(), Submitted { at: UptimeMs(1_500) });
            assert!(r.live(|live| live.command_running()));
            r.command_ended(outcome);
            assert!(!r.live(|live| live.command_running()));
            // command_ended uses host uptime. Capture the ordinary grace
            // deadline from Telling, separately from the reservation clock.
            let grace = r.telling().next_deadline_ms(1_500);
            assert_eq!(grace.is_some(), outcome != Outcome::NotStarted);
            for at in [1_500, 1_800, 31_499, 31_500] {
                r.pass(at);
                assert_eq!(r.deadline(at), Some(181_500));
                assert_eq!(r.actions(), only);
            }
            let conn = r.ready();
            let expiry = grace.unwrap_or(31_500);
            r.pass(expiry);
            assert_eq!(r.actions(), only);
            assert_eq!(r.deadline(expiry), None);
            r.status(Working);
            r.fresh_head(&conn.0, "queued");
            assert_eq!(r.first(), Done);
            assert_eq!(r.rt.board.ledger().reminder_of(r.key.member, r.key.task).unwrap(), None);
        }
        let r = Run::timed_worker();
        r.timed_door(Run::queue_door(30_000));
        r.live(|live| live.session_used = true); // resumed, no active session heard
        r.timed_submit();
        r.status(Working);
        r.fresh_head(&r.ready().0, "resumed");
        assert_eq!(r.first(), Done);
    }

    #[tokio::test]
    async fn never_binds_unverified_once_ms() {
        for (bound_only, key) in
            [(false, None), (true, None), (false, Some(b"\r".as_slice())), (true, Some(b"\x1b[13u"))]
        {
            let r = Run::timed_worker();
            // The child answered initialize, but never confirmed Ready.
            let bound = bound_only.then(|| r.bind(None));
            r.queue("m2");
            let ids = r.unread();
            let at = if let Some(key) = key {
                r.wait_for_settle(0);
                r.pass(1_500);
                assert_eq!(r.actions(), [Step::TypeLine { upto: ids[0] }]);
                r.keys(1_621, key);
                r.keys(1_700, b"\r");
                r.pass(1_800);
                assert_eq!(r.actions().len(), 1);
                1_621
            } else {
                r.timed_submit();
                1_800
            };
            r.expires_once(at);
            let conn = if let Some(conn) = bound {
                r.rt.ready_member(&conn.0).unwrap();
                conn
            } else {
                r.ready()
            };
            r.pass(at + 360_001);
            assert_eq!(r.actions().len(), 1 + usize::from(key.is_none()));
            assert_eq!(r.unread(), ids);
            assert_eq!(r.first(), Submitted { at: UptimeMs(at) });
            assert!(r.incident().unwrap().noticed);
            r.status(Working);
            r.fresh_head(&conn.0, "late");
            assert_eq!(r.first(), Done);
        }
    }

    fn lost_until_notice(r: &Run, loss: LinkLoss) {
        let ids = r.unread();
        let writes = r.actions();
        let task = r.task();
        let lost = r.live(|live| live.link.as_ref().unwrap().lost_at.unwrap().as_u64());
        assert_eq!(r.state(), LinkState::Lost(loss));
        assert_eq!(r.deadline(lost), Some(lost + 2_000));
        for delta in [0, 1_999, 2_000, 2_001] {
            r.rt.links_due(UptimeMs(lost + delta));
            r.pass(lost + delta);
            assert_eq!(r.actions(), writes);
            assert_eq!(r.unread(), ids);
            assert_eq!(r.task(), task);
            assert_eq!(r.owner_inbox().len(), usize::from(delta >= 2_000));
            assert_eq!(r.incident().unwrap().noticed, delta >= 2_000);
            assert!(!r.rt.slots()[&r.key].told_unread);
        }
        assert!(r.owner_inbox()[0].body.contains("lost its board connection"));
    }

    #[tokio::test]
    async fn missing_member_context_under_pane_ms() {
        let r = Run::timed_worker();
        r.wait_for_settle(0);
        r.fault();
        r.pass(1_500);
        r.pass(1_800);
        assert!(r.actions().is_empty());
        assert_eq!(r.first(), Unused);
        lost_until_notice(&r, LinkLoss::MemberContextMissing);
    }

    #[tokio::test]
    async fn bad_context_never_person_ms() {
        use cf_proto::HostErrorCode as Code;
        for (pass, role, code, loss) in [
            ("rg-test", None, Code::MemberContextMissing, LinkLoss::MemberContextMissing),
            ("wrong", Some(MemberRole::Worker), Code::GrantInvalid, LinkLoss::GrantInvalid),
            ("rg-test", Some(MemberRole::Chief), Code::ScopeMismatch, LinkLoss::ScopeMismatch),
        ] {
            let r = Run::timed_worker();
            let result = r.rt.bind_member(r.pid, LinkConn::new(), Some(pass.into()), role, None);
            assert_eq!(result.err(), Some(code));
            for at in [1_499, 1_500, 1_800] {
                r.pass(at);
                assert!(r.actions().is_empty());
            }
            lost_until_notice(&r, loss);
            assert!(r.rt.board.ledger().unread_for_person(r.project.id).unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn loss_after_line_no_enter_no_retry_ms() {
        for change in ["none", "edit", "clear", "session"] {
            let r = Run::timed_worker();
            r.queue("next");
            r.timed_line();
            r.fault();
            r.pass(1_800);
            assert_eq!(r.actions().len(), 1);
            let lost = r.live(|live| live.link.as_ref().unwrap().lost_at.unwrap().as_u64());
            match change {
                "edit" => r.keys(lost, b"\x7f"),
                "clear" => r.keys(lost, b"\x15"),
                "session" => r.rt.on_session_switched(r.key, "new"),
                _ => {}
            }
            r.pass(lost + 1_999);
            assert_eq!(r.actions().len(), 1);
            let conn = r.ready();
            let at = lost + 2_000;
            r.rt.links_due(UptimeMs(at));
            assert!(r.owner_inbox().is_empty());
            if change == "none" {
                let (_, id) = sibling(&r);
                let ledger = r.rt.board.ledger();
                ledger.turn_cut(r.key.member, 1, Some(id), text::CutBy::Host.code()).unwrap();
                r.step(at);
                assert_eq!(r.actions().len(), 1);
                ledger.turn_ended(r.key.member).unwrap();
                r.enter(at + 1);
                assert_eq!(r.first(), Submitted { at: UptimeMs(at + 1) });
                let again = r.close(&conn).as_u64();
                r.pass(again + 1_999);
                r.ready();
                r.rt.links_due(UptimeMs(again + 2_000));
                r.attempts_frozen(again + 2_000);
                assert_eq!(r.actions().len(), 2);
            } else {
                assert_eq!(r.first(), Cancelled);
                assert_eq!(r.deadline(at), None);
                assert_eq!(r.shown(), Some(cf_proto::BoardLinkState::PromptHeld));
                r.status(Working);
                r.fresh_head(&conn.0, "person");
                r.healthy_done();
                assert_eq!(r.first(), Done);
                assert!(r.telling().prompt_held());
                r.rt.links_due(UptimeMs(at + 180_000));
                r.pass(at + 180_000);
                assert_eq!(r.actions().len(), 1);
                assert!(r.owner_inbox().is_empty());
            }
        }

        // A mismatch also blocks the board's Enter. A person's own
        // Enter on the original line still counts, even before recovery.
        let r = Run::timed_worker();
        r.timed_line();
        let wrong = r.rt.bind_member(r.pid, LinkConn::new(), Some(r.grant.into()), Some(MemberRole::Chief), None);
        assert_eq!(wrong.err(), Some(cf_proto::HostErrorCode::ScopeMismatch));
        assert_eq!(r.state(), LinkState::Lost(LinkLoss::ScopeMismatch));
        r.pass(1_800);
        assert_eq!(r.actions().len(), 1);
        let at = r.live(|live| live.link.as_ref().unwrap().lost_at.unwrap().as_u64());
        r.keys(at, b"\x1b[13u");
        assert_eq!(r.first(), Submitted { at: UptimeMs(at) });
        assert!(!r.telling().prompt_held());
        r.ready();
        r.rt.links_due(UptimeMs(at + 2_000));
        r.attempts_frozen(at + 2_000);
        assert_eq!(r.actions().len(), 1);

        // A Ready socket closes while its first Enter is owed. Working
        // races the new proof. A stale EOF cannot undo the replacement.
        let r = Run::timed_worker();
        r.timed_line();
        let old = r.ready();
        let lost = r.close(&old).as_u64();
        r.pass(lost);
        r.status(Working);
        let current = r.ready();
        r.rt.member_closed(&old.0);
        r.pass(lost + 1);
        assert_eq!(r.actions().len(), 1);
        assert_eq!(r.state(), LinkState::Ready);
        r.fresh_head(&current.0, "background");
        r.healthy_done();
        r.pass(lost + 2_000);
        assert!(r.telling().prompt_held());
        assert_eq!(r.actions().len(), 1);
    }

    #[tokio::test]
    async fn reconnect_delivers_once_in_order_ms() {
        let r = Run::timed_worker();
        r.queue("m2");
        r.queue("m3");
        let ids = r.unread();
        let old = r.ready();
        let lost = r.close(&old).as_u64();
        r.rt.links_due(UptimeMs(lost + 1_999));
        r.pass(lost + 1_999);
        let current = r.reconnect(Some(old.1.id));
        assert!(r.actions().is_empty());
        assert_eq!(r.unread(), ids);
        assert!(!r.incident().unwrap().noticed);
        let mut at = lost + 2_000;
        r.rt.links_due(UptimeMs(at));
        for (index, op) in ["m1", "m2", "m3"].into_iter().enumerate() {
            assert_eq!(r.unread(), ids[index..]);
            r.pointer(at);
            r.enter(at + 300);
            r.status(Working);
            r.fresh_head(&current.0, op);
            r.pass(at + 301);
            assert_eq!(r.actions().len(), 2 * (index + 1));
            if index < 2 {
                r.idle_again(at + 500);
                at += 2_000;
            }
        }
        assert_eq!(r.inbox_calls.get(), 3);
        assert!(r.owner_inbox().is_empty());

        // With the first submission still outstanding, neither the loss
        // nor the new proof grants the Enter retries of an ordinary turn.
        let r = Run::timed_worker();
        r.timed_submit();
        let old = r.ready();
        let lost = r.close(&old).as_u64();
        let current = r.reconnect(Some(old.1.id));
        r.attempts_frozen(lost);
        assert_eq!(r.actions().len(), 2);
        r.status(Working);
        r.fresh_head(&current.0, "owed");
        assert_eq!(r.first(), Done);
    }

    #[tokio::test]
    async fn genuine_refusals_keep_link_ms() {
        let r = Run::timed_worker();
        r.timed_submit();
        r.status(Working);
        let conn = r.ready();
        let before = r.unread();
        for (op, call, code) in [
            ("missing", BoardCall::TaskShow { task_id: Some("T-999".into()) }, "not-found"),
            (
                "finish",
                BoardCall::TaskFinish { task_id: None, result: "done".into(), outcome: None, memory: None },
                "refused",
            ),
        ] {
            assert_eq!(r.call(&conn.0, op, call).unwrap_err().code(), code);
            assert_eq!(r.state(), LinkState::Ready);
            assert!(r.incident().is_none());
            assert_eq!(r.unread(), before);
            assert_eq!(r.first(), Submitted { at: UptimeMs(1_800) });
        }
        r.rt.links_due(UptimeMs(181_800));
        r.pass(181_800);
        assert!(r.owner_inbox().is_empty());
        assert_eq!(r.actions().len(), 2);
        r.fresh_head(&conn.0, "accepted");
    }

    #[tokio::test]
    async fn host_unreachable_or_old_host_ms() {
        // Neither transport failure gives this host an attributable bind
        // or fault. Exercise that silence on the command path, including
        // a timeout, with the original reservation as the sole time origin.
        let r = Run::timed_worker();
        r.timed_door(Run::queue_door(30_000));
        r.live(|live| assert!(live.telling.thread_proved("current", cf_engine::Proof::Call)));
        let selection = r.live(|live| live.telling.selection());
        r.wait_for_settle(0);
        r.pass(1_500);
        assert_eq!(r.actions(), [Step::Run { session: "current".into(), upto: r.unread()[0], selection }]);
        r.command_ended(cf_engine::Outcome::TimedOut);
        r.queue("second");
        r.expires_once(1_500);
        assert_eq!(r.rt.panes.list().len(), 1);
    }

    #[tokio::test]
    async fn eof_while_idle_holds_with_one_notice_ms() {
        let r = Run::timed_worker();
        let ids = [r.queue("m2"), r.queue("m3"), r.queue("m4")];
        let conn = r.ready();
        r.wait_for_settle(0);
        r.pointer(1_500);
        r.enter(1_800);
        r.status(Working);
        r.fresh_head(&conn.0, "m1");
        r.idle_again(2_000);
        assert_eq!(r.unread(), ids);
        r.close(&conn);
        r.pass(3_500);
        assert_eq!(r.actions().len(), 2);
        lost_until_notice(&r, LinkLoss::ConnectionClosed);
        assert_eq!(r.unread(), ids);
    }

    #[tokio::test]
    async fn bind_and_ready_change_nothing_ms() {
        let r = Run::timed_worker();
        r.queue("m2");
        r.timed_submit();
        let ledger = r.rt.board.ledger();
        let task = r.task();
        let ids = r.unread();
        let telling = r.telling();
        let scope =
            cf_ledger::project_incarnation_receipt_scope(&r.project, &format!("m:{}:t:{}", r.key.member, task.id));
        let unchanged = || {
            assert_eq!(r.task(), task);
            assert_eq!(r.unread(), ids);
            assert_eq!(r.telling(), telling);
            assert_eq!(r.first(), Submitted { at: UptimeMs(1_800) });
            assert!(ledger.operation_receipt_get(&scope, "read").unwrap().is_none());
            assert!(ledger.turn_under_way(r.key.member).unwrap().is_none());
            assert!(ledger.conversation_of(r.key.member, r.key.task).unwrap().is_none());
            assert!(r.rt.board.active_cooldown(r.key.member).unwrap().is_none());
            r.live(|live| {
                assert!(!live.has_read && !live.session_used);
                assert!(live.read_this_turn.is_none() && live.early_read.is_none());
                assert!(!live.quota_recover_now && !live.quota_recover_on_unread);
                assert_eq!((live.acked, live.healthy_turns), (AckedRevisions::default(), 0));
            });
        };
        let bound = r.bind(None);
        assert_eq!(r.state(), LinkState::Pending);
        r.rt.links_due(UptimeMs(181_799));
        assert_eq!(r.deadline(181_799), Some(181_800));
        unchanged();
        r.rt.ready_member(&bound.0).unwrap();
        r.rt.links_due(UptimeMs(181_800));
        r.pass(181_800);
        assert_eq!(r.state(), LinkState::Ready);
        assert_eq!(r.deadline(181_800), None);
        assert!(r.incident().is_none() && r.owner_inbox().is_empty());
        unchanged();
        r.status(Working);
        r.fresh_head(&bound.0, "read");
        assert!(ledger.operation_receipt_get(&scope, "read").unwrap().is_some());
    }

    #[tokio::test]
    async fn standing_seat_first_attempt_once_ms() {
        let eligible = |r: &Run, at| {
            assert!(r.actions().is_empty());
            assert_eq!(r.first(), Unused);
            r.pointer(at);
            r.enter(at + 300);
            assert_eq!(r.first(), Submitted { at: UptimeMs(at + 300) });
            assert_eq!(r.deadline(at + 300), Some(at + 180_300));
            r.rt.links_due(UptimeMs(at + 180_299));
            r.pass(at + 180_299);
            assert_eq!(r.actions().len(), 2);
            assert_eq!(r.state(), LinkState::Pending);
            assert!(r.incident().is_none());
        };
        for role in [MemberRole::Chief, MemberRole::Counsel] {
            let r = Run::new(role);
            r.timed_door(DeliveryDoor::TypedLine { enter_after_ms: 300 });
            r.wait_for_settle(0);
            r.pass(1_500);
            r.rt.links_due(UptimeMs(180_001));
            r.pass(180_001);
            assert_eq!(r.deadline(180_001), None);
            r.queue("first");
            eligible(&r, 180_002);
        }

        for hold in ["stop", "handoff", "unassigned", "draft"] {
            let r = Run::timed_worker();
            let ledger = r.rt.board.ledger();
            let task = r.key.task.unwrap();
            match hold {
                "stop" => {
                    r.rt.slots().get_mut(&r.key).unwrap().stop_guard =
                        Some(StopGuard { pane_id: "prior".into(), run_gen: 6, state: StopState::Ending });
                }
                "handoff" => stage_handoff(ledger, task, r.key.member, r.owner),
                "unassigned" => ledger.task_set_assignee(task, None, 2).unwrap(),
                _ => r.keys(1, b"draft"),
            }
            r.pass(1_500);
            r.rt.links_due(UptimeMs(200_000));
            r.pass(200_000);
            assert!(r.incident().is_none());
            match hold {
                "stop" => r.rt.slots().get_mut(&r.key).unwrap().stop_guard = None,
                "handoff" => discard_handoff(ledger, task),
                "unassigned" => ledger.task_set_assignee(task, Some(r.key.member), 3).unwrap(),
                _ => {
                    r.keys(200_000, b"\x15");
                    assert_eq!(r.deadline(200_000), Some(210_000));
                    r.pass(209_999);
                }
            }
            eligible(&r, if hold == "draft" { 210_000 } else { 200_001 });
        }
    }

    #[tokio::test]
    async fn verified_idle_delivery_ordinary_ms() {
        for verified_first in [true, false] {
            let r = Run::timed_worker();
            let second = r.queue("m2");
            let third = r.queue("m3");
            let conn = if verified_first {
                let conn = r.ready();
                r.wait_for_settle(0);
                r.pointer(1_500);
                r.enter(1_800);
                conn
            } else {
                r.timed_submit();
                r.ready()
            };
            r.status(Working);
            r.fresh_head(&conn.0, "m1");
            assert_eq!(r.first(), if verified_first { NotNeeded } else { Done });

            // Miss m2 once. Exactly one tell-again, with the same Enter
            // delay, can reach it. Its receipt gives m3 a fresh budget.
            r.idle_again(2_000);
            r.pointer(3_500);
            r.enter(3_800);
            r.status(Working);
            r.idle_again(4_000);
            assert_eq!(r.telling().told(), (Some(second), 0));
            r.pointer(5_500);
            assert_eq!(r.telling().told(), (Some(second), 1));
            r.enter(5_800);
            r.status(Working);
            r.pass(5_801);
            assert!(r.owner_inbox().is_empty());
            r.fresh_head(&conn.0, "m2");
            r.idle_again(6_000);
            r.pointer(7_500);
            assert_eq!(r.telling().told(), (Some(third), 0));
            r.enter(7_800);
            r.status(Working);
            r.fresh_head(&conn.0, "m3");
            assert_eq!(r.inbox_calls.get(), 3);
            assert_eq!(r.actions().len(), 8);
            assert!(r.unread().is_empty() && r.owner_inbox().is_empty());

            // A later line that never starts gets three more Enters.
            // At +16 s it is stuck. There is no first-turn extension.
            r.queue("no turn");
            r.idle_again(8_000);
            r.pointer(9_500);
            r.enter(9_800);
            for due in [13_800, 17_800, 21_800, 25_800] {
                let before = r.actions();
                r.pass(due - 1);
                assert_eq!(r.actions(), before);
                assert_eq!(r.deadline(due - 1), Some(due));
                assert!(r.owner_inbox().is_empty());
                if due < 25_800 {
                    r.enter(due);
                } else {
                    r.pass(due);
                    assert_eq!(r.actions(), before);
                }
            }
            assert_eq!(r.actions().len(), 13);
            assert_eq!(r.rt.slots()[&r.key].told_kind, Some(GaveUp::Stuck));
            r.pass(189_800);
            assert_eq!(r.owner_inbox().len(), 1);
            assert_eq!(r.actions().len(), 13);
            assert_eq!(r.state(), LinkState::Ready);
            assert!(r.incident().is_none());
        }
    }

    /// BC-A30, the deterministic host half. Each stage checks actual message
    /// acknowledgements; operation-receipt rows can include replays.
    struct Five {
        run: Run,
        ids: Vec<i64>,
        task: cf_ledger::Task,
        receipts: HashSet<i64>,
    }

    impl Five {
        fn start(words: Option<&str>) -> (Self, Connection) {
            let r = Run::worker();
            for body in ["m2", "m3", "m4", "m5"] {
                r.queue(body);
            }
            let conn = r.ready();
            let mut s = Self { ids: r.unread(), task: r.task(), run: r, receipts: HashSet::new() };
            assert_eq!(s.ids.len(), 5);
            s.notify(1_000);
            s.fresh(&conn.0, "m1");
            let end = s.run.done();
            s.check(None, true, None);
            s.run.callback(end, words);
            s.task.said = words.map(str::to_owned);
            s.check(None, false, None); // B1
            s.notify(2_000); // B2
            (s, conn)
        }

        fn check(&self, told: Option<i64>, checking: bool, noticed: Option<bool>) {
            let r = &self.run;
            let ledger = r.rt.board.ledger();
            assert_eq!(r.unread(), self.ids[self.receipts.len()..]);
            for &id in &self.ids {
                let message = ledger.message(id).unwrap().unwrap();
                assert_eq!(message.read_at_ms.is_some(), self.receipts.contains(&id));
                assert!(!message.said_unreached);
            }
            assert_eq!(r.task(), self.task);
            assert_eq!(r.rt.board.owner_of(&self.task).unwrap(), Party::Member(r.owner));
            assert!(ledger.unanswered_questions_from(r.key.member).unwrap().is_empty());
            assert!(ledger.pending_handoff_get(self.task.id).unwrap().is_none());
            assert!(r.rt.board.active_cooldown(r.key.member).unwrap().is_none());
            assert!(ledger.unread_for_person(r.project.id).unwrap().is_empty());
            assert_eq!(r.rt.panes.list().len(), 1);
            let owner = r.owner_inbox();
            assert_eq!(owner.len(), usize::from(noticed == Some(true)));
            if let Some(msg) = owner.first() {
                assert_eq!(msg.to, Party::Member(r.owner));
                assert!(msg.body.contains("lost its board connection"));
            }
            let slots = r.rt.slots();
            let slot = &slots[&r.key];
            let live = slot.live.as_ref().unwrap();
            assert_eq!(live.pane_id, r.pane);
            assert_eq!(live.run_gen(), Some(7));
            assert_eq!(live.first, NotNeeded);
            assert_eq!(live.telling.told(), (told, 0));
            assert_eq!(live.refusal_check, checking);
            assert!(!live.error_check && !live.command_running() && !live.quota_recover_on_unread);
            assert!(!live.quota_recover_now);
            assert_eq!((slot.told_unread, slot.told_kind, slot.newest_seen), (false, None, self.ids.last().copied()));
            assert_eq!(slot.link_incident.map(|incident| incident.noticed), noticed);
            assert!(slot.link_incident.is_none_or(|incident| !incident.relaunched));
            assert!(slot.retry_attempt.is_none() && slot.stop_guard.is_none());
        }

        fn notify(&self, at: u64) {
            let r = &self.run;
            let before = r.actions().len();
            let head = self.ids[self.receipts.len()];
            r.pass(at);
            r.pass(at + 300);
            assert_eq!(r.actions()[before..], [Step::TypeLine { upto: head }, Step::PressEnter]);
            r.status(Working);
            self.check(Some(head), false, r.incident().map(|inc| inc.noticed));
        }

        fn fresh(&mut self, scope: &BoundMember, op: &str) -> cf_proto::board::MessageView {
            let id = self.ids[self.receipts.len()];
            let msg = self.run.read(scope, op, false);
            assert_eq!(msg.id, cf_proto::board::message_label(id));
            assert!(self.receipts.insert(id));
            assert_eq!(msg.body, format!("m{}", self.receipts.len()));
            let marker = self.run.rt.board.ledger().turn_under_way(self.run.key.member).unwrap().unwrap();
            assert_eq!(marker.1, Some(id));
            self.check(None, false, None);
            msg
        }

        fn unavailable(&self, old: &Connection) -> UptimeMs {
            let r = &self.run;
            let at = r.close(old);
            // B3
            self.check(Some(self.ids[1]), false, Some(false));
            // The real child's unavailable socket and its uncertainty words
            // belong to BL. Here no reconnect is delivered until the barrier.
            for (op, call) in
                [("m2", BoardCall::Inbox), ("question", BoardCall::Ask { task_id: None, question: "which?".into() })]
            {
                assert_eq!(r.call(&old.0, op, call).unwrap_err().code(), "connection-replaced");
                r.pass(2_450);
                self.check(Some(self.ids[1]), false, Some(false));
            }
            at
        }

        fn failed_done(&self) -> TurnEnd {
            let end = self.run.done();
            assert!(end.refusal_first && end.failed);
            self.check(Some(self.ids[1]), true, Some(false)); // B4
            assert!(self.run.rt.board.ledger().turn_under_way(self.run.key.member).unwrap().is_none());
            end
        }

        fn counts(&self) -> (usize, usize, usize, usize, usize) {
            let r = &self.run;
            let actions = r.actions();
            let pointers = actions.iter().filter(|s| matches!(s, Step::TypeLine { .. })).count();
            assert_eq!(pointers, actions.iter().filter(|s| **s == Step::PressEnter).count());
            assert_eq!(actions.len(), pointers * 2);
            let owner = r.owner_inbox();
            let notices = owner.iter().filter(|m| m.body.contains("board connection")).count();
            (pointers, r.inbox_calls.get(), self.receipts.len(), notices, owner.len() - notices)
        }
    }

    fn recover_inside_settle(words: Option<&str>) {
        let (mut s, old) = Five::start(words);
        let at = s.unavailable(&old);
        let end = s.failed_done();
        s.run.rt.links_due(at.saturating_add_ms(499));
        let conn = s.run.reconnect(Some(old.1.id));
        s.check(None, true, Some(false)); // B5
        s.run.pass(2_500);
        assert_eq!(s.run.actions().len(), 4);
        s.run.callback(end, Some("failed words"));
        s.check(None, false, Some(false)); // B6
        s.run.rt.links_due(at.saturating_add_ms(2_000));
        for n in 2..=5 {
            s.notify(1_000 + n * 1_000); // B7 and later
            let msg = s.fresh(&conn.0, &format!("m{n}"));
            if n == 2 {
                let mut replay = s.run.read(&conn.0, "replay", true);
                assert!(replay.read_at_ms.is_some());
                replay.read_at_ms = msg.read_at_ms;
                assert_eq!(replay, msg);
                s.run.pass(3_900);
                s.check(None, false, None);
            }
            if n < 5 {
                let end = s.run.done();
                assert!(!end.failed);
                s.run.callback(end, Some("later words"));
                s.task.said.get_or_insert_with(|| "later words".into());
                s.check(None, false, None);
            }
        }
        let counts = s.counts();
        assert_eq!(counts, (6, 7, 5, 0, 0));
        let heads: Vec<_> = s
            .run
            .actions()
            .into_iter()
            .filter_map(|step| match step {
                Step::TypeLine { upto } => Some(upto),
                _ => None,
            })
            .collect();
        let mut order = s.ids.clone();
        order.insert(2, s.ids[1]);
        assert_eq!(heads, order);
        eprintln!("R (pointers, Inbox calls, fresh receipts, notices, NotReached) = {counts:?}");
    }

    fn still_lost_at_settle() {
        let (s, old) = Five::start(Some("initial"));
        let at = s.unavailable(&old);
        let end = s.failed_done();
        s.run.callback(end, Some("failed words"));
        s.run.rt.links_due(at.saturating_add_ms(1_999));
        s.check(Some(s.ids[1]), false, Some(false));
        s.run.rt.links_due(at.saturating_add_ms(2_000));
        s.run.pass(6_000);
        s.run.rt.links_due(at.saturating_add_ms(2_001));
        s.check(Some(s.ids[1]), false, Some(true));
        let counts = s.counts();
        assert_eq!(counts, (2, 2, 1, 1, 0));
        eprintln!("N at settle (pointers, Inbox calls, fresh receipts, notices, NotReached) = {counts:?}");
    }

    fn reconnect_first_try() {
        let (mut s, old) = Five::start(None);
        let at = s.run.close(&old);
        assert_eq!(s.run.call(&old.0, "m2", BoardCall::Inbox).unwrap_err().code(), "connection-replaced");
        let (scope, _) = s.run.reconnect(Some(old.1.id));
        let second = s.fresh(&scope, "m2");
        assert_eq!(s.run.read(&scope, "m2", false), second); // stored reply, not another commit
        let end = s.run.done();
        assert!(!end.failed);
        s.run.callback(end, Some("second"));
        s.task.said = Some("second".into());
        s.run.rt.links_due(at.saturating_add_ms(2_000));
        s.check(None, false, None);
        // Four host calls: m1, the failed request, its retry, and the stored-reply control.
        assert_eq!(s.counts(), (2, 4, 2, 0, 0));
    }

    fn swap_before_close() {
        for current_read in [false, true] {
            let (mut s, old) = Five::start(Some("initial"));
            let conn = s.run.ready();
            let mut changes = s.run.rt.subscribe();
            let before = s.run.telling();
            // The previous status already left a permit. Park an observer
            // after consuming it to detect even a wake without an announcement.
            let rt = Arc::clone(&s.run.rt);
            let mut prior = std::pin::pin!(rt.wake.notified());
            assert!(prior.as_mut().enable());
            let mut wake = std::pin::pin!(rt.wake.notified());
            assert!(!wake.as_mut().enable());
            for call in [BoardCall::Inbox, BoardCall::Ask { task_id: None, question: "which?".into() }] {
                assert_eq!(s.run.call(&old.0, "stale", call).unwrap_err().code(), "connection-replaced");
            }
            old.1.close();
            s.run.rt.member_closed(&old.0);
            assert!(changes.try_recv().is_err());
            assert!(!wake.as_mut().enable());
            assert_eq!(s.run.telling(), before);
            assert_eq!(s.run.live(|live| live.link.as_ref().unwrap().losses), 0);
            s.check(Some(s.ids[1]), false, None);
            if current_read {
                s.fresh(&conn.0, "current");
            }
            let end = s.run.done();
            assert!(!end.failed);
            s.run.callback(end, Some("other"));
            if current_read {
                s.check(None, false, None);
            } else {
                s.check(Some(s.ids[1]), false, None);
                miss(&s.run, 3_000);
                assert_eq!(s.run.telling().told(), (Some(s.ids[1]), 1));
                assert_eq!(s.run.owner_inbox().len(), 1);
                assert_eq!(s.run.rt.slots()[&s.run.key].told_kind, Some(GaveUp::NotRead));
            }
        }
    }

    fn healthy_late_end() {
        let r = Run::worker();
        let conn = r.ready();
        r.status(Working);
        r.read(&conn.0, "m1", false);
        let end = r.done();
        assert!(!end.failed);
        let at = r.close(&conn);
        r.rt.links_due(at.saturating_add_ms(499));
        r.callback(end, Some("healthy"));
        assert!(r.task().nudged);
        assert_eq!(r.task().said.as_deref(), Some("healthy"));
        assert!(r.owner_inbox().is_empty());
        assert_eq!(r.rt.board.ledger().unread_for_member(r.key.member).unwrap()[0].kind, MessageKind::Nudge);
    }

    fn counsel_write_in_loss() {
        let (s, old) = Five::start(Some("initial"));
        s.unavailable(&old);
        let end = s.failed_done();
        let r = &s.run;
        r.callback(end, Some("failed"));
        let (other, _) = sibling(r);
        let extra = r.queue("write");
        r.pass(3_000);
        assert_eq!(r.rt.slots()[&r.key].newest_seen, s.ids.last().copied());
        assert_eq!(s.counts(), (2, 2, 1, 0, 0));
        r.ready();
        r.rt.more_may_have_arrived(r.key);
        assert_eq!(r.rt.slots()[&r.key].newest_seen, Some(extra));
        miss(r, 4_000);
        r.rt.more_may_have_arrived(r.key);
        assert_eq!(r.telling().told(), (Some(s.ids[1]), 0));
        assert_eq!(r.rt.slots()[&other].newest_seen, None);
        assert_eq!(r.task(), s.task);
    }

    fn genuine_misses(recover: bool, read_again: bool) {
        let (s, old) = Five::start(Some("initial"));
        let rconn;
        if recover {
            s.unavailable(&old);
            let end = s.failed_done();
            s.run.callback(end, Some("failed words"));
            rconn = s.run.ready();
            miss(&s.run, 3_000);
        } else {
            rconn = old;
            let end = s.run.done();
            assert!(!end.failed);
            s.run.callback(end, Some("first miss"));
        }
        let r = &s.run;
        assert!(r.owner_inbox().is_empty());
        assert_eq!(r.telling().told(), (Some(s.ids[1]), 0));
        r.pass(4_000);
        r.pass(4_300);
        assert_eq!(r.telling().told(), (Some(s.ids[1]), 1));
        r.status(Working);
        if read_again {
            r.read(&rconn.0, "read", false);
        }
        let end = r.done();
        r.callback(end, Some("told again"));
        r.rt.tell_of_what_did_not_arrive(r.key);
        r.rt.tell_of_what_did_not_arrive(r.key);
        assert_eq!(r.owner_inbox().len(), usize::from(!read_again));
        if !read_again {
            assert_eq!(r.rt.slots()[&r.key].told_kind, Some(GaveUp::NotRead));
            assert!(r.rt.board.ledger().message(s.ids[1]).unwrap().unwrap().said_unreached);
            r.status(Working);
            r.read(&rconn.0, "read", false);
            assert_eq!(r.owner_inbox().len(), 2);
            assert!(r.owner_inbox()[1].body.contains("earlier alert is resolved"));
        }
        assert_eq!(r.unread(), s.ids[2..]);
        assert_eq!(r.task().said, s.task.said);
    }

    fn independent_errors() {
        use cf_harness::record::Refused;
        for mode in ["route", "harness", "refused"] {
            let (s, old) = Five::start(None);
            s.unavailable(&old);
            let r = &s.run;
            match mode {
                "route" => {
                    let end = s.failed_done();
                    r.callback(end, Some("board failure"));
                    s.check(Some(s.ids[1]), false, Some(false));
                }
                "harness" => {
                    r.status(Error);
                    let seq = r.live(|live| live.error_seq);
                    r.rt.error_stood(r.key, &r.pane, seq, Some("independent".into()), (None, None));
                    assert_eq!(r.owner_inbox().len(), 1);
                    assert!(!r.owner_inbox()[0].body.contains("independent"), "{}", r.owner_inbox()[0].body);
                    let person_notes = r.rt.board.ledger().unread_for_person(r.project.id).unwrap();
                    assert!(person_notes.iter().any(|m| m.body.contains("independent")), "{person_notes:?}");
                    assert!(r.rt.board.active_cooldown(r.key.member).unwrap().is_none());
                }
                _ => {
                    r.rt.board.ledger().project_auto_quota_recovery(r.project.id, false).unwrap();
                    let end = s.failed_done();
                    r.rt.turn_ended_as_known(end, Some(refusal(Refused::Usage)), None, None);
                    assert_eq!(r.owner_inbox().len(), 1);
                    let owner_body = &r.owner_inbox()[0].body;
                    assert!(owner_body.contains("on hold") && !owner_body.contains("provider refused"), "{owner_body}");
                    // No rest (`QM-11`): the refused task is held.
                    assert!(r.rt.board.active_cooldown(r.key.member).unwrap().is_none());
                    let fact = r.rt.board.ledger().member_block(r.key.member).unwrap().unwrap();
                    assert_eq!(fact.task_id, r.key.task);
                    assert!(!owner_body.contains(&fact.heading), "{owner_body}");
                    let person_notes = r.rt.board.ledger().unread_for_person(r.project.id).unwrap();
                    assert!(person_notes.iter().any(|m| m.body.contains(&fact.heading)), "{person_notes:?}");
                }
            }
            assert!(r.rt.board.ledger().turn_under_way(r.key.member).unwrap().is_none());
            // Holding a refused task ends its run; the other errors keep theirs.
            let live = r.rt.slots()[&r.key]
                .live
                .as_ref()
                .map(|live| live.error_check || live.refusal_check || live.telling.in_turn());
            assert_eq!(live, (mode != "refused").then_some(false));
            assert!(r.task().said.is_none() && !r.task().nudged);
            assert_eq!(r.task().assignee, Some(r.key.member));
            assert_eq!(r.unread(), s.ids[1..]);
        }
    }

    #[tokio::test]
    async fn failed_second_read_holds_then_delivers_once_ms() {
        recover_inside_settle(Some("initial")); // R
        recover_inside_settle(None);
        still_lost_at_settle(); // N, stop before BC-11 recovery
        reconnect_first_try(); // F
        genuine_misses(true, false); // M
        swap_before_close(); // S
        healthy_late_end(); // L
        counsel_write_in_loss(); // W
        independent_errors(); // E
        genuine_misses(false, false); // H
        genuine_misses(false, true);
    }

    /// A first attempt that only its member's rest holds, with something to read and nothing in
    /// line: nothing but the end of that rest is left to wake the board for it.
    mod rests {
        use super::super::super::teardown::{Ends, PATIENCE};
        use super::*;
        use std::sync::OnceLock;

        const REST: u64 = 60_000;
        /// Later than any of the times a step is given here, and than this host's own uptime.
        const LATER: u64 = 900_000;

        /// The member rests from now on, for `ms`. No work in line waits for the same.
        fn rests(r: &Run, ms: u64) -> EpochMs {
            let until = r.rt.wall_now().saturating_add_ms(ms);
            let ledger = r.rt.board.ledger();
            ledger.member_cooldown_set(r.key.member, until.as_u64(), "by hand").unwrap();
            assert!(ledger.tasks(r.project.id).unwrap().iter().all(|task| task.state != TaskState::Lined));
            assert_eq!(r.rt.board.next_cooldown_expiry().unwrap(), None);
            until
        }

        /// How long from now the board looks again, if it does with nothing else to wake it.
        fn wakes_in(rt: &BoardRuntime) -> Option<Duration> {
            let base = Instant::now();
            rt.next_delivery_deadline(rt.uptime_ms(), base).map(|at| at.saturating_duration_since(base))
        }

        #[track_caller]
        fn wakes_in_about(r: &Run, ms: u64, when: &str) {
            let wait = wakes_in(&r.rt).unwrap_or_else(|| panic!("{when}: nothing wakes it"));
            let least = Duration::from_millis(ms);
            assert!(wait >= least && wait < least + Duration::from_secs(5), "{when}: {wait:?}");
        }

        /// What a pass does for this one terminal, at a time of the test's own. Gives the end of
        /// the rest that the pass left the board to wake for.
        fn look(r: &Run) -> Option<EpochMs> {
            assert!(r.rt.lost_links_due(UptimeMs(1)).is_empty());
            r.step(LATER);
            r.rt.slots()[&r.key].rest_until
        }

        /// The first attempt's next step, as it was left before the rest began.
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Owes {
            Line,
            Enter,
            /// The same, its link proven since the line went in.
            EnterProven,
            /// Its harness's own command, for a session that is known.
            Run,
        }

        impl Owes {
            const ALL: [Self; 4] = [Self::Line, Self::Enter, Self::EnterProven, Self::Run];

            fn run(self) -> Run {
                let r = Run::worker();
                match self {
                    Self::Line => {}
                    Self::Enter => r.line(),
                    Self::EnterProven => {
                        r.line();
                        r.ready();
                    }
                    Self::Run => r.command(),
                }
                r
            }

            /// It was done, at `at`, and nothing more was.
            #[track_caller]
            fn assert_done(self, r: &Run, at: impl std::ops::RangeBounds<u64>) {
                let upto = r.unread()[0];
                let line = Step::TypeLine { upto };
                let submitted = |r: &Run| matches!(r.first(), Submitted { at: then } if at.contains(&then.as_u64()));
                match self {
                    Self::Line => {
                        assert!(matches!(r.first(), LineAwaitingEnter { .. }), "{self:?}: {:?}", r.first());
                        assert_eq!(r.actions(), [line], "{self:?}");
                        assert_eq!(r.live(|live| live.link_deadline()), None, "not submitted yet");
                    }
                    Self::Enter | Self::EnterProven => {
                        assert!(submitted(r), "{self:?}: {:?}", r.first());
                        assert_eq!(r.actions(), [line, Step::PressEnter], "{self:?}");
                    }
                    Self::Run => {
                        let selection = r.live(|live| live.telling.selection());
                        assert!(submitted(r), "{self:?}: {:?}", r.first());
                        assert_eq!(r.actions(), [Step::Run { session: "current".into(), upto, selection }]);
                    }
                }
                if let Submitted { at } = r.first() {
                    // Never counted from the rest, nor from when the line went in.
                    let proof_by = (self != Self::EnterProven).then(|| at.saturating_add_ms(180_000));
                    assert_eq!(r.live(|live| live.link_deadline()), proof_by, "{self:?}");
                }
            }
        }

        /// Whole passes, by the host's own uptime, where an Enter for a line typed at 1,000 is long
        /// due. The board looks again as the rest ends and no sooner, and does what was owed, once.
        /// A rest of another member says nothing about this one.
        #[tokio::test]
        async fn a_rest_that_ends_lets_its_first_attempt_go() {
            let asleep = Owes::ALL.into_iter().filter(|owes| {
                let r = owes.run();
                rests(&r, REST);
                r.rt.deliver();
                wakes_in(&r.rt).is_none()
            });
            assert_eq!(asleep.collect::<Vec<_>>(), [], "held by a rest, with nothing to wake it");
            for owes in Owes::ALL {
                for made_longer in [false, true] {
                    let case = format!("{owes:?}, made longer: {made_longer}");
                    let r = owes.run();
                    let other = rests(&r, REST).saturating_sub_ms(REST - 1_000);
                    r.rt.board.ledger().member_cooldown_set(r.owner, other.as_u64(), "theirs").unwrap();
                    let before = (r.first(), r.state(), r.telling(), r.actions());
                    assert_eq!(wakes_in(&r.rt), None, "{case}: nothing else is waited for");
                    let rests_still = |ms: u64, when: &str| {
                        r.rt.deliver();
                        r.rt.deliver();
                        assert_eq!((r.first(), r.state(), r.telling(), r.actions()), before, "{case}: {when}");
                        wakes_in_about(&r, ms, &format!("{case}: {when}"));
                    };
                    rests_still(REST, "as it begins");
                    r.clock.advance(REST - 1);
                    rests_still(1, "just before its end");
                    if made_longer {
                        rests(&r, REST + 1);
                        r.clock.advance(1);
                        rests_still(REST, "made longer");
                        r.clock.advance(REST - 1);
                        rests_still(1, "just before its later end");
                    }
                    // Over between a pass that still found it and the look at when the next one is.
                    r.clock.advance(1);
                    wakes_in_about(&r, 0, &format!("{case}: over"));

                    let from = r.rt.uptime_ms().as_u64();
                    r.rt.deliver();
                    owes.assert_done(&r, from..=r.rt.uptime_ms().as_u64());
                    assert_eq!(r.rt.slots()[&r.key].rest_until, None, "{case}");
                    // That rest is over, and wakes nothing again: only the attempt's own times do.
                    let pass = r.rt.uptime_ms().as_u64();
                    let own = r.live(|live| match owes {
                        Owes::Line => live.telling.next_deadline_ms(pass),
                        _ => live.link_deadline().map(UptimeMs::as_u64),
                    });
                    assert_eq!(r.deadline(pass), own, "{case}");
                    r.rt.deliver();
                    owes.assert_done(&r, from..=r.rt.uptime_ms().as_u64());
                    assert!(r.incident().is_none() && r.owner_inbox().is_empty(), "{case}");
                }
            }
        }

        /// Frozen until a step, with the pane's input held, looks whether the member rests: from
        /// that look on it is real time. It keeps each such look, so that a pass which came to the
        /// terminal in between would show.
        #[derive(Debug, Default)]
        struct RestClock {
            watch: OnceLock<(std::sync::Weak<BoardRuntime>, String)>,
            began: OnceLock<Instant>,
            looks: Mutex<Vec<u64>>,
        }

        impl cf_base::time::Clock for RestClock {
            fn now_ms(&self) -> u64 {
                // Neither lock is ever waited for here: whoever reads the clock may hold them.
                let in_a_step = self.watch.get().is_some_and(|(rt, pane)| {
                    let gate = rt.upgrade().map(|rt| rt.input_owner.gate(pane));
                    gate.is_some_and(|gate| matches!(gate.try_lock(), Err(std::sync::TryLockError::WouldBlock)))
                });
                if in_a_step {
                    self.began.get_or_init(Instant::now);
                }
                let now = NOW + self.began.get().map_or(0, |at| u64::try_from(at.elapsed().as_millis()).unwrap());
                if in_a_step {
                    self.looks.lock().unwrap().push(now);
                }
                now
            }
        }

        /// The host's own loop, in real time, over a real child: asleep from the look that finds
        /// the rest, it is woken by the end of that rest alone, and the attempt goes to its end. The
        /// line and its Enter are recorded, not written. The queue command is run in earnest.
        #[tokio::test]
        async fn the_loop_wakes_by_itself_for_a_first_attempt_as_a_rest_ends_observed() {
            for owes in [Owes::Line, Owes::Enter, Owes::Run] {
                let clock = Arc::new(RestClock::default());
                let e = Ends::by_clock(MemberRole::Worker, Arc::clone(&clock));
                let (rt, key) = (&e.rt, e.key);
                let upto = e.queue(key, "First.");
                let pane = e.pane(key);
                let queued = Path::new(&e.project.dir).join("queued");
                e.live(key, |live| {
                    if owes == Owes::Run {
                        let into = format!("printf '%s %s\\n' \"$0\" \"$1\" >> '{}'", queued.display());
                        live.door = DeliveryDoor::Command {
                            program: "/bin/sh".into(),
                            args: vec!["-c".into(), into, "{session}".into(), "{line}".into()],
                            enter_after_ms: 300,
                            taken_within_ms: 2_000,
                        };
                        live.telling = Telling::new(way_of(&live.door), 0, 0);
                        live.telling.status(0, Some(Idle));
                        assert!(live.telling.thread_proved("current", cf_engine::Proof::Call));
                    } else {
                        live.link.as_mut().unwrap().writes = Some(Default::default());
                    }
                });
                if owes == Owes::Enter {
                    rt.step_at(key, || UptimeMs(1_000));
                }
                let until = NOW + 700;
                rt.board.ledger().member_cooldown_set(e.seat, until, "by hand").unwrap();
                assert_eq!(rt.board.next_cooldown_expiry().unwrap(), None);
                assert_eq!(wakes_in(rt), None, "{owes:?}: nothing else is waited for");
                clock.watch.set((Arc::downgrade(rt), pane.id.clone())).unwrap();
                // Nothing the setup did is left to wake it.
                rt.wake.notify_one();
                rt.wake.notified().await;

                let began = rt.uptime_ms();
                let (stop, stopped) = tokio::sync::watch::channel(false);
                let looping = tokio::spawn(Arc::clone(rt).run(stopped));
                // Each step announces what it did, and so does the end of the command.
                e.until(|e| e.live(key, |live| matches!(live.first, Submitted { .. }) && !live.command_running()))
                    .await;
                stop.send(true).unwrap();
                tokio::time::timeout(PATIENCE, looping).await.unwrap().unwrap();

                let looks = clock.looks.lock().unwrap().clone();
                assert_eq!(looks[0], NOW, "{owes:?}: found resting");
                assert!(looks[1] >= until, "{owes:?}: looked at again before its end: {looks:?}, {until}");
                let (first, proof_by, writes) = e.live(key, |live| {
                    let writes = live.link.as_mut().unwrap().writes.take();
                    (live.first, live.link_deadline(), writes.map(|writes| writes.actions))
                });
                let Submitted { at } = first else { panic!("{owes:?}: {first:?}") };
                assert!(at.saturating_sub(began) >= 700, "{owes:?}: submitted {at:?}, begun {began:?}");
                assert_eq!(proof_by, Some(at.saturating_add_ms(180_000)), "{owes:?}");
                // Once each.
                if let Some(writes) = writes {
                    let steps = [Step::TypeLine { upto }, Step::PressEnter].map(|step| (step, text::POINTER_MCP));
                    assert_eq!(writes, steps, "{owes:?}");
                } else {
                    let ran = std::fs::read_to_string(&queued).unwrap();
                    assert_eq!(ran, format!("current {}\n", text::POINTER_MCP));
                }
                assert!(e.launches().is_empty(), "{owes:?}");
                pane.assert_runs();
            }
        }

        type Act = fn(&Run);

        fn slot(r: &Run, act: impl FnOnce(&mut TerminalSlot)) {
            act(r.rt.slots().get_mut(&r.key).unwrap());
        }

        /// What else holds a first attempt, and how that is let go.
        const HOLDS: [(&str, Act, Act); 11] = [
            ("paused", |r| r.rt.set_paused(r.project.id, true), |r| r.rt.set_paused(r.project.id, false)),
            (
                "stopped",
                |r| r.rt.board.ledger().member_set_stopped(r.key.member, true).unwrap(),
                |r| r.rt.board.ledger().member_set_stopped(r.key.member, false).unwrap(),
            ),
            (
                "handed over",
                |r| {
                    let ledger = r.rt.board.ledger();
                    stage_handoff(ledger, r.key.task.unwrap(), r.key.member, r.owner);
                },
                |r| discard_handoff(r.rt.board.ledger(), r.key.task.unwrap()),
            ),
            (
                "switching",
                |r| {
                    let switch = cf_ledger::Switch {
                        harness: "mock".into(),
                        model: None,
                        effort: None,
                        model_name: None,
                        asked_at_ms: 1,

                        skip_history: false,
                    };
                    r.rt.board.ledger().switch_set(r.key.member, &switch).unwrap();
                },
                |r| r.rt.board.ledger().switch_clear(r.key.member).unwrap(),
            ),
            (
                "a turn under way",
                |r| r.rt.board.ledger().turn_began(r.key.member, 1).unwrap(),
                |r| r.rt.board.ledger().turn_ended(r.key.member).unwrap(),
            ),
            (
                "a sibling's turn",
                |r| {
                    let (_, id) = sibling(r);
                    r.rt.board.ledger().turn_cut(r.key.member, 1, Some(id), text::CutBy::Host.code()).unwrap();
                },
                |r| r.rt.board.ledger().turn_ended(r.key.member).unwrap(),
            ),
            (
                "closing",
                |r| r.rt.closing.store(true, std::sync::atomic::Ordering::SeqCst),
                |r| r.rt.closing.store(false, std::sync::atomic::Ordering::SeqCst),
            ),
            (
                "an end awaited",
                |r| {
                    slot(r, |slot| {
                        slot.stop_guard =
                            Some(StopGuard { pane_id: "prior".into(), run_gen: 6, state: StopState::Ending });
                    });
                },
                |r| slot(r, |slot| slot.stop_guard = None),
            ),
            (
                "to start as new",
                |r| slot(r, |slot| slot.start_as_new = true),
                |r| slot(r, |slot| slot.start_as_new = false),
            ),
            (
                "to change at rest",
                |r| slot(r, |slot| slot.change_at_rest = true),
                |r| slot(r, |slot| slot.change_at_rest = false),
            ),
            ("asking", |r| r.status(Blocked), |r| r.status(Idle)),
        ];

        /// With anything else in the way too, the end of the rest is nothing to wake for, and does
        /// nothing. Once that is let go, the rest is found again, and its end lets the attempt go.
        #[tokio::test]
        async fn only_a_rest_alone_wakes_for_a_first_attempt() {
            for owes in Owes::ALL {
                for (name, hold, let_go) in HOLDS {
                    let case = format!("{owes:?}, {name}");
                    let r = owes.run();
                    let before = (r.first(), r.actions());
                    rests(&r, REST);
                    hold(&r);
                    assert_eq!(look(&r), None, "{case}: held by both");
                    r.clock.advance(REST);
                    assert_eq!(look(&r), None, "{case}: the rest is over");
                    assert_eq!((r.first(), r.actions()), before, "{case}");
                    let until = rests(&r, REST);
                    let_go(&r);
                    assert_eq!(look(&r), Some(until), "{case}: let go");
                    assert_eq!((r.first(), r.actions()), before, "{case}");
                    r.clock.advance(REST);
                    assert_eq!(look(&r), None, "{case}: acted");
                    owes.assert_done(&r, LATER..=LATER);
                }
            }
        }

        /// What is no longer owed, or was never held by the rest, is not waited for.
        #[tokio::test]
        async fn a_rest_wakes_for_nothing_that_is_not_owed() {
            // Already submitted: its 180 s run through the rest, and its one attempt is spent.
            let r = Run::worker();
            r.submitted();
            let before = (r.first(), r.telling(), r.actions());
            rests(&r, REST);
            assert_eq!(look(&r), None);
            assert_eq!(r.live(|live| live.link_deadline()), Some(UptimeMs(181_300)));
            r.clock.advance(REST);
            assert_eq!(look(&r), None);
            assert_eq!((r.first(), r.telling(), r.actions()), before);
            r.rt.links_due(UptimeMs(181_300));
            assert_eq!(r.state(), LinkState::Unverified);
            rests(&r, REST);
            assert_eq!((look(&r), r.actions()), (None, before.2));

            // Its link proven before any attempt: no rest holds an ordinary line, as ever.
            let r = Run::worker();
            r.ready();
            rests(&r, REST);
            assert_eq!(look(&r), None);
            assert_eq!((r.first(), r.actions().len()), (NotNeeded, 1));

            // Nothing to read.
            let r = Run::new(MemberRole::Worker);
            rests(&r, REST);
            assert_eq!((look(&r), r.first()), (None, Unused));

            // No longer this run's to send: its pass revoked, or its task another's.
            for owes in [Owes::Line, Owes::Enter, Owes::Run] {
                for revoked in [true, false] {
                    let r = owes.run();
                    let writes = r.actions();
                    let until = rests(&r, REST);
                    assert_eq!(look(&r), Some(until), "{owes:?}");
                    let ledger = r.rt.board.ledger();
                    if revoked {
                        ledger.run_grant_revoke_token(r.grant, 2).unwrap();
                    } else {
                        ledger.task_set_assignee(r.key.task.unwrap(), Some(r.owner), 4).unwrap();
                    }
                    r.clock.advance(REST);
                    assert_eq!((look(&r), r.actions()), (None, writes), "{owes:?}, revoked: {revoked}");
                    assert_eq!(r.first(), if owes == Owes::Enter { Cancelled } else { Unused });
                }
            }
        }

        /// Its link lost while it rests: nothing goes as the rest ends. Proven again, the rest, if
        /// there is one, is what holds the line's Enter once more. A first line not yet typed is
        /// then an ordinary one.
        #[tokio::test]
        async fn a_link_lost_during_the_rest_holds_its_first_attempt() {
            for typed in [false, true] {
                let r = Run::worker();
                let proven = typed.then(|| {
                    r.line();
                    r.ready()
                });
                let until = rests(&r, REST);
                assert_eq!(look(&r), Some(until), "typed: {typed}");
                let before = (r.first(), r.telling(), r.actions());
                match &proven {
                    Some(link) => {
                        r.close(link);
                    }
                    None => r.fault(),
                }
                assert!(matches!(r.state(), LinkState::Lost(_)), "typed: {typed}");
                assert_eq!(look(&r), None, "typed: {typed}");
                r.clock.advance(REST);
                assert_eq!(look(&r), None, "typed: {typed}");
                assert_eq!((r.first(), r.telling(), r.actions()), before, "typed: {typed}");
                let until = rests(&r, REST);
                r.ready();
                if typed {
                    assert_eq!(look(&r), Some(until));
                    assert_eq!((r.first(), r.actions()), (before.0, before.2));
                    r.clock.advance(REST);
                    assert_eq!(look(&r), None);
                    Owes::EnterProven.assert_done(&r, LATER..=LATER);
                } else {
                    assert_eq!(look(&r), None);
                    assert_eq!((r.first(), r.actions().len()), (NotNeeded, 1));
                }
            }
        }

        /// The person at the prompt while its line waits for the end of the rest. Their own Enter
        /// submits it then and there, and the board sends none. Edited or cleared, it is given up.
        #[tokio::test]
        async fn the_persons_hand_decides_a_first_line_that_rests() {
            for keys in [b"\r".as_slice(), b"x", b"\x7f", b"\x15", b"\x03"] {
                let r = Owes::Enter.run();
                let until = rests(&r, REST);
                assert_eq!(look(&r), Some(until));
                r.keys(2_000, keys);
                let first = if keys == b"\r" { Submitted { at: UptimeMs(2_000) } } else { Cancelled };
                assert_eq!(r.first(), first, "{keys:?}");
                let proof_by = (keys == b"\r").then_some(UptimeMs(182_000));
                for _ in 0..2 {
                    assert_eq!(look(&r), None, "{keys:?}");
                    assert_eq!(r.live(|live| live.link_deadline()), proof_by, "{keys:?}");
                    assert_eq!((r.first(), r.actions().len()), (first, 1), "{keys:?}");
                    r.clock.advance(REST);
                }
            }
            // A draft where no line went in yet: cleared, and left alone long enough, the rest is all
            // that holds it again.
            let r = Owes::Line.run();
            let until = rests(&r, REST);
            assert_eq!(look(&r), Some(until));
            r.keys(LATER - 10_000, b"draft");
            assert_eq!(look(&r), None);
            r.keys(LATER - 9_999, b"\x15");
            assert_eq!(look(&r), None, "not left alone for long enough");
            assert_eq!(r.live(|live| live.telling.next_deadline_ms(LATER)), Some(LATER + 1));
            r.rt.step_at(r.key, || UptimeMs(LATER + 1));
            assert_eq!(r.rt.slots()[&r.key].rest_until, Some(until));
            assert!(r.actions().is_empty());
            r.clock.advance(REST);
            r.rt.step_at(r.key, || UptimeMs(LATER + 1));
            Owes::Line.assert_done(&r, ..);
        }

        /// Two terminals of the same member, each with a first attempt of its own: the end of the one
        /// rest lets each go, once.
        #[tokio::test]
        async fn a_rest_lets_each_terminal_of_its_member_go_once() {
            let r = Owes::Enter.run();
            let member = r.rt.board.ledger().member(r.key.member).unwrap().unwrap();
            let other = routed_task_on(&r.rt, &r.project, &member);
            let head = r.note(other, Party::Person, "theirs");
            Run::install(&r.rt, &r.project, other, r.role, "rg-other", 8);
            let writes = || {
                let slots = r.rt.slots();
                let link = slots[&other].live.as_ref().unwrap().link.as_ref().unwrap();
                link.writes.as_ref().unwrap().actions.iter().map(|(step, _)| step.clone()).collect::<Vec<_>>()
            };
            let until = rests(&r, REST);
            r.rt.deliver();
            for key in [r.key, other] {
                assert_eq!(r.rt.slots()[&key].rest_until, Some(until), "{key:?}");
            }
            wakes_in_about(&r, REST, "both rest");
            assert_eq!((r.actions().len(), writes()), (1, vec![]));
            r.clock.advance(REST);
            let from = r.rt.uptime_ms().as_u64();
            r.rt.deliver();
            Owes::Enter.assert_done(&r, from..=r.rt.uptime_ms().as_u64());
            assert_eq!(writes(), [Step::TypeLine { upto: head }]);
            r.rt.deliver();
            assert!(r.rt.slots().values().all(|slot| slot.rest_until.is_none()));
            assert_eq!((r.actions().len(), writes().len()), (2, 1));
        }
    }

    /// CID-07: first-line rule on a Codex command-door pane (`!had_person_input`, no standing
    /// reminder), `Outcome::NotStarted` vs `Exit(false)`/`TimedOut`, and stale/foreign callback
    /// rejection (`CID-M13`).
    #[tokio::test]
    async fn cid07_first_line_guard_and_dispatch_outcome_rules() {
        use cf_engine::telling::PERSON_QUIET_MS;
        use cf_engine::Outcome;

        // 1. Fresh untouched Codex pane with no proof types its first line once, then Enter.
        let r = Run::worker();
        r.unproven_command(30_000);
        let head = r.unread()[0];
        r.step(1_000);
        r.step(1_300);
        assert_eq!(r.actions(), [Step::TypeLine { upto: head }, Step::PressEnter]);

        // 2. After a single person key (even arrow key with no draft), no line or Enter is typed: nothing
        // went on there, and it is started again on the line, its board link up or not.
        let r = Run::worker();
        r.unproven_command(30_000);
        r.keys(1_000, b"\x1b[B");
        r.step(1_000 + PERSON_QUIET_MS - 1);
        assert!(r.actions().is_empty(), "CID-I1: no key typed after person's first key");
        assert_eq!(r.telling().held(1_000 + PERSON_QUIET_MS + 1, Some(head)), Some(Hold::ThreadUnconfirmed));
        r.step(1_000 + PERSON_QUIET_MS + 1);
        assert!(r.rt.slots()[&r.key].live.is_none(), "taken, to be started again");

        // 3. Standing reminder row in ledger blocks first-line TypeLine even before any person key.
        let r = Run::worker();
        r.unproven_command(30_000);
        assert_eq!(
            r.rt.board
                .ledger()
                .reminder_set(&cf_ledger::Reminder {
                    member_id: r.key.member,
                    task_id: r.key.task,
                    head: r.unread()[0],
                    run_gen: 1,
                    thread: "prior".into(),
                    sent_at_ms: 100,
                })
                .unwrap(),
            cf_ledger::ReminderSet::Written
        );
        r.step(1_000);
        assert!(r.actions().is_empty(), "standing reminder must block first-line TypeLine");
        assert_eq!(r.telling().held(1_000, Some(r.unread()[0])), Some(Hold::ReminderUnresolved));

        // 4. Foreign token / wrong pane / wrong run_gen callbacks touch nothing; real NotStarted
        // removes the ledger row and holds DoorFailed until the next event (never by timer).
        let r = Run::worker();
        let conn = r.ready();
        r.unproven_command(30_000);
        r.live(|live| {
            live.proof_conn = Some(conn.1.id);
            assert!(live.telling.thread_proved("current", cf_engine::Proof::Call));
        });
        let sel = r.live(|live| live.telling.selection());
        let head = r.unread()[0];
        r.step(1_000);
        assert_eq!(r.actions(), [Step::Run { session: "current".into(), upto: head, selection: sel }]);
        assert!(r.rt.board.ledger().reminder_of(r.key.member, r.key.task).unwrap().is_some());
        let (run_gen, token) = r.live(|live| {
            let d = live.dispatch.as_ref().unwrap();
            (d.run_gen, d.token)
        });
        // Foreign token, wrong pane id, wrong run_gen each leave dispatch and ledger row untouched.
        r.rt.command_ended(r.key, &r.pane, run_gen, token + 99, Outcome::NotStarted, None);
        r.rt.command_ended(r.key, "other-pane", run_gen, token, Outcome::NotStarted, None);
        r.rt.command_ended(r.key, &r.pane, Some(999), token, Outcome::NotStarted, None);
        assert!(r.live(|live| live.command_running()));
        assert!(r.rt.board.ledger().reminder_of(r.key.member, r.key.task).unwrap().is_some());

        // Real Outcome::NotStarted clears dispatch + ledger row and holds DoorFailed with no timer.
        r.rt.command_ended(r.key, &r.pane, run_gen, token, Outcome::NotStarted, None);
        assert!(!r.live(|live| live.command_running()));
        assert_eq!(r.rt.board.ledger().reminder_of(r.key.member, r.key.task).unwrap(), None);
        assert_eq!(r.telling().held(2_000, Some(head)), Some(Hold::DoorFailed));
        assert_eq!(r.telling().next_deadline_ms(2_000), None);
        r.step(86_400_000);
        assert_eq!(r.actions().len(), 1, "DoorFailed must never retry by timer");
        // Next event (more_arrived) retries natively.
        r.live(|live| live.telling.more_arrived());
        r.step(86_400_100);
        assert_eq!(r.actions().len(), 2);
        // Exit(false) keeps the row and holds ReminderUnresolved after taken_within_ms.
        r.command_ended(Outcome::Exit(false));
        assert!(r.rt.board.ledger().reminder_of(r.key.member, r.key.task).unwrap().is_some());
        let after_wait = r.telling().next_deadline_ms(0).unwrap();
        r.step(after_wait);
        assert_eq!(r.actions().len(), 2, "Exit(false) must never fall back to typing");
        assert_eq!(r.telling().held(after_wait, Some(head)), Some(Hold::ReminderUnresolved));
    }

    /// Codex may take minutes to begin its first turn, and keeps the line meanwhile. Its terminal is left
    /// to, whoever pressed Enter on that line, and is started again only as that while is over.
    #[tokio::test]
    async fn a_slow_first_turn_is_waited_for_whoever_entered_its_line() {
        const CLICK: &[u8] = b"\x1b[<0;3;3M\x1b[<0;3;3m";
        const WITHIN: u64 = 180_000;
        let typed = |ready: bool| {
            let r = Run::worker();
            if ready {
                r.ready();
            }
            r.unproven_command(30_000);
            r.live(|live| live.telling = live.telling.clone().with_first_turn_within_ms(WITHIN));
            r.step(1_000);
            r
        };
        for by_the_person in [true, false] {
            let r = typed(true);
            let head = r.unread()[0];
            let (entered, writes) = if by_the_person {
                r.keys(1_100, b"\r");
                (1_100, vec![Step::TypeLine { upto: head }])
            } else {
                r.step(1_300);
                r.keys(1_400, CLICK);
                (1_300, vec![Step::TypeLine { upto: head }, Step::PressEnter])
            };
            let until = entered + WITHIN;
            for at in [5_400, 11_500, 20_000, 67_000, until - 1] {
                r.step(at);
                assert!(r.rt.slots()[&r.key].live.is_some(), "by the person: {by_the_person}, ended at {at}");
                assert_eq!(r.actions(), writes, "by the person: {by_the_person}, at {at}");
            }
            assert_eq!(r.telling().next_deadline_ms(20_000), Some(until));
            r.step(until);
            assert!(r.rt.slots()[&r.key].live.is_none(), "by the person: {by_the_person}, taken to be started again");
        }

        // Its board link never came up either: that is said of it from then on, and not that it starts.
        for by_the_person in [true, false] {
            let r = typed(false);
            if by_the_person {
                r.keys(1_100, b"\r");
            } else {
                r.step(1_300);
                r.keys(1_400, CLICK);
            }
            let head = r.unread()[0];
            for (at, held, shown) in [
                (20_000, Some(Hold::Starting), cf_proto::BoardLinkState::Connecting),
                (1_300 + WITHIN, None, cf_proto::BoardLinkState::Unverified),
                (400_000, None, cf_proto::BoardLinkState::Unverified),
            ] {
                r.rt.links_due(UptimeMs(at));
                r.step(at);
                let said = (r.telling().held(at, Some(head)), r.shown());
                assert_eq!(said, (held, Some(shown)), "by the person: {by_the_person}, at {at}");
            }
        }
    }

    /// `step_at` skips the delivery pass rather than latching `ReminderUnresolved` if reading the
    /// `reminders` table fails.
    #[tokio::test]
    async fn cid07_step_at_skips_pass_without_latching_reminder_on_ledger_read_error() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, db) = file_runtime(tmp.path());
        let project = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "mock", None);
        let key = PaneKey::own(chief.id);
        let head = rt
            .board
            .ledger()
            .message_add(
                &cf_ledger::NewMessage {
                    project_id: project.id,
                    to: Party::Member(chief.id),
                    from: Party::Person,
                    task_id: None,
                    kind: cf_proto::MessageKind::Note,
                    body: "hello",
                    reply_to: None,
                    subject_member_id: None,
                },
                1,
            )
            .unwrap()
            .id;
        let door = DeliveryDoor::Command {
            program: "synthetic".into(),
            args: vec!["{session}".into(), "{line}".into()],
            enter_after_ms: 300,
            taken_within_ms: 30_000,
        };
        let mut telling = Telling::new(way_of(&door), 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        let mut live = dummy_live_pane("p-err", "rg-err", telling);
        live.door = door;
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });

        rusqlite::Connection::open(&db).unwrap().execute_batch("DROP TABLE reminders;").unwrap();

        rt.step_at(key, || UptimeMs(1_000));
        let slots = rt.slots();
        let live = slots[&key].live.as_ref().unwrap();
        assert!(!live.telling.reminder(), "ledger read error must not latch reminder_unresolved");
        assert_eq!(live.telling.told(), (None, 0), "ledger read error must skip delivery pass");
        assert_eq!(live.telling.held(1_000, Some(head)), None);
    }

    /// `.specs/codex-inbox-delivery`, the matrix's rows for one Codex terminal. The ledger, the
    /// board link, the pane and its input gate are real. The proof of its conversation is put in,
    /// and so is each command's outcome (`cid_m16` excepted, whose program fails to start for
    /// real): no `codex` runs. What the board did is [`Codex::did`]: the bytes it typed and the
    /// commands it ran. `cid07_first_line_guard_and_dispatch_outcome_rules` has more of CID-M06,
    /// CID-M13 and CID-M16.
    mod cid_matrix {
        use super::*;
        use cf_engine::telling::{PERSON_QUIET_MS, TYPED_GRACE_MS};
        use cf_engine::Outcome;

        const PASTED_PATH: &[u8] = b"\x1b[200~/Users/a/shot.png\x1b[201~";
        const DELETE: &[u8] = b"\x7f";
        const TAKEN_WITHIN_MS: u64 = 30_000;
        /// After whatever the harness reported in a test, which is timed by the host's own uptime.
        const LATER: u64 = 1_000_000;
        const DAY: u64 = 86_400_000;

        /// A terminal the person has typed in, idle in a conversation proven since: the board may
        /// only run the harness's command there.
        struct Codex {
            r: Run,
            conn: Connection,
        }

        impl Codex {
            fn proven(r: Run) -> Self {
                let conn = r.ready();
                r.unproven_command(TAKEN_WITHIN_MS);
                r.keys(0, b"\x1b[B");
                r.prove();
                Self { r, conn }
            }

            /// The bytes the board typed, and the message each command it ran told of.
            fn did(&self) -> (String, Vec<i64>) {
                let (mut typed, mut ran) = (String::new(), Vec::new());
                for step in self.r.actions() {
                    match step {
                        Step::TypeLine { .. } => typed.push_str(text::POINTER_MCP),
                        Step::PressEnter => typed.push('\r'),
                        Step::Run { session, upto, .. } => {
                            assert_eq!(session, "current");
                            ran.push(upto);
                        }
                        step @ (Step::HandIn { .. } | Step::StartAgain { .. } | Step::Nothing) => panic!("{step:?}"),
                    }
                }
                (typed, ran)
            }

            /// The board has typed nothing at all, and run its command for `told` alone.
            #[track_caller]
            fn only_ran(&self, told: &[i64]) {
                assert_eq!(self.did(), (String::new(), told.to_vec()));
            }

            /// Why the next message waits, once a whole pass at `at` is over.
            fn held(&self, at: u64) -> Option<Hold> {
                self.r.pass(at);
                self.r.telling().held(at, self.r.rt.next_unread(self.r.key))
            }

            /// The message the reminder that stands told of.
            fn reminder(&self) -> Option<i64> {
                let key = self.r.key;
                self.r.rt.board.ledger().reminder_of(key.member, key.task).unwrap().map(|reminder| reminder.head)
            }

            fn turn_without_a_read(&self) {
                self.r.status(Working);
                let end = self.r.done();
                self.r.callback(end, None);
            }

            /// Reminds at `at` of the head, has a turn read it and ends the turn. Gives what was read.
            fn brought(&self, at: u64, op: &str) -> Vec<cf_proto::board::MessageView> {
                let (_, before) = self.did();
                let head = self.r.rt.next_unread(self.r.key).unwrap();
                let told = [before, vec![head]].concat();
                let nothing_more = |at| {
                    self.r.pass(at);
                    self.only_ran(&told);
                };
                self.r.pass(at);
                self.only_ran(&told);
                assert_eq!(self.reminder(), Some(head));
                self.r.command_ended(Outcome::Exit(true));
                // Within the wait for its turn, which began by the host's own uptime.
                nothing_more(self.r.rt.uptime_ms().as_u64());
                self.r.status(Working);
                nothing_more(at + 1);
                let reply = self.r.call(&self.conn.0, op, BoardCall::Inbox).unwrap();
                let BoardReply::Inbox { messages, again: false, .. } = reply else { panic!("{reply:?}") };
                assert_eq!(self.reminder(), None, "the read is the receipt");
                nothing_more(at + 1);
                let end = self.r.done();
                self.r.callback(end, None);
                messages
            }
        }

        #[tokio::test]
        async fn cid_m01_a_pasted_path_two_deletions_may_have_emptied_is_told_of_once_after_enter() {
            let c = Codex::proven(Run::worker());
            let head = c.r.unread()[0];
            for (at, keys) in [(1_000, PASTED_PATH), (1_100, DELETE), (1_200, DELETE)] {
                c.r.keys(at, keys);
            }
            for at in [1_200, 1_200 + PERSON_QUIET_MS, LATER, DAY] {
                assert_eq!(c.held(at), Some(Hold::DraftUnsure));
                c.only_ran(&[]);
            }
            c.r.keys(DAY, b"\r");
            assert_eq!(c.held(DAY + PERSON_QUIET_MS - 1), Some(Hold::PersonAtIt), "no ScreenOpen");
            c.only_ran(&[]);
            assert_eq!(c.reminder(), None);
            c.r.pass(DAY + PERSON_QUIET_MS);
            c.only_ran(&[head]);
            assert_eq!(c.reminder(), Some(head));
            c.r.command_ended(Outcome::Exit(true));
            c.r.pass(2 * DAY);
            c.only_ran(&[head]);
        }

        #[tokio::test]
        async fn cid_m02_an_image_one_deletion_left_is_told_of_only_after_the_turn_it_is_sent_in() {
            let c = Codex::proven(Run::worker());
            let head = c.r.unread()[0];
            c.r.keys(1_000, PASTED_PATH);
            c.r.keys(1_100, DELETE);
            for at in [1_100 + PERSON_QUIET_MS, DAY] {
                assert_eq!(c.held(at), Some(Hold::DraftUnsure));
                c.only_ran(&[]);
            }
            c.r.keys(DAY, b"\r");
            c.r.status(Working);
            assert_eq!(c.held(DAY + PERSON_QUIET_MS), Some(Hold::Working));
            c.only_ran(&[]);
            assert_eq!(c.reminder(), None);
            let end = c.r.done();
            c.r.callback(end, None);
            c.r.pass(DAY + PERSON_QUIET_MS);
            c.only_ran(&[head]);
        }

        #[tokio::test]
        async fn cid_m03_a_typed_draft_is_left_as_it_is_for_hours() {
            let c = Codex::proven(Run::worker());
            let head = c.r.unread()[0];
            for (at, key) in (1_000..).step_by(200).zip(b"fix the build".chunks(1)) {
                c.r.keys(at, key);
            }
            c.r.pass(LATER);
            let draft = c.r.telling();
            for hours in 1..=9 {
                assert_eq!(c.held(LATER + hours * 3_600_000), Some(Hold::UnsentInput));
                c.only_ran(&[]);
                assert_eq!(c.r.telling(), draft, "the draft as tracked");
            }
            assert_eq!(c.reminder(), None);
            c.r.keys(DAY, b"\r");
            c.turn_without_a_read();
            c.r.pass(DAY + PERSON_QUIET_MS);
            c.only_ran(&[head]);
        }

        #[tokio::test]
        async fn cid_m04_the_person_typing_is_never_crossed_and_a_key_under_the_gate_wins() {
            let c = Codex::proven(Run::worker());
            let (r, head) = (&c.r, c.r.unread()[0]);
            let mut last = 0;
            for key in 1..=6 {
                last = LATER + key * (PERSON_QUIET_MS - 1);
                r.keys(last, b"\x1b[C");
                for at in [last, last + PERSON_QUIET_MS - 1] {
                    assert_eq!(c.held(at), Some(Hold::PersonAtIt));
                    c.only_ran(&[]);
                }
            }
            // Due, with the person's write in the gate: the pass goes by, and finds the key after it.
            let due = last + PERSON_QUIET_MS;
            let gate = r.rt.input_owner.gate(&r.pane);
            let write = gate.lock().unwrap();
            r.step(due);
            c.only_ran(&[]);
            drop(write);
            r.keys(due, b"\x1b[C");
            assert_eq!(c.held(due), Some(Hold::PersonAtIt));
            c.only_ran(&[]);
            assert_eq!(c.reminder(), None);
            // The board looks and reserves in one hold of it, so that no key comes between the two.
            r.rt.step_at(r.key, || {
                assert!(gate.try_lock().is_err());
                UptimeMs(due + PERSON_QUIET_MS)
            });
            c.only_ran(&[head]);
        }

        #[tokio::test]
        async fn cid_m06_a_first_line_is_typed_once_and_never_entered_after_a_key() {
            for entered in [false, true] {
                let r = Run::worker();
                let conn = r.ready();
                r.unproven_command(TAKEN_WITHIN_MS);
                let c = Codex { r, conn };
                c.r.pass(1_000);
                let mut typed = text::POINTER_MCP.to_owned();
                assert_eq!(c.did(), (typed.clone(), vec![]));
                if entered {
                    c.r.pass(1_300);
                    typed.push('\r');
                }
                c.r.keys(1_300, b"\x1b[C");
                // Left alone for longer, it is started again on the line (`first_report`, `T-3533`).
                for at in [1_301, 1_300 + TYPED_GRACE_MS, 1_299 + PERSON_QUIET_MS] {
                    c.r.pass(at);
                    assert_eq!(c.did(), (typed.clone(), vec![]), "entered {entered}, at {at}");
                }
                assert_eq!(c.reminder(), None);
            }
        }

        /// Scenario A (host): a Codex pane's typed first line starts a turn that ends without
        /// reading (no `reminders` row). The pane holds as `Hold::ReminderUnresolved`, sends
        /// nothing more, and notifies the owner once with `GaveUp::Unconfirmed`.
        #[tokio::test]
        async fn cid_m06_typed_first_line_turn_unread_holds_unresolved_and_notifies_owner() {
            let r = Run::worker();
            let _conn = r.ready();
            r.unproven_command(TAKEN_WITHIN_MS);
            let c = Codex { r, conn: _conn };
            let head = c.r.unread()[0];
            let typed = format!("{}\r", text::POINTER_MCP);

            c.r.pass(1_000);
            c.r.pass(1_300);
            assert_eq!(c.did(), (typed.clone(), vec![]));
            c.r.status(Working);
            assert_eq!(c.held(LATER), Some(Hold::Working));
            assert!(c.r.owner_inbox().is_empty());
            let end = c.r.done();
            c.r.callback(end, None);

            assert_eq!(c.reminder(), None, "typed first line writes no reminders row");
            assert_eq!(c.r.telling().told(), (Some(head), 0));
            for at in [LATER + 1, LATER + TAKEN_WITHIN_MS, LATER + DAY] {
                assert_eq!(c.held(at), Some(Hold::ReminderUnresolved));
                assert_eq!(c.did(), (typed.clone(), vec![]));
                let notes = c.r.owner_inbox();
                assert_eq!(notes.len(), 1, "{notes:?}");
                assert!(notes[0].body.contains(Hold::ReminderUnresolved.reason()), "{}", notes[0].body);
                assert_eq!(c.r.rt.slots()[&c.r.key].told_kind, Some(GaveUp::Unconfirmed));
            }
        }

        /// Scenario B (host): after the typed first line is touched and retired untaken
        /// (`LineInPrompt` or `Entered`), the person's own turn proving the conversation lets the
        /// waiting message deliver natively via `Step::Run` with zero further typing.
        #[tokio::test]
        async fn cid_m06_retired_untaken_first_line_delivers_natively_after_persons_turn_proves_thread() {
            for entered in [false, true] {
                let r = Run::worker();
                let conn = r.ready();
                r.unproven_command(TAKEN_WITHIN_MS);
                let c = Codex { r, conn };
                let head = c.r.unread()[0];

                c.r.pass(1_000);
                let mut typed = text::POINTER_MCP.to_owned();
                if entered {
                    c.r.pass(1_300);
                    typed.push('\r');
                }
                c.r.keys(1_300, if entered { b"\x1b[C" } else { b"\x15" });
                let retire_at = if entered { 1_300 + TYPED_GRACE_MS } else { 1_301 };
                c.r.pass(retire_at);
                assert_eq!(c.did(), (typed.clone(), vec![]), "entered {entered}");
                assert_eq!(c.reminder(), None, "entered {entered}");

                // Person clears/runs their own turn, in which the conversation is proven.
                c.r.keys(LATER, b"my own turn");
                c.r.keys(LATER + 10, b"\r");
                c.turn_without_a_read();
                c.r.live(|live| assert!(live.telling.thread_proved("current", cf_engine::Proof::Call)));

                c.r.pass(LATER + 10 + PERSON_QUIET_MS);
                assert_eq!(c.did(), (typed, vec![head]), "entered {entered}: native Step::Run must deliver");
                assert_eq!(c.reminder(), Some(head), "entered {entered}");
            }
        }

        #[tokio::test]
        async fn cid_m07_the_persons_line_goes_ahead_alone_and_four_team_notes_come_together() {
            let c = Codex::proven(Run::new(MemberRole::Worker));
            let r = &c.r;
            let sent = |from, body| (r.note(r.key, from, body), body);
            let mut queue = vec![sent(Party::Member(r.owner), "m1")];
            for (name, body) in [("counsel2", "m2"), ("counsel3", "m3"), ("counsel4", "m4")] {
                let counsel = member_on(&r.rt, &r.project, name, MemberRole::Counsel, "mock", None);
                queue.push(sent(Party::Member(counsel.id), body));
            }
            // The person's goes ahead of what the team wrote before it.
            queue.insert(0, sent(Party::Person, "m5"));
            assert_eq!(r.unread().len(), 5);

            let (mut froms, mut left) = (HashSet::new(), Vec::new());
            for (turn, together) in (0..).zip([&queue[..1], &queue[1..]]) {
                let read = c.brought(LATER + turn * DAY, &format!("read {turn}"));
                assert_eq!(read.len(), together.len());
                for (message, (id, body)) in read.iter().zip(together) {
                    assert_eq!((&message.id, message.body.as_str()), (&cf_proto::board::message_label(*id), *body));
                    assert!(froms.insert(message.from.clone()), "{}", message.from);
                }
                left.push(queue.iter().filter(|(id, _)| r.unread().contains(id)).count());
            }
            assert_eq!(left, [4, 0]);
            c.only_ran(&[queue[0].0, queue[1].0]);
            assert!(r.owner_inbox().is_empty(), "{:?}", r.owner_inbox());
        }

        /// What a coordinator is brought together (`T-415`) takes one reminder and one turn.
        #[tokio::test]
        async fn cid_m07_a_coordinator_is_told_three_times_of_five_brought_two_two_and_one() {
            let c = Codex::proven(Run::new(MemberRole::Chief));
            let r = &c.r;
            let unread = || r.rt.board.waiting_for(r.key.member, None).unwrap();
            let mut ids = Vec::new();
            for name in ["w1", "w2"] {
                let worker = member_on(&r.rt, &r.project, name, MemberRole::Worker, "mock", None);
                let about = routed_task_on(&r.rt, &r.project, &worker).task;
                for kind in [MessageKind::Note, MessageKind::Result] {
                    ids.push(add(r, Party::Member(worker.id), about, kind, name));
                }
            }
            ids.push(add(r, Party::Member(r.owner), None, MessageKind::Note, "last"));
            assert_eq!(unread(), 5);

            let mut left = vec![];
            for (turn, together) in (0..).zip([&ids[..2], &ids[2..4], &ids[4..]]) {
                let read = c.brought(LATER + turn * DAY, &format!("read {turn}"));
                let labels: Vec<_> = together.iter().map(|id| cf_proto::board::message_label(*id)).collect();
                assert_eq!(read.iter().map(|message| message.id.clone()).collect::<Vec<_>>(), labels);
                left.push(unread());
            }
            assert_eq!(left, [3, 1, 0]);
            r.pass(LATER + 9 * DAY);
            c.only_ran(&[ids[0], ids[2], ids[4]]);
        }

        fn add(r: &Run, from: Party, task_id: Option<i64>, kind: MessageKind, body: &str) -> i64 {
            let message = cf_ledger::NewMessage {
                project_id: r.project.id,
                to: Party::Member(r.key.member),
                from,
                task_id,
                kind,
                body,
                reply_to: None,
                subject_member_id: None,
            };
            r.rt.board.ledger().message_add(&message, 1).unwrap().id
        }

        /// CID-M09 to CID-M11: a command that ran, or may have, is waited for once. From then on
        /// nothing but a read has the board do anything more.
        fn waits_once_then_holds(outcome: Outcome) {
            let c = Codex::proven(Run::worker());
            let (r, head) = (&c.r, c.r.unread()[0]);
            r.pass(LATER);
            c.only_ran(&[head]);
            r.command_ended(outcome);
            let until = r.telling().next_deadline_ms(PERSON_QUIET_MS).unwrap();
            assert!(until >= TAKEN_WITHIN_MS);
            assert_eq!(c.held(until - 1), None);
            let unresolved = |at| {
                assert_eq!(c.held(at), Some(Hold::ReminderUnresolved));
                c.only_ran(&[head]);
                assert_eq!(c.reminder(), Some(head));
            };
            unresolved(until);
            r.queue("another");
            unresolved(LATER + 1);
            r.keys(LATER + 2, b"\x1b[C");
            unresolved(LATER + 2 + PERSON_QUIET_MS);
            c.turn_without_a_read();
            unresolved(LATER + 3 + PERSON_QUIET_MS);
            unresolved(LATER + DAY);
            // The way out, and the only one here.
            r.status(Working);
            r.read(&c.conn.0, "read", false);
            let next = r.unread()[0];
            let end = r.done();
            r.callback(end, None);
            r.pass(LATER + 2 * DAY);
            c.only_ran(&[head, next]);
        }

        #[tokio::test]
        async fn cid_m09_a_command_stopped_at_its_limit_is_never_run_again() {
            waits_once_then_holds(Outcome::TimedOut);
        }

        #[tokio::test]
        async fn cid_m10_a_command_that_failed_is_never_run_again_nor_typed() {
            waits_once_then_holds(Outcome::Exit(false));
        }

        #[tokio::test]
        async fn cid_m11_a_command_taken_that_began_no_turn_is_never_run_again() {
            waits_once_then_holds(Outcome::Exit(true));
        }

        #[tokio::test]
        async fn cid_m12_a_turn_that_read_nothing_leaves_one_reminder_and_one_note() {
            let c = Codex::proven(Run::worker());
            let (r, head) = (&c.r, c.r.unread()[0]);
            // The host's own whole pass, by its own uptime.
            r.rt.deliver();
            c.only_ran(&[head]);
            assert_eq!(r.telling().held(LATER, Some(head)), None, "its command still runs");
            assert!(r.owner_inbox().is_empty());
            r.command_ended(Outcome::Exit(true));
            r.status(Working);
            assert_eq!(c.held(LATER + 1), Some(Hold::Working));
            assert!(r.owner_inbox().is_empty());
            let end = r.done();
            r.callback(end, None);
            for at in [LATER + 2, LATER + TAKEN_WITHIN_MS, LATER + DAY] {
                assert_eq!(c.held(at), Some(Hold::ReminderUnresolved));
                c.only_ran(&[head]);
                assert_eq!(c.reminder(), Some(head));
                let notes = r.owner_inbox();
                assert_eq!(notes.len(), 1, "{notes:?}");
                assert!(notes[0].body.contains(Hold::ReminderUnresolved.reason()), "{}", notes[0].body);
                assert_eq!(r.rt.slots()[&r.key].told_kind, Some(GaveUp::Unconfirmed));
            }
        }

        #[tokio::test]
        async fn cid_m13_a_callback_of_a_replaced_pane_or_a_foreign_token_changes_nothing() {
            for outcome in [Outcome::NotStarted, Outcome::Exit(true), Outcome::Exit(false), Outcome::TimedOut] {
                let c = Codex::proven(Run::worker());
                let (r, head) = (&c.r, c.r.unread()[0]);
                r.pass(LATER);
                c.only_ran(&[head]);
                let (run_gen, token) = r.live(|live| {
                    let dispatch = live.dispatch.as_ref().unwrap();
                    (dispatch.run_gen, dispatch.token)
                });
                let untouched = |pane: &str, token, told: &[i64]| {
                    let before = (r.telling(), r.live(|live| live.command_running()));
                    r.rt.command_ended(r.key, pane, run_gen, token, outcome, None);
                    assert_eq!((r.telling(), r.live(|live| live.command_running())), before, "{outcome:?}");
                    assert_eq!(c.reminder(), Some(head), "{outcome:?}");
                    r.step(LATER + DAY);
                    c.only_ran(told);
                };
                untouched(&r.pane, token + 1, &[head]);
                // The same terminal's next run, with nothing recorded in it yet.
                Run::install(&r.rt, &r.project, r.key, r.role, "rg-next", 8);
                r.unproven_command(TAKEN_WITHIN_MS);
                untouched(&r.pane, token, &[]);
            }
        }

        /// The host's own start of the command, on its thread, with a program that is not there and
        /// one the system will not run.
        #[tokio::test]
        async fn cid_m16_a_command_that_cannot_start_is_tried_again_on_the_next_message_alone() {
            for installed in [false, true] {
                let c = Codex::proven(Run::worker());
                let (r, head) = (&c.r, c.r.unread()[0]);
                let mut wanted = "cf4-test-not-installed".to_owned();
                if installed {
                    let file = r._tmp.path().join("not-a-program");
                    std::fs::write(&file, "").unwrap();
                    wanted = file.to_str().unwrap().to_owned();
                }
                assert_eq!(find_program(&r.rt.cfg.env, &wanted).is_some(), installed);
                r.live(|live| {
                    let DeliveryDoor::Command { program, .. } = &mut live.door else { panic!("no command") };
                    *program = wanted;
                    live.link.as_mut().unwrap().writes = None;
                });
                let mut changes = r.rt.subscribe();
                r.pass(LATER);
                while r.live(|live| live.command_running()) {
                    tokio::time::timeout(teardown::PATIENCE, changes.recv()).await.expect("over by now").unwrap();
                }
                assert_eq!(c.reminder(), None);
                // Recorded again, and not run: only whether it is tried.
                r.live(|live| live.link.as_mut().unwrap().writes = Some(Default::default()));
                for at in [LATER + 1, LATER + TAKEN_WITHIN_MS, LATER + DAY] {
                    assert_eq!(c.held(at), Some(Hold::DoorFailed));
                    c.only_ran(&[]);
                }
                assert_eq!(r.telling().next_deadline_ms(LATER), None);
                r.note(r.key, Party::Member(r.owner), "next");
                r.pass(LATER + DAY);
                c.only_ran(&[head]);
                assert_eq!(c.reminder(), Some(head));
            }
        }

        /// The host's own start of the command: in the environment of the terminal, which has what the
        /// person's login shell alone sets, and not in the host process's own (`T-3533`).
        #[tokio::test]
        async fn a_message_is_handed_in_with_the_environment_of_its_terminal() {
            const CODEX_HOME: &str = "/set/in/the/login/shell/alone";
            let r = Run::in_env(MemberRole::Worker, vec![], &[("CODEX_HOME", CODEX_HOME)]);
            let head = r.queue("m1");
            let c = Codex::proven(r);
            let r = &c.r;
            let seen = r._tmp.path().join("seen");
            r.live(|live| {
                let DeliveryDoor::Command { program, args, .. } = &mut live.door else { panic!("no command") };
                *program = "/bin/sh".into();
                *args = vec!["-c".into(), format!("/usr/bin/env > '{}'", seen.display())];
                live.link.as_mut().unwrap().writes = None;
            });
            let mut changes = r.rt.subscribe();
            r.pass(LATER);
            while r.live(|live| live.command_running()) {
                tokio::time::timeout(teardown::PATIENCE, changes.recv()).await.expect("over by now").unwrap();
            }
            assert_eq!(c.reminder(), Some(head));
            let seen = std::fs::read_to_string(seen).unwrap();
            let set = |name: &str| seen.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('='));
            assert_eq!(set("CODEX_HOME"), Some(CODEX_HOME));
            assert_eq!(set("HOME"), r.rt.cfg.env.text("HOME"));
        }

        #[tokio::test]
        async fn cid_m19_nothing_is_run_in_a_turn_a_question_or_before_it_settles_and_the_queue_keeps_its_order() {
            let c = Codex::proven(Run::new(MemberRole::Worker));
            let r = &c.r;
            let owner = Party::Member(r.owner);
            // Two notes of the team's, brought together and told of by the first.
            let mut order = vec![r.note(r.key, owner, "m1")];
            r.note(r.key, owner, "m2");
            for (state, hold) in [(Working, Hold::Working), (Blocked, Hold::Blocked)] {
                r.status(state);
                for at in [LATER, LATER + DAY] {
                    assert_eq!(c.held(at), Some(hold));
                    c.only_ran(&[]);
                }
            }
            // An answer goes ahead of the team's notes and behind the person's.
            order.insert(0, add(r, owner, r.key.task, MessageKind::Answer, "answer"));
            order.insert(0, r.note(r.key, Party::Person, "person"));
            assert_eq!(c.held(LATER + DAY), Some(Hold::Blocked));
            c.only_ran(&[]);
            let end = r.done();
            r.callback(end, None);

            // Settling, by a harness that goes on for a moment after it said it was done.
            let settle = 1_500;
            r.live(|live| {
                live.telling = Telling::new(way_of(&live.door), settle, 0);
                live.telling.status(0, Some(Working));
                live.telling.keys(0, b"\x1b[B");
                live.telling.status(LATER, Some(Idle));
            });
            r.prove();
            assert_eq!(c.held(LATER + settle - 1), Some(Hold::Settling));
            c.only_ran(&[]);
            assert_eq!(c.reminder(), None);
            for (turn, id) in (0..).zip(&order) {
                let read = c.brought(LATER + settle + turn * DAY, &format!("read {turn}"));
                assert_eq!(read[0].id, cf_proto::board::message_label(*id));
            }
            c.only_ran(&order);
        }

        #[tokio::test]
        async fn cid_m20_a_link_that_is_not_ready_is_the_only_hold() {
            let c = Codex::proven(Run::worker());
            let (r, head) = (&c.r, c.r.unread()[0]);
            r.close(&c.conn);
            for at in [LATER, LATER + DAY] {
                assert_eq!(c.held(at), None);
                c.only_ran(&[]);
                assert_eq!(c.reminder(), None);
            }
            let member = r.rt.board.ledger().member(r.key.member).unwrap().unwrap();
            let shown = r.rt.member_view(&member, Viewer::Person).unwrap().held.unwrap();
            assert!(shown.starts_with("board link lost"), "{shown}");
            // Back on a new connection, which has proven nothing yet.
            r.ready();
            assert_eq!(c.held(LATER + DAY), Some(Hold::ThreadUnconfirmed));
            c.only_ran(&[]);
            r.live(|live| assert!(live.telling.thread_proved("current", cf_engine::Proof::Call)));
            r.pass(LATER + DAY);
            c.only_ran(&[head]);
        }
    }
}

/// CID-09: `BoardRuntime::view` formats all four new holds with `; see: cf4 screen ...` for the
/// person and `; only the user can inspect the terminal` for another team member.
#[tokio::test]
async fn cid09_views_shows_see_terminal_guidance_for_all_four_new_holds() {
    use cf_engine::telling::PERSON_QUIET_MS;
    use cf_engine::{Outcome, Proof};

    let tmp = tempfile::tempdir().unwrap();
    let mut rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    Arc::get_mut(&mut rt).unwrap().began = Instant::now() - Duration::from_secs(60);
    let project = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "mock", None);
    let counsel = member_on(&rt, &project, "counsel", MemberRole::Counsel, "mock", None);
    let key = PaneKey::own(chief.id);
    rt.start_pane(&chief, key);
    let real_pane_id = rt.slots()[&key].live.as_ref().expect("started mock pane").pane_id.clone();
    rt.board
        .ledger()
        .message_add(
            &cf_ledger::NewMessage {
                project_id: project.id,
                to: Party::Member(chief.id),
                from: Party::Person,
                task_id: None,
                kind: cf_proto::MessageKind::Note,
                body: "hello",
                reply_to: None,
                subject_member_id: None,
            },
            1,
        )
        .unwrap();

    type Setup = fn(&mut Telling, u64);
    let cases: [(&str, Hold, Setup); 4] = [
        ("DraftUnsure", Hold::DraftUnsure, |t, now| {
            t.keys(now.saturating_sub(PERSON_QUIET_MS + 1_000), b"\x1b[200~/Users/a/shot.png\x1b[201~");
            t.keys(now.saturating_sub(PERSON_QUIET_MS + 500), b"\x7f");
            t.keys(now.saturating_sub(PERSON_QUIET_MS + 100), b"\x7f");
        }),
        ("ThreadUnconfirmed", Hold::ThreadUnconfirmed, |t, now| {
            t.keys(now.saturating_sub(PERSON_QUIET_MS + 1_000), b"\x1b[B");
        }),
        ("ReminderUnresolved", Hold::ReminderUnresolved, |t, _| {
            t.reminder_unresolved(true);
        }),
        ("DoorFailed", Hold::DoorFailed, |t, now| {
            assert!(t.thread_proved("thread-1", Proof::Call));
            let tok = t.command_started(1);
            assert!(!t.command_ended(now, tok, Outcome::NotStarted));
        }),
    ];

    for (name, hold, setup) in cases {
        let now = rt.uptime_ms().as_u64();
        let mut telling = Telling::new(Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 }, 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        setup(&mut telling, now);
        assert_eq!(telling.held(now, Some(1)), Some(hold), "{name}");
        let live = dummy_live_pane(&real_pane_id, "rg-chief", telling);
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });

        let person_view = rt.view(&project, &Caller::Person).unwrap();
        let person_held =
            person_view.members.iter().find(|m| m.name == "chief").and_then(|m| m.held.as_deref()).unwrap_or_default();
        assert!(
            person_held.contains(hold.reason()) && person_held.contains("; see: cf4 screen chief"),
            "{name} person held: {person_held:?}"
        );

        let member_view = rt.view(&project, &Caller::Member(counsel.clone())).unwrap();
        let member_held =
            member_view.members.iter().find(|m| m.name == "chief").and_then(|m| m.held.as_deref()).unwrap_or_default();
        assert!(
            member_held.contains(hold.reason_for_a_member())
                && member_held.contains("; only the user can inspect the terminal"),
            "{name} member held: {member_held:?}"
        );
    }
}
