//! Conversations: a new session (a Switch onto the same runs, with or without its hand-over), one
//! taken up after a task, a session's name heard again, and the launch folder an agy conversation
//! began in.

use super::*;

/// A Switch of the member's own: on what it runs on now, it is a new session on the same runs.
fn same_runs(name: &str, now: bool, skip_history: bool) -> BoardCall {
    BoardCall::MemberSwitch {
        name: name.to_owned(),
        harness: "mock".to_owned(),
        model: None,
        effort: None,
        read: None,
        now,
        skip_history,
    }
}

/// The hand-overs written to `member`, oldest first: whether each is withheld, and its body.
fn handovers_to(rt: &BoardRuntime, p: &cf_ledger::Project, member: i64) -> Vec<(Option<cf_proto::Withheld>, String)> {
    rt.board
        .ledger()
        .messages_of(p.id)
        .unwrap()
        .into_iter()
        .filter(|m| m.kind == cf_proto::MessageKind::Handover && m.to == cf_ledger::Party::Member(member))
        .map(|m| (m.withheld, m.body))
        .collect()
}

#[tokio::test]
async fn a2_04_a_switch_onto_the_same_runs_is_a_new_session_that_preserves_history() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));

    let start = BoardCall::ProjectStart {
        sessions: Vec::new(),
        dir: tmp.path().to_string_lossy().into_owned(),
        name: Some("p".into()),
        members: vec![spec("chief", MemberRole::Chief, "mock")],
        rules: None,
    };
    rt.handle(None, None, None, None, start).unwrap();
    let chief = rt.board.ledger().member_by_name(1, "chief").unwrap().unwrap();
    rt.board.ledger().conversation_set(chief.id, None, "mock", "sess-old", 1_000).unwrap();
    // Its terminal, started with its project, is at rest (idle seen, between turns, no command of
    // its harness's running): the new session is begun at once, as `switch_when_at_rest` would.
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&PaneKey::own(chief.id)).and_then(|slot| slot.live.as_mut()).unwrap();
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        live.telling = telling;
    }

    // A Switch onto the same harness/model/effort archives `sess-old` into
    // `earlier_conversations` and clears the active pointer (no same-runs refusal).
    let reply = rt.handle(None, Some("p"), None, None, same_runs("chief", false, false)).unwrap();
    assert!(
        matches!(reply, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::HandoverQueued), .. }),
        "{reply:?}"
    );
    assert!(rt.board.ledger().switches().unwrap().is_empty(), "done at once, at rest");
    assert_eq!(rt.board.ledger().conversation_of(chief.id, None).unwrap(), None);
    let earlier = rt.board.ledger().earlier_conversations(chief.id).unwrap();
    assert_eq!(earlier.len(), 1);
    assert_eq!(earlier[0].name.as_deref(), Some("sess-old"));
    assert_eq!(earlier[0].task_id, None);
    // It runs on what it ran on, and its new session is handed what is open.
    let switched = rt.board.ledger().member(chief.id).unwrap().unwrap();
    assert_eq!(
        (switched.harness.as_str(), switched.model.as_deref(), switched.effort.as_deref()),
        ("mock", None, None)
    );
    let p = rt.board.ledger().project(chief.project_id).unwrap().unwrap();
    let handovers = handovers_to(&rt, &p, chief.id);
    assert_eq!(handovers.len(), 1, "{handovers:?}");
    assert!(
        handovers[0].1.contains("The user started a new session for this project's Chief on mock."),
        "{handovers:?}"
    );
}

/// A fresh Switch (`skip_history`, `cf4 team switch --fresh`) of a standing pane cut in its turn:
/// its conversation is kept for its history and copied, an earlier hand-over nobody read is
/// replaced, and the message it read in the cut turn is brought again, as with a hand-over; but
/// no hand-over is written, and its terminal is started again at once on a new conversation,
/// idle, the cut turn's record used up by that start.
#[tokio::test]
async fn a_fresh_switch_writes_no_handover_and_starts_its_running_pane_again_at_once() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let ledger = rt.board.ledger();
    ledger.conversation_set(chief.id, None, "mock", "sess-old", 1_000).unwrap();
    let message = |kind, from, body| {
        ledger
            .message_add(
                &cf_ledger::NewMessage {
                    project_id: p.id,
                    to: cf_ledger::Party::Member(chief.id),
                    from,
                    task_id: None,
                    kind,
                    body,
                    reply_to: None,
                    // As a Switch writes one: about its member.
                    subject_member_id: (kind == cf_proto::MessageKind::Handover).then_some(chief.id),
                },
                2_000,
            )
            .unwrap()
    };
    // A hand-over an earlier Switch wrote, never read; and the person's message, read in the
    // turn under way.
    let earlier_handover = message(cf_proto::MessageKind::Handover, cf_ledger::Party::Board, "You are the Chief now.");
    let brief = message(cf_proto::MessageKind::Note, cf_ledger::Party::Person, "Think about it.");
    ledger.mark_read(&[brief.id], 3_000).unwrap();
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
    telling.status(0, Some(ProgramState::Idle));
    telling.status(0, Some(ProgramState::Working));
    let mut live = dummy_live_pane("chief-pane", "rg-chief", telling);
    live.turn_began_ms = Some(EpochMs::from_raw(3_000));
    live.read_this_turn = Some(Brought { messages: vec![brief.id], brief: None, standing: None });
    assert!(live.telling.in_turn());
    rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });

    let reply = rt.handle(None, Some("p"), None, None, same_runs("chief", true, true)).unwrap();
    assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{reply:?}");
    // Started again at once, on a new conversation (looked at before anything is awaited: the
    // stand-in program ends at once): the cut turn is used up by the start.
    let pane = rt.slots().get(&PaneKey::own(chief.id)).and_then(|slot| slot.live.as_ref()).map(|live| {
        (live.pane_id.clone(), live.took_up.is_some(), live.telling.in_turn(), live.cut_turn_at_start.is_some())
    });
    let (pane_id, took_up, in_turn, cut_notice) = pane.expect("a terminal started again at once");
    assert_ne!(pane_id, "chief-pane");
    assert_eq!((took_up, in_turn, cut_notice), (false, false, false));
    assert_eq!(ledger.turn_under_way(chief.id).unwrap(), None);
    assert!(ledger.switches().unwrap().is_empty(), "the switch is done");
    // Its conversation is kept, cut, and copied.
    assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), None);
    let earlier = ledger.earlier_conversations(chief.id).unwrap();
    assert_eq!(
        earlier.iter().map(|one| (one.name.as_deref(), one.cut)).collect::<Vec<_>>(),
        [(Some("sess-old"), true)]
    );
    assert!(said_copy_of(&rt, chief.id, "sess-old", Duration::from_secs(5)).await.is_some());
    // No hand-over is written; the one nobody read is replaced all the same.
    assert_eq!(
        handovers_to(&rt, &p, chief.id),
        [(Some(cf_proto::Withheld::Replaced), "You are the Chief now.".to_owned())]
    );
    assert_ne!(earlier_handover.id, brief.id);
    // The message read in the cut turn waits for it again, and nothing else does.
    assert_eq!(ledger.unread_for_member(chief.id).unwrap().iter().map(|m| m.id).collect::<Vec<_>>(), [brief.id]);
}

/// A fresh Switch starts either standing role at once unless paused or stopped.
#[tokio::test]
async fn a_fresh_switch_with_no_terminal_starts_only_one_started_unasked() {
    for case in ["chief", "paused", "stopped", "counsel"] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        let p = project_of(&rt, tmp.path(), "p");
        let role = if case == "counsel" { MemberRole::Counsel } else { MemberRole::Chief };
        let member = member_on(&rt, &p, "m1", role, "mock", None);
        let ledger = rt.board.ledger();
        if case != "counsel" {
            ledger.conversation_set(member.id, None, "mock", "sess-old", 1_000).unwrap();
        }
        match case {
            "paused" => rt.set_paused(p.id, true),
            "stopped" => ledger.member_set_stopped(member.id, true).unwrap(),
            _ => {}
        }

        let reply = rt.handle(None, Some("p"), None, None, same_runs("m1", false, true)).unwrap();
        assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{case}: {reply:?}");
        assert!(ledger.switches().unwrap().is_empty(), "{case}");
        assert_eq!(ledger.conversation_of(member.id, None).unwrap(), None, "{case}");
        let earlier = ledger.earlier_conversations(member.id).unwrap();
        let kept = if case == "counsel" { None } else { Some("sess-old") };
        assert_eq!(earlier.iter().map(|one| one.name.as_deref()).collect::<Vec<_>>(), [kept], "{case}");
        assert!(handovers_to(&rt, &p, member.id).is_empty(), "{case}");
        assert!(ledger.unread_for_member(member.id).unwrap().is_empty(), "{case}");
        let started = rt.slots().get(&PaneKey::own(member.id)).and_then(|slot| slot.live.as_ref()).map(|live| {
            assert_eq!(live.took_up, None, "{case}: on a new conversation");
            live.pane_id.clone()
        });
        assert_eq!(started.is_some(), matches!(case, "chief" | "counsel"), "{case}: {started:?}");
        if let Some(pane_id) = started {
            rt.panes.kill(&pane_id);
        }
    }
}

/// `SW-02` / `SW-04`: `BoardCall::MemberSwitchNow` enforces person-only auth, requires a saved
/// pending `switches` row, never re-probes harness models, respects `start_blocked`, and executes
/// the saved switch with honest `SwitchStart` outcomes across all variants.
#[tokio::test]
async fn member_switch_now_and_switch_start_outcomes() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ProbedHarness {
        id: &'static str,
        program: String,
        probes: Arc<AtomicUsize>,
    }

    impl Harness for ProbedHarness {
        fn id(&self) -> &'static str {
            self.id
        }

        fn flags(&self) -> &'static [Flag] {
            &[]
        }

        fn model_read(&self, _place: &cf_harness::models::ReadPlace<'_>) -> Option<cf_harness::models::ModelRead> {
            self.probes.fetch_add(1, Ordering::SeqCst);
            None
        }

        fn launch(&self, _member: &MemberLaunch<'_>) -> LaunchSpec {
            LaunchSpec {
                program: self.program.clone(),
                args: if self.program == noop_program() { noop_args() } else { Vec::new() },
                env: Vec::new(),
                files: Vec::new(),
                door: DeliveryDoor::TypedLine { enter_after_ms: 250 },
                status: StatusSource { settle_ms: 400, first_turn_within_ms: 0, passive_permission_block: None },
                briefed: true,
                conversation: Named::NotKept,
            }
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let probes = Arc::new(AtomicUsize::new(0));
    let rt = make_runtime_with(
        tmp.path(),
        Arc::new(ManualClock::at(10_000)),
        vec![
            Arc::new(ProbedHarness { id: "good", program: noop_program(), probes: Arc::clone(&probes) }),
            Arc::new(ProbedHarness {
                id: "broken",
                program: "cf4-test-not-installed-binary".to_owned(),
                probes: Arc::clone(&probes),
            }),
        ],
    );
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "good", None);
    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "good", None);
    let peer = member_on(&rt, &p, "peer", MemberRole::Counsel, "good", None);
    let ledger = rt.board.ledger();
    let chief_key = PaneKey::own(chief.id);
    let counsel_key = PaneKey::own(counsel.id);

    // Put Chief in an active turn so `MemberSwitch { now: false }` defers cleanly.
    let working_pane = |pane_id: &str| {
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        telling.status(0, Some(ProgramState::Working));
        dummy_live_pane(pane_id, "rg-work", telling)
    };
    rt.slots().insert(chief_key, TerminalSlot { live: Some(working_pane("p-chief-1")), ..Default::default() });
    ledger.run_grant_issue("rg-work", chief.id, None, 1, 10_000).unwrap();

    // No pending switch -> refused.
    let err = rt.handle(None, Some("p"), None, None, BoardCall::MemberSwitchNow { name: "chief".into() }).unwrap_err();
    assert_eq!(err.code(), "refused");

    // Save a deferred person switch on Chief.
    let deferred = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::MemberSwitch {
                name: "chief".into(),
                harness: "good".into(),
                model: Some("next-model".into()),
                effort: None,
                read: None,
                now: false,
                skip_history: false,
            },
        )
        .unwrap();
    let BoardReply::MemberSwitched { member, start } = deferred else { panic!("{deferred:?}") };
    assert_eq!(start, Some(cf_proto::SwitchStart::Deferred));
    assert!(!member.at_rest);
    assert_eq!(
        member.pending_switch,
        Some(cf_proto::PendingSwitchView {
            to: "good (next-model)".to_owned(),
            harness: Some("good".to_owned()),
            model: Some("next-model".to_owned()),
            effort: None,
            skip_history: false,
            waiting_on: Some(Hold::Working.reason().to_owned()),
        })
    );

    // Non-person caller is refused (`member_to_switch` is person-only).
    let err = rt
        .handle(Some("rg-work"), Some("p"), None, None, BoardCall::MemberSwitchNow { name: "chief".into() })
        .unwrap_err();
    assert_eq!(err.code(), "not-allowed");

    // `start_blocked` refuses `MemberSwitchNow` without dropping the saved switch row.
    rt.slots().get_mut(&chief_key).unwrap().stop_guard =
        Some(StopGuard { pane_id: "p-old".into(), run_gen: 99, state: StopState::Ending });
    let err = rt.handle(None, Some("p"), None, None, BoardCall::MemberSwitchNow { name: "chief".into() }).unwrap_err();
    assert_eq!(err.code(), "refused");
    assert!(ledger.switch_of(chief.id).unwrap().is_some());
    rt.slots().get_mut(&chief_key).unwrap().stop_guard = None;

    // Executing `MemberSwitchNow` NEVER re-probes harness models and commits with `HandoverQueued` + `Off::Starting`.
    let probes_before = probes.load(Ordering::SeqCst);
    let executed = rt.handle(None, Some("p"), None, None, BoardCall::MemberSwitchNow { name: "chief".into() }).unwrap();
    assert_eq!(probes.load(Ordering::SeqCst), probes_before, "MemberSwitchNow must never probe harness models");
    let BoardReply::MemberSwitched { member, start } = executed else { panic!("{executed:?}") };
    assert_eq!(start, Some(cf_proto::SwitchStart::HandoverQueued));
    assert_eq!(member.model.as_deref(), Some("next-model"));
    assert_eq!(member.off, Some(cf_proto::Off::Starting));
    assert!(member.pending_switch.is_none());

    // A switch belongs only to its member. Asking for another Counsel leaves the row intact.
    let pending = cf_ledger::Switch {
        harness: "good".into(),
        model: Some("next-model".into()),
        effort: None,
        model_name: None,
        asked_at_ms: 10_000,
        skip_history: false,
    };
    ledger.switch_set(peer.id, &pending).unwrap();
    let err =
        rt.handle(None, Some("p"), None, None, BoardCall::MemberSwitchNow { name: "counsel1".into() }).unwrap_err();
    assert_eq!(err.code(), "refused");
    assert_eq!(ledger.switch_of(peer.id).unwrap(), Some(pending));
    assert_eq!(ledger.member(peer.id).unwrap().unwrap(), peer);
    assert!(!rt.slots().contains_key(&PaneKey::own(peer.id)));
    ledger.switch_clear(peer.id).unwrap();

    // A fresh Switch starts a Counsel even before its first conversation.
    let unstarted = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::MemberSwitch {
                name: "counsel1".into(),
                harness: "good".into(),
                model: None,
                effort: None,
                read: None,
                now: true,
                skip_history: true,
            },
        )
        .unwrap();
    assert!(matches!(unstarted, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::Spawned), .. }));

    rt.set_paused(p.id, true);
    let paused = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::MemberSwitch {
                name: "chief".into(),
                harness: "good".into(),
                model: None,
                effort: None,
                read: None,
                now: true,
                skip_history: false,
            },
        )
        .unwrap();
    assert!(matches!(
        paused,
        BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::NotStarted { ref why }), .. }
        if why.contains("paused")
    ));
    rt.set_paused(p.id, false);

    ledger.member_set_stopped(chief.id, true).unwrap();
    let stopped = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::MemberSwitch {
                name: "chief".into(),
                harness: "good".into(),
                model: None,
                effort: None,
                read: None,
                now: true,
                skip_history: true,
            },
        )
        .unwrap();
    assert!(matches!(
        stopped,
        BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::NotStarted { ref why }), .. }
        if why.contains("stopped")
    ));
    ledger.member_set_stopped(chief.id, false).unwrap();

    // `SwitchStart::Spawned` on `--fresh` with a working harness, and `StartFailed` with a missing binary.
    let spawned = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::MemberSwitch {
                name: "chief".into(),
                harness: "good".into(),
                model: None,
                effort: None,
                read: None,
                now: true,
                skip_history: true,
            },
        )
        .unwrap();
    assert!(matches!(spawned, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::Spawned), .. }));

    let failed = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::MemberSwitch {
                name: "chief".into(),
                harness: "broken".into(),
                model: None,
                effort: None,
                read: None,
                now: true,
                skip_history: true,
            },
        )
        .unwrap();
    assert!(matches!(
        failed,
        BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::StartFailed { ref why }), .. }
        if !why.is_empty()
    ));
    let _ = counsel_key;
    rt.panes.kill_all();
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
                Some(Conversation::TakeUp { name } | Conversation::TakeUpFile { name, .. }) => format!("takeup:{name}"),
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
                status: StatusSource { settle_ms: 400, first_turn_within_ms: 0, passive_permission_block: None },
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

    let p = project_of(&rt, tmp.path(), "p");
    member_on(&rt, &p, "chief", MemberRole::Chief, "rec", None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "rec", None);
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
            checks: None,
            specs: None,
            blind: false,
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
            checks: None,
            specs: None,
            blind: false,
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
            checks: None,
            specs: None,
            blind: false,
        },
    )
    .unwrap();
    rt.start_pane(&w1, PaneKey { member: w1.id, task: Some(3) });
    assert_eq!(seen.lock().unwrap().as_slice(), ["takeup:sess-t1", "takeup:sess-t1"]);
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
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, 50_000).unwrap();
    let mut live = dummy_live_pane("chief-pane", "rg-chief", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    live.named_by_the_agent = Some((None, "mock".to_owned()));
    live.session_slot = Some((None, "mock".to_owned()));
    rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });
    let heard = |session: &str| {
        rt.handle(Some("rg-chief"), Some("p"), Some(session), None, BoardCall::Show { tasks: None }).unwrap();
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
        origin_thread: None,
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
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w = member_on(&rt, &p, "w1", MemberRole::Worker, "agy", None);
    let c = member_on(&rt, &p, "c1", MemberRole::Worker, "claude", None);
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
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w = member_on(&rt, &p, "w1", MemberRole::Worker, "agy", None);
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
                checks: None,
                specs: None,
                blind: false,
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

/// Both standing seats resume even when one has never started.
#[tokio::test]
async fn fresh_switch_starts_counsel_with_and_without_prior_history() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let ran = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
    let never = member_on(&rt, &p, "counsel2", MemberRole::Counsel, "mock", None);
    let ledger = rt.board.ledger();
    ledger.conversation_set(ran.id, None, "mock", "sess-old", 1_000).unwrap();
    rt.set_paused(p.id, true);
    for name in ["counsel1", "counsel2"] {
        let reply = rt.handle(None, Some("p"), None, None, same_runs(name, false, true)).unwrap();
        assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{reply:?}");
    }
    // Both on a new conversation, with nothing to read; only the one that ran had one it began.
    for member in [&ran, &never] {
        assert_eq!(ledger.conversation_of(member.id, None).unwrap(), None, "{}", member.name);
        assert!(ledger.unread_for_member(member.id).unwrap().is_empty(), "{}", member.name);
    }
    let earlier = |id: i64| -> Vec<(Option<String>, bool, bool)> {
        ledger
            .earlier_conversations(id)
            .unwrap()
            .into_iter()
            .map(|c| (c.name, c.began_at_ms.is_some(), c.cut))
            .collect()
    };
    assert_eq!(earlier(ran.id), [(Some("sess-old".to_owned()), true, false)]);
    assert_eq!(earlier(never.id), [(None, false, false)]);
    let reply = rt.handle(None, Some("p"), None, None, BoardCall::ProjectResume).unwrap();
    let BoardReply::ProjectResumed { started, .. } = reply else { panic!("{reply:?}") };
    assert!(started.contains(&"counsel1".to_owned()) && started.contains(&"counsel2".to_owned()), "{started:?}");
    let live_of = |id: i64| {
        rt.slots().get(&PaneKey::own(id)).and_then(|slot| slot.live.as_ref()).map(|live| live.pane_id.clone())
    };
    assert!(live_of(ran.id).is_some() && live_of(never.id).is_some());

    // Its terminal ended, it is switched fresh again while its project runs: started at once.
    rt.end_pane(PaneKey::own(ran.id));
    assert!(live_of(ran.id).is_none());
    let reply = rt.handle(None, Some("p"), None, None, same_runs("counsel1", false, true)).unwrap();
    assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{reply:?}");
    assert!(live_of(ran.id).is_some(), "a counsel that ran is started again at once");
    let reply = rt.handle(None, Some("p"), None, None, same_runs("counsel2", false, true)).unwrap();
    assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{reply:?}");
    assert!(live_of(never.id).is_some());
    for id in [ran.id, never.id] {
        if let Some(pane_id) = live_of(id) {
            rt.panes.kill(&pane_id);
        }
    }
}

/// A harness whose list is read by `/bin/sh`, leaving `marker` as it runs: it lists `m-listed`
/// alone.
#[cfg(unix)]
pub(super) struct ListedHarness {
    pub marker: PathBuf,
    pub turn: std::sync::OnceLock<Arc<Mutex<()>>>,
}

#[cfg(unix)]
impl Harness for ListedHarness {
    fn id(&self) -> &'static str {
        "listed"
    }

    fn meta(&self) -> HarnessMeta {
        MockHarness("listed").meta()
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        MockHarness("listed").launch(member)
    }

    fn model_read(&self, place: &cf_harness::models::ReadPlace<'_>) -> Option<cf_harness::models::ModelRead> {
        if place.env.is_some() {
            if let Some(turn) = self.turn.get() {
                assert!(turn.try_lock().is_ok(), "model list probe inside the board turn");
            }
        }
        fn lines(text: &str, at: i64) -> Result<cf_proto::ModelListing, String> {
            Ok(cf_proto::ModelListing::read(
                text.lines()
                    .map(|line| {
                        let mut choice = cf_proto::ModelChoice::new(line, line);
                        choice.efforts.push("high".into());
                        choice
                    })
                    .collect(),
                at,
                "sh",
            ))
        }
        Some(cf_harness::models::ModelRead {
            program: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), format!(": > '{}'; printf 'm-listed\\n'", self.marker.display())],
            env: Vec::new(),
            cwd: None,
            pre_dirs: Vec::new(),
            pre_steps: Vec::new(),
            post_read_files: Vec::new(),
            bound_ms: 10_000,
            how: "listed",
            exchange: Box::new(cf_harness::models::Whole::new(1 << 16, "listed", lines)),
        })
    }
}

#[cfg(unix)]
#[tokio::test]
async fn designer_model_validation_and_prefetch_match_other_task_takers() {
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("list-read");
    let adapter = Arc::new(ListedHarness { marker: marker.clone(), turn: Default::default() });
    let rt = make_runtime_with(
        tmp.path(),
        Arc::new(ManualClock::at(NOW)),
        vec![adapter.clone(), Arc::new(MockHarness("mock"))],
    );
    adapter.turn.set(rt.turn.clone()).unwrap();
    let mut designer = spec("des1", MemberRole::Designer, "listed");
    designer.tier = Some(Tier::Standard);
    designer.model = Some("unknown".into());
    let start = BoardCall::ProjectStart {
        sessions: Vec::new(),
        dir: tmp.path().to_string_lossy().into_owned(),
        name: None,
        members: vec![spec("chief", MemberRole::Chief, "mock"), designer],
        rules: None,
    };
    let err = rt.handle(None, None, None, None, start).unwrap_err();
    assert!(err.to_string().contains("lists no model unknown"), "{err}");
    assert!(marker.exists());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let add = |name: &str, model: Option<&str>, effort: Option<&str>| {
        rt.handle(
            None,
            Some(&p.slug),
            None,
            None,
            BoardCall::MemberAdd {
                session_id: None,
                name: name.into(),
                role: MemberRole::Designer,
                tier: Some(Tier::Standard),
                harness: "listed".into(),
                model: model.map(str::to_owned),
                effort: effort.map(str::to_owned),
                read: None,
                args: vec![],
                is_consensus_coordinator: false,
                in_consensus: false,
            },
        )
    };
    assert!(add("des1", None, Some("high")).unwrap_err().to_string().contains("name the model"));
    assert!(add("des1", Some("m-listed"), Some("bad")).unwrap_err().to_string().contains("takes the effort"));
    add("des1", None, None).unwrap();
    add("des2", Some("m-listed"), Some("high")).unwrap();
    let selected = rt.board.ledger().member_by_name(p.id, "des2").unwrap().unwrap();
    assert_eq!((selected.model.as_deref(), selected.effort.as_deref()), (Some("m-listed"), Some("high")));
    let change = |name: &str, model: &str| {
        rt.handle(
            None,
            Some(&p.slug),
            None,
            None,
            BoardCall::MemberChange {
                name: name.into(),
                new_name: None,
                harness: "listed".into(),
                model: Some(model.into()),
                effort: None,
                read: None,
                args: vec![],
            },
        )
    };
    assert!(change("des1", "unknown").unwrap_err().to_string().contains("lists no model"));
    change("des1", "m-listed").unwrap();
    let saved = member_on(&rt, &p, "old", MemberRole::Designer, "listed", Some("unlisted"));
    std::fs::remove_file(&marker).unwrap();
    change(&saved.name, "unlisted").unwrap();
    assert!(!marker.exists());
    assert_eq!(rt.board.ledger().member(saved.id).unwrap().unwrap().model.as_deref(), Some("unlisted"));
}

/// A Switch onto what it runs on now is kept as it is, its harness's list not read at all (not
/// before the board's turn, nor in it): a model the list no longer holds, and none (its harness's
/// own). Onto another model, the list is read, and one it does not hold is refused.
#[cfg(unix)]
#[tokio::test]
async fn a_switch_onto_what_it_runs_on_now_reads_no_list_and_keeps_an_unlisted_model() {
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("list-read");
    let rt = make_runtime_with(
        tmp.path(),
        Arc::new(ManualClock::at(10_000)),
        vec![
            Arc::new(ListedHarness { marker: marker.clone(), turn: Default::default() }),
            Arc::new(MockHarness("mock")),
        ],
    );
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "listed", Some("m-gone"));
    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "listed", None);
    let switch = |name: &str, model: Option<&str>| BoardCall::MemberSwitch {
        name: name.to_owned(),
        harness: "listed".to_owned(),
        model: model.map(str::to_owned),
        effort: None,
        read: None,
        now: false,
        skip_history: false,
    };

    for (member, model) in [(&chief, Some("m-gone")), (&counsel, None)] {
        let reply = rt.handle(None, Some("p"), None, None, switch(&member.name, model)).unwrap();
        assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{reply:?}");
        let now = rt.board.ledger().member(member.id).unwrap().unwrap();
        assert_eq!((now.harness.as_str(), now.model.as_deref(), now.effort.as_deref()), ("listed", model, None));
        assert_eq!(rt.board.ledger().earlier_conversations(member.id).unwrap().len(), 1, "{}", member.name);
        assert!(!marker.exists(), "{}: its list was read", member.name);
    }

    // Onto another model, its list is read: one it lists not is refused, one it lists is taken.
    let refused = rt.handle(None, Some("p"), None, None, switch("chief", Some("m-other"))).unwrap_err();
    assert!(refused.to_string().contains("lists no model m-other"), "{refused}");
    assert!(marker.exists(), "its list was read");
    let reply = rt.handle(None, Some("p"), None, None, switch("chief", Some("m-listed"))).unwrap();
    assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{reply:?}");
    assert_eq!(rt.board.ledger().member(chief.id).unwrap().unwrap().model.as_deref(), Some("m-listed"));
}

/// A Switch onto the same runs (a new session) asked for while a command of its harness's runs
/// waits for the terminal to be at rest (`switch_when_at_rest`): its turn is not under way, and
/// yet it is not at rest.
#[tokio::test]
async fn a_new_session_waits_while_a_command_of_its_harness_runs_between_turns() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    rt.board.ledger().conversation_set(chief.id, None, "mock", "sess-old", 1_000).unwrap();
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
    telling.status(0, Some(ProgramState::Idle));
    let mut live = dummy_live_pane("chief-pane", "rg-chief", telling);
    live.set_command_running(true);
    assert!(!live.telling.in_turn() && live.telling.at_rest(rt.uptime_ms().as_u64()));
    rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });

    let reply = rt.handle(None, Some("p"), None, None, same_runs("chief", false, false)).unwrap();
    assert!(
        matches!(reply, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::Deferred), .. }),
        "{reply:?}"
    );
    // Waits: the Switch is kept, the pane runs on, its conversation is not left yet.
    assert_eq!(rt.board.ledger().switches().unwrap().iter().map(|(id, _)| *id).collect::<Vec<_>>(), [chief.id]);
    assert_eq!(
        rt.slots().get(&PaneKey::own(chief.id)).and_then(|slot| slot.live.as_ref()).map(|live| live.pane_id.clone()),
        Some("chief-pane".to_owned())
    );
    assert_eq!(rt.board.ledger().conversation_of(chief.id, None).unwrap(), Some(("mock".into(), "sess-old".into())));
}

/// A Switch onto the same runs (a new session) asked for `now` does not wait for the terminal to
/// be at rest: begun at once while a command of its harness's runs.
#[tokio::test]
async fn a_new_session_now_begins_at_once_while_a_command_of_its_harness_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    rt.board.ledger().conversation_set(chief.id, None, "mock", "sess-old", 1_000).unwrap();
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
    telling.status(0, Some(ProgramState::Idle));
    let mut live = dummy_live_pane("chief-pane", "rg-chief", telling);
    live.set_command_running(true);
    rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });

    let reply = rt.handle(None, Some("p"), None, None, same_runs("chief", true, false)).unwrap();
    assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{reply:?}");
    // Done: no Switch left waiting, the pane ended, its conversation left for History.
    assert!(rt.board.ledger().switches().unwrap().is_empty());
    assert_ne!(
        rt.slots().get(&PaneKey::own(chief.id)).and_then(|slot| slot.live.as_ref()).map(|live| live.pane_id.clone()),
        Some("chief-pane".to_owned())
    );
    assert_eq!(rt.board.ledger().conversation_of(chief.id, None).unwrap(), None);
    let earlier = rt.board.ledger().earlier_conversations(chief.id).unwrap();
    assert_eq!(earlier.iter().filter_map(|one| one.name.as_deref()).collect::<Vec<_>>(), ["sess-old"]);
}

pub(super) fn taken_up(name: &str) -> TakeUp {
    TakeUp { name: name.into(), began_at_ms: Some(1_000), model: None, effort: None }
}

/// A Chief whose terminal is at rest on `harness`, on the conversation `sess-new`, written down
/// (as on its first idle): `took_up` is what its terminal took up (`None`: started on it new).
fn chief_at_rest_on(
    rt: &Arc<BoardRuntime>,
    tmp: &Path,
    harness: &str,
    took_up: Option<TakeUp>,
) -> (cf_ledger::Project, cf_ledger::Member) {
    let p = project_of(rt, tmp, "p");
    let chief = member_on(rt, &p, "chief", MemberRole::Chief, harness, None);
    rt.board.ledger().conversation_set(chief.id, None, harness, "sess-new", 1_000).unwrap();
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
    telling.status(0, Some(ProgramState::Idle));
    let mut live = dummy_live_pane("chief-pane", "rg-chief", telling);
    live.took_up = took_up;
    rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });
    (p, chief)
}

/// How a Chief's Switch is done.
enum SwitchBy {
    /// A Switch onto the same runs (a new session) asked for, its record looked at before the
    /// board's turn.
    NewSession,
    /// One that waited for its terminal to be at rest (`switch_when_at_rest`).
    AtRest,
    /// Done with what was looked at of its record given.
    Given(lifecycle::ConvCheck),
}

/// Switches `chief` onto what it runs on now, as `by` says. Says the hand-over written to it.
fn switched(rt: &Arc<BoardRuntime>, p: &cf_ledger::Project, chief: &cf_ledger::Member, by: SwitchBy) -> String {
    let switch = || {
        let ledger = rt.board.ledger();
        let to = cf_ledger::Switch {
            harness: chief.harness.clone(),
            model: None,
            effort: None,
            model_name: None,
            asked_at_ms: 1_000,

            skip_history: false,
        };
        ledger.switch_set(chief.id, &to).unwrap();
    };
    match by {
        SwitchBy::NewSession => {
            let call = BoardCall::MemberSwitch {
                name: chief.name.clone(),
                harness: chief.harness.clone(),
                model: None,
                effort: None,
                read: None,
                now: false,
                skip_history: false,
            };
            let reply = rt.handle(None, Some(&p.slug), None, None, call).unwrap();
            assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{reply:?}");
        }
        SwitchBy::AtRest => {
            switch();
            rt.switch_when_at_rest(chief.id);
        }
        SwitchBy::Given(pre_conv) => {
            switch();
            rt.switch_member_prepared(chief.id, &pre_conv, lifecycle::SwitchPrep::default()).unwrap();
        }
    }
    assert!(rt.board.ledger().switches().unwrap().is_empty(), "the switch is done");
    rt.board
        .ledger()
        .messages_of(p.id)
        .unwrap()
        .into_iter()
        .filter(|m| m.kind == cf_proto::MessageKind::Handover && m.to == cf_ledger::Party::Member(chief.id))
        .map(|m| m.body)
        .next_back()
        .expect("a hand-over")
}

/// Copies queued by the Switch run off the board's turn: waits for one of `name`, up to `most`.
async fn said_copy_of(
    rt: &BoardRuntime,
    member_id: i64,
    name: &str,
    most: Duration,
) -> Option<cf_ledger::SaidConversation> {
    let until = Instant::now() + most;
    loop {
        let found = rt.board.ledger().said_of(member_id).unwrap().into_iter().find(|said| said.conversation == name);
        if found.is_some() || Instant::now() >= until {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A standing session switched before its first turn (started on a new conversation, nothing
/// read, typed or said, its record found not to be on disk: Claude Code keeps none under this
/// home): its conversation, written down on its first idle, holds nothing. It is kept unnamed in
/// its history, its record is not looked for (so no "not found" is copied), and the hand-over
/// does not send its successor to look for an earlier conversation.
#[tokio::test]
async fn a_fresh_unused_session_switched_is_kept_unnamed_and_not_copied() {
    for by in [SwitchBy::NewSession, SwitchBy::AtRest] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        let (p, chief) = chief_at_rest_on(&rt, tmp.path(), "claude", None);
        let handover = switched(&rt, &p, &chief, by);

        assert_eq!(rt.board.ledger().conversation_of(chief.id, None).unwrap(), None);
        let earlier = rt.board.ledger().earlier_conversations(chief.id).unwrap();
        assert_eq!(earlier.len(), 1, "{earlier:?}");
        assert_eq!(earlier[0].name, None, "{earlier:?}");
        assert!(!earlier[0].cut);
        assert!(handover.contains("No earlier conversation was recorded before this switch."), "{handover}");
        assert!(!handover.contains("Earlier recorded history is available"), "{handover}");
        assert!(!handover.contains("did not save a readable transcript"), "{handover}");
        // The cases below see their copy within this time: here none comes.
        assert_eq!(said_copy_of(&rt, chief.id, "sess-new", Duration::from_millis(500)).await, None);
    }
}

/// A standing session that took its conversation up (a host started again) and has had no turn
/// in this terminal yet is not taken for an unused one: its conversation is kept by name, copied,
/// and the hand-over sends its successor to it.
#[tokio::test]
async fn a_resumed_session_switched_before_a_turn_keeps_its_conversation() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let (p, chief) = chief_at_rest_on(&rt, tmp.path(), "claude", Some(taken_up("sess-new")));
    let handover = switched(&rt, &p, &chief, SwitchBy::NewSession);

    let earlier = rt.board.ledger().earlier_conversations(chief.id).unwrap();
    assert_eq!(earlier.iter().map(|one| one.name.as_deref()).collect::<Vec<_>>(), [Some("sess-new")]);
    // Under SW-03, an empty EarlierConversation row never masks missing transcript lines: the
    // handover explicitly reports that the outgoing harness saved no readable transcript.
    assert!(handover.contains("outgoing session's harness did not save a readable transcript"), "{handover}");
    assert!(!handover.contains("Earlier recorded history is available"), "{handover}");
    // Its record is looked for and copied (here, said to be missing).
    assert!(said_copy_of(&rt, chief.id, "sess-new", Duration::from_secs(5)).await.is_some());
}

/// An unused standing session whose record was not found gone on disk keeps its conversation:
/// one whose harness reads no records (taken for there), one not looked at, one found there,
/// and one looked at under another name.
#[tokio::test]
async fn an_unused_session_not_found_gone_on_disk_keeps_its_conversation() {
    use lifecycle::ConvCheck;
    let cases = [
        ("mock", SwitchBy::NewSession),
        ("claude", SwitchBy::Given(ConvCheck::Unchecked)),
        ("claude", SwitchBy::Given(ConvCheck::Checked("sess-new".into(), true))),
        ("claude", SwitchBy::Given(ConvCheck::Checked("sess-other".into(), false))),
    ];
    for (harness, by) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        let (p, chief) = chief_at_rest_on(&rt, tmp.path(), harness, None);
        let handover = switched(&rt, &p, &chief, by);

        let earlier = rt.board.ledger().earlier_conversations(chief.id).unwrap();
        assert_eq!(earlier.iter().map(|one| one.name.as_deref()).collect::<Vec<_>>(), [Some("sess-new")], "{harness}");
        assert!(
            handover.contains("outgoing session's harness did not save a readable transcript"),
            "{harness}: {handover}"
        );
        assert!(said_copy_of(&rt, chief.id, "sess-new", Duration::from_secs(5)).await.is_some(), "{harness}");
    }
}

/// What [`CallsWhileStarting`] is to do at the start it is armed for.
struct Armed {
    rt: std::sync::Weak<BoardRuntime>,
    key: PaneKey,
    /// A folder to remove once the call is made: the project's, so that the pane is not
    /// started there and the start fails after its launch folder is taken.
    remove: Option<PathBuf>,
}

/// What the slot held, and the store, as the call made while starting was heard.
#[derive(Debug, PartialEq, Eq)]
struct SeenWhileStarting {
    heard: bool,
    live: bool,
    launching: bool,
    session_before: Option<String>,
    written: Option<(String, String)>,
}

/// A harness whose agent names its own session, and whose board server calls while its
/// terminal is still being started (Muse Code starts it as it starts, before any turn).
/// `session_log`, asked after the launch folder is taken and before the pane is in its slot,
/// makes that call, at the one start it is armed for.
#[derive(Default)]
struct CallsWhileStarting {
    grant: std::sync::Mutex<Option<String>>,
    armed: std::sync::Mutex<Option<Armed>>,
    seen: std::sync::Mutex<Option<SeenWhileStarting>>,
}

impl Harness for CallsWhileStarting {
    fn id(&self) -> &'static str {
        "names"
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        *self.grant.lock().unwrap() =
            member.agent_env.iter().find(|(name, _)| name == "CF4_MEMBER").map(|(_, grant)| grant.clone());
        LaunchSpec { conversation: Named::FromTheAgent, ..MockHarness("names").launch(member) }
    }

    fn session_log(&self, _launch_dir: &Path) -> Option<PathBuf> {
        let Armed { rt, key, remove } = self.armed.lock().unwrap().take()?;
        let rt = rt.upgrade().unwrap();
        let grant = self.grant.lock().unwrap().clone();
        let heard = rt.handle(grant.as_deref(), None, Some("s-launch"), None, BoardCall::Started);
        let slots = rt.slots();
        let slot = slots.get(&key);
        *self.seen.lock().unwrap() = Some(SeenWhileStarting {
            heard: matches!(heard, Ok(BoardReply::Heard)),
            live: slot.is_some_and(|slot| slot.live.is_some()),
            launching: slot.is_some_and(|slot| slot.launching_dir.is_some()),
            session_before: slot.and_then(|slot| slot.session_before.clone()),
            written: rt.board.ledger().conversation_of(key.member, key.task).unwrap(),
        });
        drop(slots);
        if let Some(folder) = remove {
            std::fs::remove_dir_all(folder).unwrap();
        }
        None
    }

    fn supports_auto_answer(&self) -> bool {
        true
    }
}

/// A runtime with [`CallsWhileStarting`], project `p`, and its Chief on it, whose terminal
/// started as it was added is let go of: the start under test is the next one.
fn chief_that_names_its_session(
    tmp: &Path,
) -> (Arc<BoardRuntime>, Arc<CallsWhileStarting>, cf_ledger::Member, PathBuf) {
    let harness = Arc::new(CallsWhileStarting::default());
    let rt = make_runtime_with(
        tmp,
        Arc::new(ManualClock::at(10_000)),
        vec![Arc::new(MockHarness("mock")), Arc::clone(&harness) as Arc<dyn Harness>],
    );
    let p = project_of(&rt, tmp, "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "names", None);
    (rt, harness, chief, PathBuf::from(p.dir))
}

/// The session the agent's call names while its terminal is being started (its pane not yet in
/// its slot) is kept for that pane: told to it, and written down, as it is put in its slot.
#[tokio::test]
async fn a_session_named_while_its_terminal_starts_is_told_to_its_pane_and_written_down() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, harness, chief, _) = chief_that_names_its_session(tmp.path());
    let key = PaneKey::own(chief.id);
    *harness.armed.lock().unwrap() = Some(Armed { rt: Arc::downgrade(&rt), key, remove: None });

    rt.start_pane(&chief, key);

    let seen = harness.seen.lock().unwrap().take().expect("its call was made while it started");
    assert_eq!(
        seen,
        SeenWhileStarting {
            heard: true,
            live: false,
            launching: true,
            session_before: Some("s-launch".to_owned()),
            written: None,
        }
    );
    let slots = rt.slots();
    let slot = slots.get(&key).unwrap();
    assert_eq!(slot.session_before, None);
    let live = slot.live.as_ref().expect("its pane is in its slot");
    // Told already: telling it the same session again changes nothing.
    let mut told = live.telling.clone();
    told.session("s-launch");
    assert_eq!(told, live.telling, "its pane was told the session");
    drop(slots);
    let ledger = rt.board.ledger();
    assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), Some(("names".to_owned(), "s-launch".to_owned())));
    assert!(ledger.conversation_launched_on(chief.id, None).unwrap().is_some());
}

/// A start that fails after the call was heard leaves nothing of it: its launch folder taken
/// back, and the session with it, not told to a later start. (Its start is made to fail by
/// removing the project's folder, which Windows refuses while a pane's program runs in it.)
#[cfg(unix)]
#[tokio::test]
async fn a_session_named_while_its_terminal_starts_is_dropped_when_the_start_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, harness, chief, project_dir) = chief_that_names_its_session(tmp.path());
    let key = PaneKey::own(chief.id);
    *harness.armed.lock().unwrap() = Some(Armed { rt: Arc::downgrade(&rt), key, remove: Some(project_dir) });

    rt.start_pane(&chief, key);

    let seen = harness.seen.lock().unwrap().take().expect("its call was made while it started");
    assert_eq!(seen.session_before.as_deref(), Some("s-launch"), "{seen:?}");
    let slots = rt.slots();
    let slot = slots.get(&key).unwrap();
    assert!(slot.live.is_none() && slot.start_error.is_some(), "{:?}", slot.start_error);
    assert_eq!((slot.launching_dir.as_ref(), slot.session_before.as_ref()), (None, None));
    drop(slots);
    assert_eq!(rt.board.ledger().conversation_of(chief.id, None).unwrap(), None);
}

/// With no terminal running and none being started, a session heard is kept nowhere: no slot is
/// made for it, and nothing is written down.
#[tokio::test]
async fn a_session_heard_with_no_terminal_running_or_starting_is_not_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, _, chief, _) = chief_that_names_its_session(tmp.path());
    let key = PaneKey::own(chief.id);
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 99, 50_000).unwrap();
    let heard = |session: &str| rt.handle(Some("rg-chief"), None, Some(session), None, BoardCall::Started).unwrap();

    assert!(matches!(heard("s-1"), BoardReply::Heard));
    assert!(rt.slots().get(&key).is_none(), "no slot is made for it");

    rt.slots().insert(key, TerminalSlot::default());
    assert!(matches!(heard("s-2"), BoardReply::Heard));
    assert_eq!(rt.slots().get(&key).unwrap().session_before, None);
    assert_eq!(rt.board.ledger().conversation_of(chief.id, None).unwrap(), None);
}

/// A Chief whose live terminal (pane `chief-pane`, grant `rg-chief`) is in a session its harness
/// was started on by name (as Claude Code and Pi are: [`Named::AsAsked`]), `written` down for it
/// where given.
pub(super) fn chief_in_a_kept_session(
    rt: &Arc<BoardRuntime>,
    tmp: &Path,
    harness: &str,
    written: Option<&str>,
    telling: Telling,
) -> cf_ledger::Member {
    let p = project_of(rt, tmp, "p");
    let chief = member_on(rt, &p, "chief", MemberRole::Chief, harness, None);
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, 50_000).unwrap();
    if let Some(name) = written {
        rt.board.ledger().conversation_set(chief.id, None, harness, name, 1_000).unwrap();
    }
    let mut live = dummy_live_pane("chief-pane", "rg-chief", telling);
    live.started_on.0 = harness.to_owned();
    live.session_slot = Some((None, harness.to_owned()));
    rt.slots().insert(PaneKey::own(chief.id), TerminalSlot { live: Some(live), ..Default::default() });
    chief
}

/// What its harness's SessionStart hook (or Pi's door) tells the host: `cf4 session-role --quiet`.
fn hook_heard(rt: &Arc<BoardRuntime>, session: &str) {
    let reply = rt.handle(Some("rg-chief"), None, Some(session), None, BoardCall::Started).unwrap();
    assert!(matches!(reply, BoardReply::Heard), "{reply:?}");
}

/// `f` on `key`'s live pane.
pub(super) fn live_mut<T>(rt: &BoardRuntime, key: PaneKey, f: impl FnOnce(&mut LivePane) -> T) -> T {
    f(rt.slots().get_mut(&key).and_then(|slot| slot.live.as_mut()).expect("a live pane"))
}

fn earlier_names(rt: &BoardRuntime, member_id: i64) -> Vec<Option<String>> {
    rt.board.ledger().earlier_conversations(member_id).unwrap().into_iter().map(|one| one.name).collect()
}

/// The new session a terminal was started on, heard from its hook before its first idle, is
/// written down only at that idle (a start that ends before it began no conversation); another
/// heard before it (a `/clear` typed at once) is written down at once, and the one it was started
/// on never is (`ARCH-13`).
#[tokio::test]
async fn a_new_session_heard_before_its_first_idle_waits_for_it_and_another_is_written_at_once() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let chief = chief_in_a_kept_session(
        &rt,
        tmp.path(),
        "claude",
        None,
        Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0),
    );
    let key = PaneKey::own(chief.id);
    let pending = Some((None, "claude".to_owned(), "sess-a".to_owned()));
    live_mut(&rt, key, |live| live.to_keep = pending.clone());
    let ledger = rt.board.ledger();

    hook_heard(&rt, "sess-a");
    assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), None, "written only once its harness is idle");
    assert_eq!(live_mut(&rt, key, |live| live.to_keep.clone()), pending);

    hook_heard(&rt, "sess-b");
    assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), Some(("claude".to_owned(), "sess-b".to_owned())));
    assert!(ledger.conversation_launched_on(chief.id, None).unwrap().is_some());
    assert_eq!(live_mut(&rt, key, |live| live.to_keep.clone()), None);
    assert!(earlier_names(&rt, chief.id).is_empty(), "the one it was started on was never written down");

    // Its first idle writes nothing more down.
    rt.reported(key, "chief-pane", Some((ProgramState::Idle, None)));
    assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), Some(("claude".to_owned(), "sess-b".to_owned())));
}

/// The new session a terminal was started on is written down at its first idle, unless another
/// of the same harness was written down meanwhile (a `/clear` heard as that idle was being
/// handled): the one it is in is never replaced by the one it left.
#[tokio::test]
async fn the_session_a_terminal_was_started_on_does_not_replace_one_begun_anew_at_its_first_idle() {
    for (written, kept) in [(None, "sess-a"), (Some("sess-a"), "sess-a"), (Some("sess-b"), "sess-b")] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        let telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        let chief = chief_in_a_kept_session(&rt, tmp.path(), "claude", written, telling);
        let key = PaneKey::own(chief.id);
        live_mut(&rt, key, |live| live.to_keep = Some((None, "claude".to_owned(), "sess-a".to_owned())));

        rt.reported(key, "chief-pane", Some((ProgramState::Idle, None)));

        assert_eq!(
            rt.board.ledger().conversation_of(chief.id, None).unwrap(),
            Some(("claude".to_owned(), kept.to_owned())),
            "{written:?}"
        );
        assert_eq!(live_mut(&rt, key, |live| live.to_keep.clone()), None);
    }
}

/// A session begun anew in a terminal whose session was used (`/clear`, `/new`): the one it left
/// is kept for its history and copied, the new one is written down, and what the terminal knew of
/// the one it left is forgotten: its reply cursor, its turn's start unless a turn is under way,
/// and what it held of its role brief, but what its harness carries into each new session.
#[tokio::test]
async fn a_session_begun_anew_in_a_used_terminal_keeps_the_one_left_and_forgets_what_was_known_of_it() {
    let (none, launchs) = (AckedRevisions::default(), AckedRevisions { role: Some(1), rules: Some(1) });
    let given_later = AckedRevisions { rules: Some(2), ..launchs };
    // (what its harness carries, what it held before, a turn under way)
    for (carried, held, in_turn) in [
        (launchs, launchs, false),
        (launchs, given_later, false),
        (none, launchs, false),
        (none, none, false),
        (launchs, none, false),
        (none, launchs, true),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        if in_turn {
            telling.status(1, Some(ProgramState::Working));
            assert!(telling.in_turn());
        }
        let chief = chief_in_a_kept_session(&rt, tmp.path(), "claude", Some("sess-a"), telling);
        let key = PaneKey::own(chief.id);
        live_mut(&rt, key, |live| {
            live.carried = carried;
            live.acked = held;
            live.has_read = true;
            live.session_used = true;
            live.took_up = Some(taken_up("sess-a"));
            live.last_seen_reply = Some((3, None, 42));
            live.said_with_its_report = true;
            live.turn_began_ms = Some(EpochMs::from_raw(9_000));
            // The person's `/clear`, taken for a screen they opened.
            live.telling.keys(2, b"/clear");
            live.telling.keys(2, b"\r");
            assert!(!live.telling.at_rest(60_000), "held by the screen its command was taken for");
        });
        let case = format!("carried={carried:?} held={held:?} in_turn={in_turn}");

        hook_heard(&rt, "sess-b");

        let ledger = rt.board.ledger();
        assert_eq!(
            ledger.conversation_of(chief.id, None).unwrap(),
            Some(("claude".to_owned(), "sess-b".to_owned())),
            "{case}"
        );
        let earlier = ledger.earlier_conversations(chief.id).unwrap();
        assert_eq!(earlier.len(), 1, "{case}: {earlier:?}");
        assert_eq!(
            (earlier[0].harness.as_str(), earlier[0].name.as_deref(), earlier[0].task_id, earlier[0].cut),
            ("claude", Some("sess-a"), None, false),
            "{case}"
        );
        live_mut(&rt, key, |live| {
            assert_eq!(live.acked, carried, "{case}");
            assert_eq!(live.carried, carried, "{case}: kept while it runs");
            assert_eq!(live.last_seen_reply, None, "{case}");
            assert!(!live.said_with_its_report, "{case}");
            // A turn under way is the new session's use.
            assert_eq!(live.session_used, in_turn, "{case}");
            // No screen is taken for open any more: between turns, it is at rest again.
            assert_eq!(live.telling.at_rest(60_000), !in_turn, "{case}");
            assert_eq!(live.took_up, None, "{case}");
            assert_eq!(live.turn_began_ms, in_turn.then_some(EpochMs::from_raw(9_000)), "{case}");
            let mut told = live.telling.clone();
            told.session("sess-b");
            assert_eq!(told, live.telling, "{case}: its pane was told the session");
        });
        // The same session again: nothing more.
        hook_heard(&rt, "sess-b");
        assert_eq!(earlier_names(&rt, chief.id), [Some("sess-a".to_owned())], "{case}");
        // What was said in the one left is copied (here, its record said to be missing).
        assert!(said_copy_of(&rt, chief.id, "sess-a", Duration::from_secs(5)).await.is_some(), "{case}");
    }
}

/// A session left unused (nothing read, no turn: the person's `/clear` typed in it is no use of
/// it) is not kept for its history only where its record was found not to be on disk, looked at
/// before the board's turn, and nothing of it was copied. Whatever else is kept: something of it
/// copied, a harness whose records are not read (taken for there), a record found there, one not
/// looked at, or looked at under another name.
#[tokio::test]
async fn a_session_left_unused_and_gone_on_disk_is_not_kept_and_any_other_is() {
    use lifecycle::ConvCheck;
    /// How the new session is heard: from the hook (what is on disk looked at before the
    /// board's turn), or written down with what was looked at given.
    enum How {
        Hooked,
        Given(ConvCheck),
    }
    let cases = [
        // (harness, something of the one left copied, how, kept)
        ("claude", false, How::Hooked, false),
        ("claude", true, How::Hooked, true),
        ("mock", false, How::Hooked, true),
        ("claude", false, How::Given(ConvCheck::Unchecked), true),
        ("claude", false, How::Given(ConvCheck::Checked("sess-a".into(), true)), true),
        ("claude", false, How::Given(ConvCheck::Checked("sess-other".into(), false)), true),
        ("claude", false, How::Given(ConvCheck::Checked("sess-a".into(), false)), false),
    ];
    for (n, (harness, copied, how, kept)) in cases.into_iter().enumerate() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        let chief = chief_in_a_kept_session(&rt, tmp.path(), harness, Some("sess-a"), telling);
        let key = PaneKey::own(chief.id);
        live_mut(&rt, key, |live| {
            live.session_used = false;
            live.had_person_input = true;
        });
        if copied {
            let lines = [cf_ledger::SaidLine {
                id: 0,
                who: cf_ledger::Sayer::Person,
                text: "hello".to_owned(),
                at_ms: Some(2_000),
            }];
            let copy = cf_ledger::SaidCopy {
                member_id: chief.id,
                harness,
                conversation: "sess-a",
                lines: Some(&lines),
                from_start: true,
                missing: None,
            };
            rt.board.ledger().said_copy(&copy, 3_000).unwrap();
        }

        match how {
            How::Hooked => hook_heard(&rt, "sess-b"),
            How::Given(checked) => {
                let runs = RunsOn { model: None, model_name: None, effort: None, args: Vec::new() };
                let heard = SessionToKeep { named: (None, harness.to_owned()), runs, used: false, replaced_new: false };
                rt.keep_the_agents_session(&chief, key, heard, "sess-b", &checked);
            }
        }

        assert_eq!(
            rt.board.ledger().conversation_of(chief.id, None).unwrap(),
            Some((harness.to_owned(), "sess-b".to_owned())),
            "case {n}"
        );
        let expected: Vec<Option<String>> = if kept { vec![Some("sess-a".to_owned())] } else { Vec::new() };
        assert_eq!(earlier_names(&rt, chief.id), expected, "case {n}");
        // Left either way: what its terminal knew of it is forgotten.
        assert_eq!(live_mut(&rt, key, |live| (live.took_up.is_some(), live.session_used)), (false, false), "case {n}");
        if kept {
            assert!(said_copy_of(&rt, chief.id, "sess-a", Duration::from_secs(5)).await.is_some(), "case {n}");
        } else {
            assert_eq!(said_copy_of(&rt, chief.id, "sess-a", Duration::from_millis(500)).await, None, "case {n}");
        }
    }
}

/// A Switch asked for right after a `/clear` in the terminal, the new session untouched (nothing
/// read and no turn in it, though the person typed and the terminal read before): that session
/// holds nothing and its record is not on disk, so it is not kept by name or copied, as one the
/// terminal was started on and never used is not; the one the `/clear` left stays kept.
#[tokio::test]
async fn a_switch_right_after_a_clear_does_not_keep_the_untouched_session_it_began() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
    telling.status(0, Some(ProgramState::Idle));
    let chief = chief_in_a_kept_session(&rt, tmp.path(), "claude", Some("sess-a"), telling);
    let key = PaneKey::own(chief.id);
    live_mut(&rt, key, |live| {
        live.has_read = true;
        live.session_used = true;
    });

    hook_heard(&rt, "sess-b");
    live_mut(&rt, key, |live| {
        live.had_person_input = true;
        assert!(live.has_read && !live.session_used && live.took_up.is_none() && live.turn_began_ms.is_none());
    });
    let p = rt.board.ledger().project(chief.project_id).unwrap().unwrap();
    switched(&rt, &p, &chief, SwitchBy::NewSession);

    assert_eq!(rt.board.ledger().conversation_of(chief.id, None).unwrap(), None);
    // The one the `/clear` left, by name; the one the Switch ends, unnamed (newest first).
    assert_eq!(earlier_names(&rt, chief.id), [None, Some("sess-a".to_owned())]);
    assert!(said_copy_of(&rt, chief.id, "sess-a", Duration::from_secs(5)).await.is_some());
    assert_eq!(said_copy_of(&rt, chief.id, "sess-b", Duration::from_millis(500)).await, None);
}

/// A cancelled task with no terminal in this host still needs transcript and folder cleanup.
#[tokio::test]
async fn a_task_cancelled_after_a_restart_is_copied_and_its_folder_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let _chief = Caller::Member(member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None));
    let w1_m = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let w1 = Caller::Member(w1_m.clone());
    let child = rt.board.task_new_given(&Caller::Person, &p, "Child", "Do.", "w1").unwrap();
    rt.board.inbox(&w1, &p).unwrap();
    rt.board.ledger().conversation_set(w1_m.id, Some(child.id), "mock", "sess-child", 10_000).unwrap();
    let launch = tmp.path().join("launches").join("p").join(format!("w1.{}", cf_proto::board::task_label(child.id)));
    std::fs::create_dir_all(&launch).unwrap();
    std::fs::write(launch.join("role.md"), "brief").unwrap();
    assert!(rt.slots().is_empty(), "a host started again holds no terminal yet");

    let call = BoardCall::TaskCancel { task_id: cf_proto::board::task_label(child.id), reason: None };
    let reply = rt.handle(None, Some("p"), None, None, call).unwrap();
    let BoardReply::TaskCancelled { task } = reply else { panic!() };
    assert_eq!(task.id, cf_proto::board::task_label(child.id));
    assert!(said_copy_of(&rt, w1_m.id, "sess-child", Duration::from_secs(5)).await.is_some());
    let until = Instant::now() + Duration::from_secs(10);
    while launch.exists() && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!launch.exists(), "its launch folder is removed once what it said is copied");
}

#[tokio::test]
async fn a_cancelled_task_has_its_terminal_ended_and_copied() {
    use cf_proto::board::task_label;
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let _chief = Caller::Member(member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None));
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let under = rt.board.task_new_given(&Caller::Person, &p, "Under", "Do.", "w1").unwrap();
    rt.board.inbox(&Caller::Member(w1.clone()), &p).unwrap();
    rt.board.ledger().conversation_set(w1.id, Some(under.id), "mock", "sess-under", 10_000).unwrap();
    rt.board.ledger().run_grant_issue("rg-under", w1.id, Some(under.id), 1, 10_000).unwrap();
    let key = PaneKey { member: w1.id, task: Some(under.id) };
    let live = dummy_live_pane("rg-under", "rg-under", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });

    let call = BoardCall::TaskCancel { task_id: task_label(under.id), reason: None };
    let reply = rt.handle(None, Some("p"), None, None, call).unwrap();
    let BoardReply::TaskCancelled { task } = reply else { panic!() };
    assert_eq!(task.id, task_label(under.id));
    assert!(!rt.slots().contains_key(&key), "its terminal is ended");
    assert!(rt.board.ledger().run_grant_lookup("rg-under").unwrap().unwrap().revoked_at_ms.is_some());
    assert!(said_copy_of(&rt, w1.id, "sess-under", Duration::from_secs(5)).await.is_some());
}

/// An agy task that took up an earlier task's conversation (`--after`) ran in that task's launch
/// folder. Cancelled after the host started again, with no terminal of it in hand, that folder
/// is the one removed, once what it said is copied.
#[tokio::test]
async fn an_agy_continuation_cancelled_after_a_restart_removes_the_folder_it_ran_in() {
    use cf_proto::board::task_label;
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w = member_on(&rt, &p, "w1", MemberRole::Worker, "agy", None);
    let first = task_after(&rt, &p, None);
    let next = task_after(&rt, &p, Some(first));
    archived(&rt, &w, first, "agy", "conv-a");
    rt.board.ledger().task_set_assignee(next, Some(w.id), 10_000).unwrap();
    rt.board.ledger().task_set_state(next, cf_proto::TaskState::Working, 10_000).unwrap();
    rt.board.ledger().conversation_set(w.id, Some(next), "agy", "conv-a", 10_000).unwrap();
    let ran_in = tmp.path().join("launches").join("p").join(format!("w1.{}", task_label(first)));
    std::fs::create_dir_all(ran_in.join("role")).unwrap();
    assert!(rt.slots().is_empty(), "a host started again holds no terminal yet");

    let call = BoardCall::TaskCancel { task_id: task_label(next), reason: None };
    let reply = rt.handle(None, Some("p"), None, None, call).unwrap();
    assert!(matches!(reply, BoardReply::TaskCancelled { .. }), "{reply:?}");
    assert!(said_copy_of(&rt, w.id, "conv-a", Duration::from_secs(5)).await.is_some());
    let until = Instant::now() + Duration::from_secs(10);
    while ran_in.exists() && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!ran_in.exists(), "the folder it ran in is removed");
}

#[tokio::test]
async fn a_missing_record_starts_fresh_and_keeps_the_chiefs_copied_history_once() {
    check_fresh_history(true);
}

#[tokio::test]
async fn a_failed_resume_starts_fresh_with_a_note_and_keeps_the_chiefs_copied_history_once() {
    check_fresh_history(false);
}

fn check_fresh_history(missing: bool) {
    use cf_harness::record::{RecordAt, RecordPlace};
    use cf_ledger::{SaidCopy, SaidLine, Sayer};

    struct LocalHarness {
        missing: bool,
    }
    impl Harness for LocalHarness {
        fn id(&self) -> &'static str {
            "local"
        }
        fn flags(&self) -> &'static [Flag] {
            &[]
        }
        fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
            if let Some(Conversation::TakeUp { name }) = member.conversation {
                assert!(!self.missing);
                assert_eq!(name, "old");
            } else {
                assert!(matches!(member.conversation, Some(Conversation::New { name }) if name != "old"));
            }
            LaunchSpec { conversation: Named::AsAsked, ..MockHarness("local").launch(member) }
        }
        fn record_at(&self, place: &RecordPlace<'_>, name: &str) -> Result<RecordAt, String> {
            Ok(RecordAt::File(place.cwd.join(name)))
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![Arc::new(LocalHarness { missing })]);
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "local", None);
    let key = PaneKey::own(chief.id);
    let ledger = rt.board.ledger();
    ledger.conversation_set(chief.id, None, "local", "old", 100).unwrap();
    ledger.conversation_launched(chief.id, None, Some("original"), Some("high"), 100).unwrap();
    let lines = [
        SaidLine { id: 0, who: Sayer::Person, text: "Keep the amber label.".into(), at_ms: Some(110) },
        SaidLine { id: 0, who: Sayer::Agent, text: "Amber label retained.".into(), at_ms: Some(120) },
    ];
    let copy = SaidCopy {
        member_id: chief.id,
        harness: "local",
        conversation: "old",
        lines: Some(&lines),
        from_start: true,
        missing: None,
    };
    ledger.said_copy(&copy, 130).unwrap();
    let record = Path::new(&p.dir).join("old");
    std::fs::write(&record, "Keep the amber label.\nAmber label retained.").unwrap();
    assert!(
        matches!(rt.check_conversation_off_turn(key),Some(lifecycle::ConvCheck::Checked(name,true)) if name=="old")
    );
    if missing {
        std::fs::remove_file(record).unwrap();
        assert!(
            matches!(rt.check_conversation_off_turn(key),Some(lifecycle::ConvCheck::Checked(name,false)) if name=="old")
        );
    }

    let check_history = |stage: &str| {
        let call = BoardCall::History {
            message_id: None,
            of: Some("chief".into()),
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: Some(50),
            participant: None,
            dialogue: false,
        };
        let BoardReply::History { text, items, .. } = rt.handle(None, Some("p"), None, None, call).unwrap() else {
            panic!("expected history");
        };
        let counts = lines.each_ref().map(|line| {
            (text.matches(&line.text).count(), items.iter().map(|i| i.text.matches(&line.text).count()).sum::<usize>())
        });
        let saved = ledger.said_of(chief.id).unwrap();
        let old = saved.iter().find(|c| c.conversation == "old").unwrap();
        assert_eq!(old.lines.len(), lines.len(), "{stage}");
        assert_eq!(counts, [(1, 1), (1, 1)], "{stage}");
        (text, items)
    };
    check_history("before restart");
    rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
    if !missing {
        let failed = live_mut(&rt, key, |live| {
            assert_eq!(live.took_up.as_ref().unwrap().name, "old");
            live.pane_id.clone()
        });
        rt.pane_ended(key, &failed);
        rt.start_as_new(key);
        rt.pane_ended(key, &failed);
    }
    let pane = {
        let slots = rt.slots();
        let slot = &slots[&key];
        assert_eq!(slot.failed_starts, 0);
        if missing {
            assert_eq!(slot.note, None);
        } else {
            assert_eq!(slot.note.as_deref(), Some(NEW_CONVERSATION));
        }
        let live = slot.live.as_ref().unwrap();
        assert_eq!(live.took_up, None);
        live.pane_id.clone()
    };
    assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), None);
    check_history("before fresh idle");
    rt.reported(key, &pane, Some((ProgramState::Idle, None)));
    let (_, fresh) = ledger.conversation_of(chief.id, None).unwrap().unwrap();
    assert_ne!(fresh, "old");
    check_history("after fresh idle");
    let next = [SaidLine { id: 0, who: Sayer::Person, text: "Next label.".into(), at_ms: Some(10_010) }];
    ledger.said_copy(&SaidCopy { conversation: &fresh, lines: Some(&next), ..copy }, 10_020).unwrap();
    let (text, items) = check_history("after new words");
    let words = [&lines[0].text, &lines[1].text, &next[0].text];
    assert!(words.map(|word| text.find(word).unwrap()).is_sorted());
    assert!(words.map(|word| items.iter().position(|item| item.text == *word).unwrap()).is_sorted());
    assert_eq!(
        ledger.earlier_conversations(chief.id).unwrap(),
        [cf_ledger::EarlierConversation {
            harness: "local".into(),
            name: Some("old".into()),
            model: Some("original".into()),
            effort: Some("high".into()),
            began_at_ms: Some(100),
            ended_at_ms: 10_000,
            cut: false,
            task_id: None,
            origin_thread: None,
        }]
    );
}

#[tokio::test]
async fn a_missing_unused_session_is_forgotten_even_with_other_copies_or_a_missing_record_notice() {
    use cf_ledger::{SaidCopy, SaidLine, Sayer};
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let counsel = member_on(&rt, &p, "counsel", MemberRole::Counsel, "mock", None);
    let ledger = rt.board.ledger();
    ledger.conversation_set(chief.id, None, "mock", "unused", 100).unwrap();
    let lines = [SaidLine { id: 0, who: Sayer::Person, text: "Other words.".into(), at_ms: Some(110) }];
    let copy = SaidCopy {
        member_id: chief.id,
        harness: "mock",
        conversation: "unused",
        lines: Some(&lines),
        from_start: true,
        missing: None,
    };
    ledger.said_copy(&SaidCopy { member_id: counsel.id, ..copy }, 120).unwrap();
    ledger.said_copy(&SaidCopy { harness: "other", ..copy }, 120).unwrap();
    ledger.said_copy(&SaidCopy { conversation: "other", ..copy }, 120).unwrap();
    ledger.said_copy(&SaidCopy { lines: None, missing: Some("missing"), ..copy }, 120).unwrap();
    let key = PaneKey::own(chief.id);
    rt.start_pane_with(&chief, key, None, lifecycle::ConvCheck::Checked("unused".into(), false));
    assert!(ledger.earlier_conversations(chief.id).unwrap().is_empty());
    assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), None);
    let slots = rt.slots();
    let slot = &slots[&key];
    assert!(slot.live.as_ref().unwrap().took_up.is_none());
    assert_eq!(slot.note, None);
    assert_eq!(slot.failed_starts, 0);
}

#[tokio::test]
async fn a_failed_resume_cannot_retire_a_newer_conversation_or_launch() {
    for (on, name, began, superseded) in [
        ("mock", "new", 1_000, false),
        ("other", "old", 1_000, false),
        ("mock", "old", 2_000, false),
        ("mock", "old", 1_000, true),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
        let key = PaneKey::own(chief.id);
        let ledger = rt.board.ledger();
        ledger.run_grant_issue("rg-old", chief.id, None, 1, 1_000).unwrap();
        let mut live = dummy_live_pane("old-pane", "rg-old", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
        live.took_up = Some(taken_up("old"));
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        ledger.conversation_set(chief.id, None, on, name, began).unwrap();
        if superseded {
            ledger.run_grant_revoke_for(chief.id, None, 2_000).unwrap();
            ledger.run_grant_issue("rg-new", chief.id, None, 2, 2_000).unwrap();
        }
        rt.pane_ended(key, "old-pane");
        assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), Some((on.into(), name.into())));
        assert!(ledger.earlier_conversations(chief.id).unwrap().is_empty());
        let slots = rt.slots();
        assert!(!slots[&key].start_as_new);
        assert_eq!(slots[&key].note, None);
    }
}

pub(super) mod standing_resume {
    use super::*;
    use cf_harness::record::{Entry, RecordAt, RecordPlace, Who};
    use std::sync::{mpsc, Mutex};

    const WORDS: [&str; 2] = ["Keep the violet label.", "Violet label retained."];
    const LIMIT: Duration = Duration::from_secs(5);

    type ReadSignal = mpsc::Sender<mpsc::Sender<()>>;

    #[derive(Default)]
    struct LocalRecord {
        before_read: Mutex<Option<(ReadSignal, Option<ReadSignal>)>>,
        pause_once: Mutex<Option<(ReadSignal, String)>>,
    }

    impl Harness for LocalRecord {
        fn id(&self) -> &'static str {
            "local"
        }

        fn flags(&self) -> &'static [Flag] {
            &[]
        }

        fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
            LaunchSpec { conversation: Named::AsAsked, ..MockHarness("local").launch(member) }
        }

        fn record_at(&self, place: &RecordPlace<'_>, name: &str) -> Result<RecordAt, String> {
            let gates = self.before_read.lock().unwrap().take();
            if let Some((before, after)) = gates {
                pause_reader(before);
                if let Some(after) = after {
                    *self.pause_once.lock().unwrap() = Some((after, WORDS.join("\n")));
                }
            }
            Ok(RecordAt::File(place.cwd.join(name)))
        }

        fn record_entries(&self, text: &str) -> Vec<Entry> {
            let pause = self.pause_once.lock().unwrap().take();
            if let Some((read, expected)) = pause {
                assert_eq!(text, expected);
                pause_reader(read);
            }
            text.lines()
                .zip([(Who::Person, 110), (Who::Agent, 120)])
                .map(|(line, (who, at))| Entry { who, text: line.into(), at_ms: Some(at) })
                .collect()
        }
    }

    fn pause_reader(read: ReadSignal) {
        let (release, wait) = mpsc::channel();
        read.send(release).unwrap();
        // Unwinding the test drops the sender and frees the reader too.
        if let Err(mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(LIMIT) {
            panic!("first copy was never released");
        }
    }

    pub(in crate::board::tests) fn standing(
        tmp: &Path,
        words: &[&str],
        pause: Option<ReadSignal>,
    ) -> (Arc<BoardRuntime>, PaneKey, PathBuf) {
        standing_at(tmp, words, pause, Arc::new(ManualClock::at(10_000)))
    }

    fn standing_at(
        tmp: &Path,
        words: &[&str],
        pause: Option<ReadSignal>,
        clock: Arc<ManualClock>,
    ) -> (Arc<BoardRuntime>, PaneKey, PathBuf) {
        fixture(
            tmp,
            words,
            clock,
            LocalRecord {
                pause_once: Mutex::new(pause.map(|signal| (signal, words.join("\n")))),
                ..Default::default()
            },
        )
    }

    fn fixture(
        tmp: &Path,
        words: &[&str],
        clock: Arc<ManualClock>,
        harness: LocalRecord,
    ) -> (Arc<BoardRuntime>, PaneKey, PathBuf) {
        let rt = make_runtime_with(tmp, clock, vec![Arc::new(harness)]);
        let p = project_of(&rt, tmp, "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "local", None);
        let ledger = rt.board.ledger();
        ledger.conversation_set(chief.id, None, "local", "old", 100).unwrap();
        ledger.conversation_launched(chief.id, None, Some("original"), Some("high"), 100).unwrap();
        let record = Path::new(&p.dir).join("old");
        std::fs::write(&record, words.join("\n")).unwrap();
        (rt, PaneKey::own(chief.id), record)
    }

    pub(in crate::board::tests) fn start(rt: &Arc<BoardRuntime>) {
        rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
    }

    fn end_resume(rt: &Arc<BoardRuntime>, key: PaneKey, closing: bool) {
        let (pane, token) = live_mut(rt, key, |live| {
            assert_eq!(live.took_up.as_ref().unwrap().name, "old");
            assert!(!live.telling.idle_seen());
            (live.pane_id.clone(), live.grant.clone())
        });
        let grant = || rt.board.ledger().run_grant_lookup(&token).unwrap().unwrap();
        assert_eq!((grant().member_id, grant().task_id, grant().revoked_at_ms), (key.member, None, None));
        if closing {
            rt.closing();
        }
        rt.pane_ended(key, &pane);
        assert!(grant().revoked_at_ms.is_some());
        assert!(rt.slots()[&key].live.is_none());
    }

    fn first_copy(missing: bool, words: &[&str]) {
        let tmp = tempfile::tempdir().unwrap();
        let (read, ready) = mpsc::channel();
        let (rt, key, record) = standing(tmp.path(), words, Some(read));
        let ledger = rt.board.ledger();
        let conversations = rt.said_conversations(key.member);
        std::thread::scope(|scope| {
            let copy = scope.spawn(|| rt.copy_said(&conversations));
            let release = ready.recv_timeout(LIMIT).unwrap();
            assert!(ledger.said_of(key.member).unwrap().is_empty());
            if missing {
                std::fs::remove_file(&record).unwrap();
            }
            start(&rt);
            if !missing {
                end_resume(&rt, key, false);
                rt.start_as_new(key);
            }
            let pane = live_mut(&rt, key, |live| {
                assert!(live.took_up.is_none());
                live.pane_id.clone()
            });
            assert_eq!(ledger.conversation_of(key.member, None).unwrap(), None);
            assert!(ledger.said_of(key.member).unwrap().is_empty());
            release.send(()).unwrap();
            copy.join().unwrap();
            rt.reported(key, &pane, Some((ProgramState::Idle, None)));
        });
        let (_, fresh) = ledger.conversation_of(key.member, None).unwrap().unwrap();
        assert_ne!(fresh, "old");
        // Prove the write before History has a chance to refresh any records.
        let saved = ledger.said_of(key.member).unwrap();
        let old = saved.iter().filter(|c| c.harness == "local" && c.conversation == "old");
        let stored: Vec<_> = old.flat_map(|c| c.lines.iter().map(|line| line.text.as_str())).collect();
        assert_eq!(stored, words);
        let call = BoardCall::History {
            message_id: None,
            of: Some("chief".into()),
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: Some(50),
            participant: None,
            dialogue: false,
        };
        let BoardReply::History { text, items, .. } = rt.handle(None, Some("p"), None, None, call).unwrap() else {
            panic!("expected history");
        };
        let earlier = ledger.earlier_conversations(key.member).unwrap();
        let headings: Vec<_> = items.iter().enumerate().filter(|(_, item)| item.text.starts_with("── ")).collect();
        if words.is_empty() {
            assert!(earlier.is_empty());
            assert_eq!(headings.len(), 1);
            assert_eq!(text.lines().filter(|line| line.starts_with("── ")).count(), 1, "{text}");
            return;
        }
        let counts = WORDS.map(|word| {
            (text.matches(word).count(), items.iter().map(|i| i.text.matches(word).count()).sum::<usize>())
        });
        assert_eq!(counts, [(1, 1); 2], "stored {stored:?}, earlier {earlier:?}, history {text}");
        assert_eq!(earlier.len(), 1);
        assert_eq!(earlier[0].name.as_deref(), Some("old"));
        assert_eq!(earlier[0].harness, "local");
        assert_eq!(earlier[0].began_at_ms, Some(100));
        assert_eq!(headings.len(), 2);
        let (before, after) = (headings[0], headings[1]);
        assert!(before.1.text.contains("original"));
        assert!(after.1.text.contains(", now"));
        let old_text = text.split_once(&before.1.text).unwrap().1.split_once(&after.1.text).unwrap().0;
        for word in words {
            assert!(old_text.contains(word));
            assert!(items[before.0 + 1..after.0].iter().any(|item| item.text == *word));
        }
    }

    #[tokio::test]
    async fn missing_record_keeps_the_first_copy_in_flight() {
        first_copy(true, &WORDS);
    }

    #[tokio::test]
    async fn failed_resume_keeps_the_first_copy_in_flight() {
        first_copy(false, &WORDS);
    }

    #[tokio::test]
    async fn empty_first_copy_in_flight_adds_no_section() {
        first_copy(true, &[]);
        first_copy(false, &[]);
    }

    fn resume_exit(closing: bool) {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, key, record) = standing(tmp.path(), &WORDS, None);
        let ledger = rt.board.ledger();
        rt.copy_said(&rt.said_conversations(key.member));
        assert_eq!(ledger.said_of(key.member).unwrap()[0].lines.len(), 2);
        start(&rt);
        end_resume(&rt, key, closing);
        assert!(record.is_file());
        let active = ledger.conversation_of(key.member, None).unwrap();
        let earlier = earlier_names(&rt, key.member);
        let slots = rt.slots();
        let slot = &slots[&key];
        assert_eq!(slot.failed_starts, 0);
        assert_eq!(slot.start_error, None);
        let state = (active, earlier, slot.start_as_new, slot.note.as_deref());
        if closing {
            assert_eq!(state, (Some(("local".into(), "old".into())), vec![], false, None));
        } else {
            assert_eq!(state, (None, vec![Some("old".into())], true, Some(NEW_CONVERSATION)));
        }
    }

    #[tokio::test]
    async fn closing_before_idle_preserves_the_resumable_session() {
        resume_exit(true);
    }

    #[tokio::test]
    async fn genuine_exit_before_idle_retires_the_resumed_session() {
        resume_exit(false);
    }

    #[tokio::test]
    async fn a_queued_first_copy_and_its_retry_keep_the_original_retirement_once() {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(10_000));
        let (rt, key, record) = standing_at(tmp.path(), &[], None, clock.clone());
        let ledger = rt.board.ledger();
        let queued = rt.said_conversations(key.member);
        let lifetime = Arc::downgrade(&queued[0]);
        start(&rt);
        end_resume(&rt, key, false);
        clock.advance(5_000);
        rt.start_as_new(key);
        let pane = live_mut(&rt, key, |live| live.pane_id.clone());
        rt.reported(key, &pane, Some((ProgramState::Idle, None)));
        let fresh = ledger.conversation_of(key.member, None).unwrap().unwrap();
        assert_ne!(fresh.1, "old");

        // The entire first read starts after retirement. Its empty result must not
        // discard the original heading needed by the delayed second pass.
        rt.copy_said(&queued);
        assert!(earlier_names(&rt, key.member).is_empty());
        std::fs::write(record, WORDS.join("\n")).unwrap();
        rt.copy_said(&queued);
        rt.copy_said(&queued);
        drop(queued);
        assert!(lifetime.upgrade().is_none());
        assert_eq!(ledger.conversation_of(key.member, None).unwrap(), Some(fresh));
        assert_eq!(
            ledger.earlier_conversations(key.member).unwrap(),
            [cf_ledger::EarlierConversation {
                harness: "local".into(),
                name: Some("old".into()),
                model: Some("original".into()),
                effort: Some("high".into()),
                began_at_ms: Some(100),
                ended_at_ms: 10_000,
                cut: false,
                task_id: None,
                origin_thread: None,
            }]
        );
        assert_eq!(ledger.said_of(key.member).unwrap()[0].lines.len(), 2);
    }

    #[tokio::test]
    async fn a_late_first_copy_cannot_replace_a_complete_reply_saved_by_a_concurrent_reader() {
        let tmp = tempfile::tempdir().unwrap();
        let (read, ready) = mpsc::channel();
        let (rt, key, record) = standing(tmp.path(), &[WORDS[0], "Violet"], Some(read));
        let queued = rt.said_conversations(key.member);
        std::thread::scope(|scope| {
            let copy = scope.spawn(|| rt.copy_said(&queued));
            let release = ready.recv_timeout(LIMIT).unwrap();
            let concurrent = rt.said_conversations(key.member);
            start(&rt);
            end_resume(&rt, key, false);
            std::fs::write(record, WORDS.join("\n")).unwrap();
            rt.copy_said(&concurrent);
            release.send(()).unwrap();
            copy.join().unwrap();
        });
        let saved = rt.board.ledger().said_of(key.member).unwrap();
        assert_eq!(saved[0].lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(), WORDS);
        assert_eq!(earlier_names(&rt, key.member), [Some("old".into())]);
    }

    #[derive(Debug, Default, PartialEq)]
    struct OldHistory {
        copies: usize,
        lines: Vec<String>,
        archives: Vec<Option<String>>,
        text: (usize, Vec<&'static str>),
        items: (usize, Vec<&'static str>),
    }

    // Snapshot storage before History can refresh it. Include missing-only copy rows.
    fn old_history(rt: &Arc<BoardRuntime>, project: &str, member: i64) -> OldHistory {
        let ledger = rt.board.ledger();
        let saved = ledger.said_of(member).unwrap();
        let old = saved.iter().filter(|c| c.conversation == "old");
        let copies = old.clone().count();
        let lines = old.flat_map(|c| c.lines.iter().map(|line| line.text.clone())).collect();
        let earlier = earlier_names(rt, member);
        let call = BoardCall::History {
            message_id: None,
            of: Some("chief".into()),
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: Some(50),
            participant: None,
            dialogue: false,
        };
        let BoardReply::History { text, items, .. } = rt.handle(None, Some(project), None, None, call).unwrap() else {
            panic!("expected history");
        };
        let item_text = items.iter().map(|item| item.text.as_str()).collect::<Vec<_>>().join("\n");
        let rendered = |view: &str| {
            let hits = view
                .lines()
                .filter_map(|line| [WORDS[0], WORDS[1], "Violet"].into_iter().find(|word| line.ends_with(word)))
                .collect();
            (view.matches("original").count(), hits)
        };
        OldHistory { copies, lines, archives: earlier, text: rendered(&text), items: rendered(&item_text) }
    }

    fn complete_history() -> OldHistory {
        OldHistory {
            copies: 1,
            lines: WORDS.map(String::from).to_vec(),
            archives: vec![Some("old".into())],
            text: (1, WORDS.to_vec()),
            items: (1, WORDS.to_vec()),
        }
    }

    #[tokio::test]
    async fn a_late_copy_stays_out_of_a_replacement_project_with_the_same_member_id() {
        let tmp = tempfile::tempdir().unwrap();
        let (read, ready) = mpsc::channel();
        let (rt, key, _) = standing(tmp.path(), &WORDS, Some(read));
        let ledger = rt.board.ledger();
        let queued = rt.said_conversations(key.member);
        std::thread::scope(|scope| {
            let copy = scope.spawn(|| rt.copy_said(&queued));
            let release = ready.recv_timeout(LIMIT).unwrap();
            start(&rt);
            end_resume(&rt, key, false);
            assert!(ledger.conversation_of(key.member, None).unwrap().is_none());
            assert!(ledger.said_of(key.member).unwrap().is_empty());
            rt.handle(
                None,
                Some("p"),
                None,
                None,
                BoardCall::ProjectRemove { expected_store_id: None, allow_delete_store: None },
            )
            .unwrap();
            assert!(ledger.member(key.member).unwrap().is_none());
            let dir = tmp.path().join("replacement");
            std::fs::create_dir(&dir).unwrap();
            let call = BoardCall::ProjectStart {
                sessions: Vec::new(),
                dir: dir.to_string_lossy().into_owned(),
                name: None,
                members: vec![cf_proto::board::MemberSpec {
                    name: "chief".into(),
                    role: MemberRole::Chief,
                    harness: "local".into(),
                    model: None,
                    effort: None,
                    read: None,
                    args: vec![],
                    tier: None,
                    is_consensus_coordinator: false,
                    in_consensus: false,
                }],
                rules: None,
            };
            rt.handle(None, None, None, None, call).unwrap();
            let project = ledger.project_by_slug("replacement").unwrap().unwrap();
            let chief = ledger.member_by_name(project.id, "chief").unwrap().unwrap();
            assert_eq!(chief.id, key.member);
            assert!(ledger.said_of(chief.id).unwrap().is_empty());
            assert!(earlier_names(&rt, chief.id).is_empty());
            release.send(()).unwrap();
            copy.join().unwrap();
        });
        let first = old_history(&rt, "replacement", key.member);
        rt.copy_said(&queued);
        let retry = old_history(&rt, "replacement", key.member);
        assert_eq!([first, retry], [OldHistory::default(), OldHistory::default()], "first copy, queued retry");
    }

    #[tokio::test]
    async fn an_earlier_reader_that_sees_the_later_reply_keeps_it_after_retirement() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let (before, waiting) = mpsc::channel();
        let (after, read) = mpsc::channel();
        let harness = LocalRecord { before_read: Mutex::new(Some((before, Some(after)))), ..Default::default() };
        let (rt, key, record) = fixture(tmp.path(), &WORDS[..1], Arc::new(ManualClock::at(10_000)), harness);
        let ledger = rt.board.ledger();
        let queued = rt.said_conversations(key.member);
        std::thread::scope(|scope| {
            let copy = scope.spawn(|| rt.copy_said(&queued));
            let proceed = waiting.recv_timeout(LIMIT).unwrap();
            rt.copy_said(&rt.said_conversations(key.member));
            let saved = ledger.said_of(key.member).unwrap();
            assert_eq!(saved[0].lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), &WORDS[..1]);
            write!(std::fs::OpenOptions::new().append(true).open(&record).unwrap(), "\n{}", WORDS[1]).unwrap();
            proceed.send(()).unwrap();
            let release = read.recv_timeout(LIMIT).unwrap();
            std::fs::remove_file(record).unwrap();
            start(&rt);
            assert!(ledger.conversation_of(key.member, None).unwrap().is_none());
            assert_eq!(earlier_names(&rt, key.member), [Some("old".into())]);
            release.send(()).unwrap();
            copy.join().unwrap();
        });
        assert_eq!(old_history(&rt, "p", key.member), complete_history());
    }

    #[tokio::test]
    async fn a_later_reader_cannot_append_a_stale_draft_after_the_complete_reply() {
        let tmp = tempfile::tempdir().unwrap();
        let (before, waiting) = mpsc::channel();
        let (after, read) = mpsc::channel();
        let draft = [WORDS[0], "Violet"];
        let harness = LocalRecord {
            before_read: Mutex::new(Some((before, None))),
            pause_once: Mutex::new(Some((after, draft.join("\n")))),
        };
        let (rt, key, record) = fixture(tmp.path(), &draft, Arc::new(ManualClock::at(10_000)), harness);
        let queued = rt.said_conversations(key.member);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| rt.copy_said(&queued));
            let proceed = waiting.recv_timeout(LIMIT).unwrap();
            let concurrent = rt.said_conversations(key.member);
            let runtime = &rt;
            let stale = scope.spawn(move || runtime.copy_said(&concurrent));
            let release = read.recv_timeout(LIMIT).unwrap();
            std::fs::write(&record, WORDS.join("\n")).unwrap();
            proceed.send(()).unwrap();
            first.join().unwrap();
            let saved = rt.board.ledger().said_of(key.member).unwrap();
            assert_eq!(saved[0].lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), WORDS);
            std::fs::remove_file(record).unwrap();
            start(&rt);
            assert_eq!(earlier_names(&rt, key.member), [Some("old".into())]);
            release.send(()).unwrap();
            stale.join().unwrap();
        });
        assert_eq!(old_history(&rt, "p", key.member), complete_history());
    }

    #[tokio::test]
    async fn a_queued_first_copy_cannot_supply_a_reused_name_in_a_new_lifetime() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, key, _) = standing(tmp.path(), &WORDS, None);
        let ledger = rt.board.ledger();
        let queued = rt.said_conversations(key.member);
        start(&rt);
        end_resume(&rt, key, false);
        ledger.conversation_set(key.member, None, "local", "old", 20_000).unwrap();
        rt.copy_said(&queued);
        assert!(earlier_names(&rt, key.member).is_empty());
        assert!(ledger.said_of(key.member).unwrap().is_empty());
        assert_eq!(ledger.conversation_began(key.member, None).unwrap(), Some(20_000));
    }

    #[tokio::test]
    async fn closing_during_resume_keeps_an_early_inbox_read_recoverable_once() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, key, _) = standing(tmp.path(), &WORDS, None);
        let ledger = rt.board.ledger();
        // Keep a synthetic slot live for Inbox. The launch fixture uses an immediate exit.
        let token = "rg-resume";
        ledger.run_grant_issue(token, key.member, None, 1, 10_000).unwrap();
        let mut live = dummy_live_pane("resume", token, Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
        live.started_on.0 = "local".into();
        live.took_up = Some(TakeUp { began_at_ms: Some(100), ..taken_up("old") });
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        ledger
            .message_add(
                &cf_ledger::NewMessage {
                    project_id: ledger.member(key.member).unwrap().unwrap().project_id,
                    to: Party::Member(key.member),
                    from: Party::Board,
                    task_id: None,
                    kind: cf_proto::MessageKind::Handover,
                    body: "Continue the handover",
                    reply_to: None,
                    subject_member_id: None,
                },
                10_000,
            )
            .unwrap();
        let id = rt.next_unread(key).unwrap();
        rt.handle(Some(token), Some("p"), None, None, BoardCall::Inbox).unwrap();
        assert_eq!(rt.next_unread(key), None);
        end_resume(&rt, key, true);
        assert_eq!(ledger.conversation_of(key.member, None).unwrap(), Some(("local".into(), "old".into())));
        let recover = || lifecycle::recover_cut_turn(&rt.board, key.member, None).unwrap();
        assert_eq!(recover(), Some(lifecycle::CutTurnRecovery::Requeued(id)));
        assert_eq!(recover(), None);
        assert_eq!(rt.next_unread(key), Some(id));
    }

    fn hire_again(ledger: &Ledger, project_id: i64) -> Member {
        ledger
            .member_add(
                &cf_ledger::NewMember {
                    project_id,
                    name: "chief",
                    role: MemberRole::Chief,
                    roles: &[],
                    tier: None,
                    harness: "local",
                    model: None,
                    model_name: None,
                    effort: None,
                    args: &[],
                    pass: "second-hire",
                },
                1,
            )
            .unwrap()
    }

    fn history_call(of: Option<&str>) -> BoardCall {
        BoardCall::History {
            message_id: None,
            of: of.map(str::to_owned),
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: None,
            participant: None,
            dialogue: false,
        }
    }

    #[tokio::test]
    async fn blocked_history_cannot_return_a_replacement_projects_words_or_use_a_revoked_grant() {
        for replace in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let (read, ready) = mpsc::channel();
            let (rt, key, file) = standing(tmp.path(), &WORDS, Some(read));
            let ledger = rt.board.ledger();
            let p = ledger.project_by_slug("p").unwrap().unwrap();
            let grant = "rg-history";
            ledger.run_grant_issue(grant, key.member, None, 1, 100).unwrap();
            std::thread::scope(|scope| {
                let request = scope.spawn(|| {
                    let token = (!replace).then_some(grant);
                    rt.handle(token, Some("p"), None, None, history_call(replace.then_some("chief")))
                });
                let release = ready.recv_timeout(LIMIT).unwrap();
                if replace {
                    rt.handle(
                        None,
                        Some("p"),
                        None,
                        None,
                        BoardCall::ProjectRemove { expected_store_id: None, allow_delete_store: None },
                    )
                    .unwrap();
                    // Even slug, directory, timestamps, IDs and the active name coincide.
                    let next = project_of(&rt, tmp.path(), "p");
                    assert_eq!(next.id, p.id);
                    assert_eq!(hire_again(ledger, next.id).id, key.member);
                    ledger.conversation_set(key.member, None, "local", "old", 100).unwrap();
                    std::fs::write(&file, "New project only").unwrap();
                    let BoardReply::History { text, items, .. } =
                        rt.handle(None, Some("p"), None, None, history_call(Some("chief"))).unwrap()
                    else {
                        panic!()
                    };
                    assert!(text.contains("New project only"));
                    assert!(items.iter().any(|i| i.text == "New project only"));
                } else {
                    ledger.run_grant_revoke_token(grant, 101).unwrap();
                }
                release.send(()).unwrap();
                assert!(matches!(request.join().unwrap(), Err(BoardError::Refused(_) | BoardError::NotAllowed(_))));
            });
            if replace {
                let saved = ledger.said_of(key.member).unwrap();
                assert_eq!(saved.len(), 1);
                assert_eq!(saved[0].lines.len(), 1);
                assert_eq!(saved[0].lines[0].text, "New project only");
            }
        }
    }

    #[tokio::test]
    async fn cancelled_worker_removed_between_copies_only_cleans_its_own_unused_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let harness = Arc::new(LocalRecord::default());
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![harness.clone()]);
        let p = project_with_chief(&rt, tmp.path(), "p");
        let ledger = rt.board.ledger();
        let mut cases = Vec::new();
        for (i, case) in ["unused", "rehired", "active", "launching"].into_iter().enumerate() {
            let name = format!("w{}", i + 1);
            let w = member_on(&rt, &p, &name, MemberRole::Worker, "local", None);
            let task = task_after(&rt, &p, None);
            let key = PaneKey { member: w.id, task: Some(task) };
            ledger.task_set_assignee(task, Some(w.id), 100).unwrap();
            ledger.task_set_state(task, cf_proto::TaskState::Working, 100).unwrap();
            ledger.conversation_set(w.id, Some(task), "local", case, 100).unwrap();
            let record = Path::new(&p.dir).join(case);
            std::fs::write(&record, WORDS.join("\n")).unwrap();
            let dir = rt.launch_dir(&p, &w, key);
            std::fs::create_dir_all(&dir).unwrap();
            let marker = dir.join("role");
            std::fs::write(&marker, case).unwrap();
            // The task has no remaining terminal. Observe the actual cleanup job's lifetime.
            assert!(!rt.slots().contains_key(&key));
            let pending = rt.active_copy(key).unwrap();
            let call = BoardCall::TaskCancel { task_id: cf_proto::board::task_label(task), reason: None };
            rt.handle(None, Some("p"), None, None, call).unwrap();
            let first = said_copy_of(&rt, w.id, case, LIMIT).await.unwrap();
            assert_eq!(first.lines.len(), 2);
            assert!(marker.exists() && Arc::strong_count(&pending) > 1);
            let remove = BoardCall::MemberRemove { name: name.clone() };
            rt.handle(None, Some("p"), None, None, remove).unwrap();
            assert!(ledger.member(w.id).unwrap().unwrap().left);
            std::fs::write(record, "Private rewrite").unwrap();
            match case {
                "rehired" => {
                    let add = BoardCall::MemberAdd {
                        session_id: None,
                        name,
                        role: MemberRole::Worker,
                        tier: Some(Tier::Standard),
                        harness: "local".into(),
                        model: None,
                        effort: None,
                        read: None,
                        args: Vec::new(),
                        is_consensus_coordinator: false,
                        in_consensus: false,
                    };
                    rt.handle(None, Some("p"), None, None, add).unwrap();
                    let new = ledger.member(w.id).unwrap().unwrap();
                    assert!(!new.left && new.pass != w.pass);
                }
                "active" => {
                    let mut live = dummy_live_pane("other", "rg", Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
                    live.launch_dir = dir;
                    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
                }
                "launching" => {
                    rt.slots().insert(key, TerminalSlot { launching_dir: Some(dir), ..Default::default() });
                }
                _ => {}
            }
            cases.push((case, w.id, marker, first, Arc::downgrade(&pending)));
        }
        let (signal, _ready) = mpsc::channel();
        *harness.before_read.lock().unwrap() = Some((signal, None));
        tokio::time::timeout(LIMIT, async {
            while cases.iter().any(|(_, _, _, _, job)| job.strong_count() > 0) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert!(harness.before_read.lock().unwrap().is_some(), "no further record lookup");
        for (case, id, marker, first, _) in cases {
            assert_eq!(ledger.said_of(id).unwrap(), [first]);
            assert_eq!(marker.exists(), case != "unused", "{case}");
        }
    }

    #[tokio::test]
    async fn a_rehire_keeps_committed_history_but_old_archive_and_task_retries_write_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, key, file) = standing(tmp.path(), &WORDS, None);
        let ledger = rt.board.ledger();
        let p = ledger.project_by_slug("p").unwrap().unwrap();
        rt.copy_said(&rt.said_conversations(key.member));
        ledger
            .earlier_conversation_add(
                key.member,
                &cf_ledger::EarlierConversation {
                    harness: "local".into(),
                    name: Some("old".into()),
                    model: None,
                    effort: None,
                    began_at_ms: Some(100),
                    ended_at_ms: 200,
                    cut: false,
                    task_id: None,
                    origin_thread: None,
                },
            )
            .unwrap();
        ledger.conversation_forget(key.member, None).unwrap();
        let task = ledger.task_add(p.id, "Continue", "Details", 300).unwrap();
        ledger.conversation_set(key.member, Some(task.id), "local", "absent", 300).unwrap();
        let queued = rt.said_conversations(key.member);
        assert_eq!(queued.len(), 2);
        let before = ledger.said_of(key.member).unwrap();
        ledger.member_leave(key.member, 400).unwrap();
        std::fs::write(&file, "Rewrite after removal").unwrap();
        rt.copy_said(&queued);
        assert_eq!(ledger.said_of(key.member).unwrap(), before);
        assert_eq!(hire_again(ledger, p.id).id, key.member);
        rt.copy_said(&queued);
        assert_eq!(ledger.said_of(key.member).unwrap(), before);
        let BoardReply::History { text, .. } =
            rt.handle(None, Some("p"), None, None, history_call(Some("chief"))).unwrap()
        else {
            panic!()
        };
        assert!(text.contains("Rewrite after removal"));
        for word in WORDS {
            assert_eq!(text.matches(word).count(), 1);
        }
    }

    #[tokio::test]
    async fn overlapping_rewrites_commit_in_capture_order_even_when_the_new_record_is_shorter() {
        let tmp = tempfile::tempdir().unwrap();
        let (read, ready) = mpsc::channel();
        let (rt, key, file) = standing(tmp.path(), &WORDS, Some(read));
        let queued = rt.said_conversations(key.member);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| rt.copy_said(&queued));
            let release = ready.recv_timeout(LIMIT).unwrap();
            for record in [format!("{}\nBlue.", WORDS[0]), WORDS[0].into(), format!("{}\nDone.", WORDS[0])] {
                std::fs::write(&file, record).unwrap();
                rt.copy_said(&rt.said_conversations(key.member));
            }
            release.send(()).unwrap();
            first.join().unwrap();
        });
        let saved = rt.board.ledger().said_of(key.member).unwrap();
        assert_eq!(
            saved[0].lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
            [WORDS[0], WORDS[1], "Blue.", "Done."]
        );
    }
}

/// CID-06: conversation proof on the command door (`Proof::Call`, `Proof::Prompt`, root rollout
/// validation, non-proving sources, newer link connection voiding, and A -> B -> A).
#[cfg(unix)]
pub(super) mod codex_thread_proof {
    use super::*;
    use crate::board::member_link::fixture;
    use cf_engine::telling::PERSON_QUIET_MS;
    use cf_engine::{Hold, Outcome, Step};

    pub fn write_rollout(home: &Path, id: &str, cwd: &str, extra_payload: &str) -> PathBuf {
        let day = home.join(".codex/sessions/2026/12/15");
        std::fs::create_dir_all(&day).unwrap();
        let path = day.join(format!("rollout-2026-12-15T10-00-00-{id}.jsonl"));
        let line = format!(
            "{{\"timestamp\":\"2026-12-15T10:00:00.000Z\",\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":{}{extra_payload}}}}}\n",
            serde_json::to_string(cwd).unwrap()
        );
        std::fs::write(&path, line).unwrap();
        path
    }

    fn command_pane(team: &fixture::Team, name: &str) -> fixture::Pane {
        let pane = team.spawn(name, MemberRole::Chief);
        let door = DeliveryDoor::Command {
            program: "synthetic".into(),
            args: vec!["{session}".into(), "{line}".into()],
            enter_after_ms: 300,
            taken_within_ms: 30_000,
        };
        let mut slots = team.rt.slots();
        let live = slots.get_mut(&pane.key).unwrap().live.as_mut().unwrap();
        live.door = door;
        live.telling = Telling::new(way_of(&live.door), 0, 0);
        live.telling.status(0, Some(ProgramState::Idle));
        live.session_slot = Some((pane.key.task, "codex".into()));
        live.link.as_mut().unwrap().writes = Some(Default::default());
        pane
    }

    fn actions(rt: &BoardRuntime, key: PaneKey) -> Vec<Step> {
        rt.slots()[&key]
            .live
            .as_ref()
            .unwrap()
            .link
            .as_ref()
            .unwrap()
            .writes
            .as_ref()
            .unwrap()
            .actions
            .iter()
            .map(|(step, _)| step.clone())
            .collect()
    }

    #[tokio::test]
    async fn cid06_bound_call_proves_root_and_newer_connection_voids_and_switch_keeps_proof() {
        let tmp = tempfile::tempdir().unwrap();
        let team = fixture::Team::new(tmp.path());
        let pane = command_pane(&team, "chief");
        a_turn_that_proves_nothing(&team, &pane);
        let (scope1, conn1) = team.ready(&pane);
        write_rollout(tmp.path(), "root-1", "/work/demo", r#","source":"cli""#);
        write_rollout(tmp.path(), "root-2", "/work/demo", r#","source":"cli""#);
        // Mark pane touched so only a proven Step::Run can ever be emitted (never TypeLine).
        team.rt.slots().get_mut(&pane.key).unwrap().live.as_mut().unwrap().telling.keys(0, b"\x1b[B");
        let after_quiet = UptimeMs(PERSON_QUIET_MS + 1);

        // Before proof: nothing dispatched, ThreadUnconfirmed.
        team.rt.step_at(pane.key, || after_quiet);
        assert!(actions(&team.rt, pane.key).is_empty());
        assert_eq!(
            team.rt.slots()[&pane.key].live.as_ref().unwrap().telling.held(after_quiet.as_u64(), Some(1)),
            Some(Hold::ThreadUnconfirmed)
        );

        // Bound call on ready line proves root-1 and records conn1.id.
        team.rt
            .handle_member(&scope1, Some(&pane.pass), None, Some("root-1"), None, BoardCall::Show { tasks: None })
            .unwrap();
        {
            let slots = team.rt.slots();
            let live = slots[&pane.key].live.as_ref().unwrap();
            assert!(live.telling.thread_fresh());
            assert_eq!(live.proof_conn, Some(conn1.id));
        }

        // A newer connection becoming Ready voids the earlier proof and clears proof_conn.
        let (scope2, conn2) = team.ready(&pane);
        {
            let slots = team.rt.slots();
            let live = slots[&pane.key].live.as_ref().unwrap();
            assert!(!live.telling.thread_fresh());
            assert_eq!(live.proof_conn, None);
        }
        team.rt.step_at(pane.key, || after_quiet);
        assert!(actions(&team.rt, pane.key).is_empty(), "voided proof must not dispatch");

        // Bound call on conn2 naming a NEW root thread (switching from ledger's saved "root-1"
        // to "root-2") archives "root-1" AND preserves the fresh proof for "root-2".
        team.rt
            .handle_member(&scope2, Some(&pane.pass), None, Some("root-2"), None, BoardCall::Show { tasks: None })
            .unwrap();
        let sel = {
            let slots = team.rt.slots();
            let live = slots[&pane.key].live.as_ref().unwrap();
            assert!(live.telling.thread_fresh(), "switch cleanup must preserve the fresh proof");
            assert_eq!(live.proof_conn, Some(conn2.id));
            live.telling.selection()
        };
        let head = team.rt.next_unread(pane.key).unwrap();
        team.rt.step_at(pane.key, || after_quiet);
        assert_eq!(actions(&team.rt, pane.key), [Step::Run { session: "root-2".into(), upto: head, selection: sel }]);
        assert!(team.rt.board.ledger().reminder_of(pane.key.member, pane.key.task).unwrap().is_some());
    }

    /// A terminal the person has a hand in, its conversation on disk, and something waiting for it.
    fn touched(tmp: &Path, conversations: &[&str]) -> (fixture::Team, fixture::Pane) {
        let team = fixture::Team::new(tmp);
        let pane = command_pane(&team, "chief");
        for name in conversations {
            write_rollout(tmp, name, "/work/demo", r#","source":"cli""#);
        }
        with_telling(&team, &pane, |telling| telling.keys(0, b"\x1b[B"));
        (team, pane)
    }

    fn with_telling<T>(team: &fixture::Team, pane: &fixture::Pane, change: impl FnOnce(&mut Telling) -> T) -> T {
        change(&mut team.rt.slots().get_mut(&pane.key).unwrap().live.as_mut().unwrap().telling)
    }

    fn reports(team: &fixture::Team, pane: &fixture::Pane, at: u64, state: ProgramState) {
        with_telling(team, pane, |telling| telling.status(at, Some(state)));
    }

    /// Without one, a touched terminal is started again instead (`T-3533`).
    fn a_turn_that_proves_nothing(team: &fixture::Team, pane: &fixture::Pane) {
        reports(team, pane, 0, ProgramState::Working);
        reports(team, pane, 0, ProgramState::Done);
    }

    /// The hook of a prompt, run with its terminal's own pass.
    fn prompt_in(team: &fixture::Team, pane: &fixture::Pane, session: &str, call: BoardCall) {
        team.rt.handle(Some(&pane.pass), None, Some(session), None, call).unwrap();
    }

    fn fresh(team: &fixture::Team, pane: &fixture::Pane) -> bool {
        with_telling(team, pane, |telling| telling.thread_fresh())
    }

    fn saved(team: &fixture::Team, pane: &fixture::Pane) -> Option<String> {
        team.rt.board.ledger().conversation_of(pane.key.member, None).unwrap().map(|(_, name)| name)
    }

    const AS_A_TURN_STARTS: BoardCall =
        BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: false };
    const AS_A_SESSION_STARTS: BoardCall =
        BoardCall::TeamNews { told: None, compacted: false, starts: true, ends: false };

    /// The person's own turn, in which the agent calls nothing of the board's, is enough: the message goes
    /// to the conversation that turn's hook named, whatever `notify` of theirs Codex runs as it ends.
    #[tokio::test]
    async fn cid06_a_prompts_hook_proves_the_conversation_its_turn_runs_in() {
        for hook in [BoardCall::Started, AS_A_TURN_STARTS, AS_A_SESSION_STARTS] {
            let tmp = tempfile::tempdir().unwrap();
            let (team, pane) = touched(tmp.path(), &["root-1", "root-2"]);
            let _conn = team.ready(&pane);
            // Not between turns, and of no other pass: neither proven nor written down.
            prompt_in(&team, &pane, "root-1", hook.clone());
            assert!(!fresh(&team, &pane) && saved(&team, &pane).is_none());
            reports(&team, &pane, 200, ProgramState::Working);
            prompt_in(&team, &pane, "root-1", hook.clone());
            assert!(fresh(&team, &pane));
            assert_eq!(saved(&team, &pane).as_deref(), Some("root-1"));
            reports(&team, &pane, 500, ProgramState::Done);
            let later = UptimeMs(PERSON_QUIET_MS + 1_000);
            let selection = with_telling(&team, &pane, |telling| telling.selection());
            let upto = team.rt.next_unread(pane.key).unwrap();
            team.rt.step_at(pane.key, || later);
            assert_eq!(actions(&team.rt, pane.key), [Step::Run { session: "root-1".into(), upto, selection }]);
        }
    }

    /// `/new` typed in a turn: the conversation left runs on, and its hooks come behind the one shown. They
    /// prove nothing, and the one shown stays the one to come back to.
    #[tokio::test]
    async fn cid06_a_hook_of_a_conversation_left_proves_nothing_and_is_not_written_down() {
        let tmp = tempfile::tempdir().unwrap();
        let (team, pane) = touched(tmp.path(), &["left", "shown"]);
        let _conn = team.ready(&pane);
        reports(&team, &pane, 200, ProgramState::Working);
        prompt_in(&team, &pane, "left", BoardCall::Started);
        with_telling(&team, &pane, |telling| {
            telling.keys(300, b"/new");
            telling.keys(300, b"\r");
        });
        reports(&team, &pane, 310, ProgramState::Idle);
        reports(&team, &pane, 400, ProgramState::Working);
        prompt_in(&team, &pane, "shown", BoardCall::Started);
        assert!(fresh(&team, &pane));
        reports(&team, &pane, 500, ProgramState::Done);
        // What was queued there is taken up only once its own turn ends. Its hook may have news to hand on,
        // and says so in a call of its own.
        let handed_on = BoardCall::TeamNews { told: Some("r-1".into()), compacted: false, starts: false, ends: false };
        // So does the hook of a compaction there.
        let compacts = |starts| BoardCall::TeamNews { told: None, compacted: true, starts, ends: false };
        let hooks =
            [BoardCall::Started, AS_A_TURN_STARTS, AS_A_SESSION_STARTS, handed_on, compacts(true), compacts(false)];
        let shown_stands = |when: &str| {
            for hook in &hooks {
                prompt_in(&team, &pane, "left", hook.clone());
                assert!(fresh(&team, &pane), "{when}: {hook:?}");
                assert_eq!(saved(&team, &pane).as_deref(), Some("shown"), "{when}: {hook:?}");
            }
        };
        shown_stands("between turns");
        // Nor is any of it kept for the turn that comes next: that one is still of the conversation shown.
        reports(&team, &pane, 600, ProgramState::Working);
        assert!(fresh(&team, &pane));
        let (known, named) = with_telling(&team, &pane, |telling| {
            (telling.known_session().map(str::to_owned), telling.turn_session().map(str::to_owned))
        });
        assert_eq!((known.as_deref(), named), (Some("shown"), None));
        assert_eq!(saved(&team, &pane).as_deref(), Some("shown"));
        for hook in &hooks[3..] {
            prompt_in(&team, &pane, "left", hook.clone());
            assert!(fresh(&team, &pane), "in a turn: {hook:?}");
            assert_eq!(saved(&team, &pane).as_deref(), Some("shown"), "in a turn: {hook:?}");
        }
        // In a turn of the one shown, nobody can tell which of the two it is.
        prompt_in(&team, &pane, "left", BoardCall::Started);
        prompt_in(&team, &pane, "shown", BoardCall::Started);
        reports(&team, &pane, 700, ProgramState::Done);
        assert!(!fresh(&team, &pane));
        team.rt.step_at(pane.key, || UptimeMs(PERSON_QUIET_MS + 1_000));
        assert!(actions(&team.rt, pane.key).is_empty());
    }

    /// The conversation left at work calls the board on the link of the one shown, until that one has its
    /// own, and its hooks come late. Where both name themselves in a turn, nothing is queued to either,
    /// whichever came first and however often it calls: the next turn tells, or a command of the person's.
    #[tokio::test]
    async fn cid06_a_conversation_left_takes_over_neither_a_calls_proof_nor_a_hooks() {
        let hooks = [BoardCall::Started, AS_A_TURN_STARTS, AS_A_SESSION_STARTS];
        for ((first, other, call_first), hook) in
            [("shown", "left", true), ("shown", "left", false), ("left", "shown", true)]
                .into_iter()
                .flat_map(|order| hooks.each_ref().map(|hook| (order, hook.clone())))
        {
            let case = format!("{first} first, by a call: {call_first}, {hook:?}");
            let tmp = tempfile::tempdir().unwrap();
            let (team, pane) = touched(tmp.path(), &["left", "shown"]);
            let (scope, conn) = team.ready(&pane);
            let names = |session: &str, by_a_call: bool| {
                if by_a_call {
                    let show = BoardCall::Show { tasks: None };
                    team.rt.handle_member(&scope, Some(&pane.pass), None, Some(session), None, show).unwrap();
                } else {
                    prompt_in(&team, &pane, session, hook.clone());
                }
            };
            let proof_conn = || team.rt.slots()[&pane.key].live.as_ref().unwrap().proof_conn;
            let stands = || (fresh(&team, &pane), saved(&team, &pane).unwrap());
            reports(&team, &pane, 200, ProgramState::Working);
            // Named again by either, it is no other.
            for by_a_call in [call_first, !call_first, call_first] {
                names(first, by_a_call);
                assert_eq!(stands(), (true, first.to_owned()), "{case}");
            }
            names(other, !call_first);
            assert_eq!((stands(), proof_conn()), ((false, first.to_owned()), None), "{case}");
            let later = UptimeMs(PERSON_QUIET_MS + 1_000);
            let head = team.rt.next_unread(pane.key);
            let none_is_told = || {
                for (session, by_a_call) in [(first, true), (other, true), (first, false), (first, true)] {
                    names(session, by_a_call);
                    assert_eq!((stands(), proof_conn()), ((false, first.to_owned()), None), "{case}");
                }
                team.rt.step_at(pane.key, || later);
                assert!(actions(&team.rt, pane.key).is_empty(), "{case}");
            };
            none_is_told();
            reports(&team, &pane, 500, ProgramState::Done);
            none_is_told();
            let held = with_telling(&team, &pane, |telling| telling.held(later.as_u64(), head));
            assert_eq!(held, Some(Hold::ThreadUnconfirmed), "{case}");

            // The next turn is of the one that names itself in it, also the one gone back to (`/resume`).
            reports(&team, &pane, later.as_u64(), ProgramState::Working);
            names(other, true);
            assert_eq!((stands(), proof_conn()), ((true, other.to_owned()), Some(conn.id)), "{case}");
            reports(&team, &pane, later.as_u64() + 1, ProgramState::Done);
            // Its call between turns, now that one is proven, takes nothing back.
            names(first, true);
            assert_eq!((stands(), proof_conn()), ((true, other.to_owned()), Some(conn.id)), "{case}");
            team.rt.step_at(pane.key, || UptimeMs(later.as_u64() + PERSON_QUIET_MS));
            let selection = with_telling(&team, &pane, |telling| telling.selection());
            let run = Step::Run { session: other.into(), upto: head.unwrap(), selection };
            assert_eq!(actions(&team.rt, pane.key), [run], "{case}");
        }
    }

    /// A member `me` on Codex, its program a script that waits, in a project `p`.
    fn codex_member(home: &Path, role: MemberRole) -> (Arc<BoardRuntime>, cf_ledger::Project, Member) {
        let rt = crate::board::tests::external_sessions::runtime(home);
        let program = home.join("bin/codex");
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, "#!/bin/sh\nread -r line\n").unwrap();
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let project = project_of(&rt, home, "p");
        let member = member_on(&rt, &project, "me", role, "codex", None);
        (rt, project, member)
    }

    /// Saves the rules of `p`: for everyone, for `role` and for who coordinates a consensus.
    fn save_rules(rt: &Arc<BoardRuntime>, role: MemberRole, [all, its, coordinator]: [&str; 3]) {
        let BoardReply::ThreadRules { settings, .. } =
            rt.handle(None, Some("p"), None, None, BoardCall::ThreadRulesGet).unwrap()
        else {
            panic!("expected ThreadRules");
        };
        let rules = BoardCall::ThreadRulesSet {
            expected_revision: settings.revision,
            all: all.to_owned(),
            roles: vec![cf_proto::RoleRules { role, text: its.to_owned() }],
            consensus_coordinator: coordinator.to_owned(),
        };
        rt.handle(None, Some("p"), None, None, rules).unwrap();
    }

    /// What the hook of a start of `session`, or of one just compacted, is given, and the revision of it.
    fn start_hook(
        rt: &Arc<BoardRuntime>,
        grant: &str,
        session: &str,
        told: Option<String>,
        compacted: bool,
    ) -> (String, Option<String>) {
        let news = BoardCall::TeamNews { told, compacted, starts: true, ends: false };
        match rt.handle(Some(grant), None, Some(session), None, news).unwrap() {
            BoardReply::TeamNews { news, revision } => (news.unwrap_or_default(), revision),
            other => panic!("expected TeamNews, got {other:?}"),
        }
    }

    /// Codex's launch counts on the hook of its start to give a conversation taken up its role. It takes
    /// into account all the host says there: an imported session starts only where that hook is given the
    /// role whole, and never with a pointer to it in its place.
    #[tokio::test]
    async fn an_imported_session_starts_only_where_its_start_hook_is_given_the_whole_role() {
        use cf_harness::session_role::{fits_a_hook, ANSWER_MOST, BRIEF_REPLACES_EARLIER};
        const ID: &str = "01a27925-0900-7abc-8000-0123456789ab";
        assert_eq!(BRIEF_REPLACES_EARLIER, text::BRIEF_REPLACES_EARLIER);
        let tmp = tempfile::tempdir().unwrap();
        let home = cf_base::paths::canonical(tmp.path()).unwrap();
        let (rt, project, counsel) = codex_member(&home, MemberRole::Counsel);
        let ledger = rt.board.ledger();
        ledger.member_set_consensus(counsel.id, true, false).unwrap();
        let counsel = ledger.member(counsel.id).unwrap().unwrap();
        let key = PaneKey::own(counsel.id);
        write_rollout(&home, ID, &project.dir, "");
        ledger.external_session_set(counsel.id, &rt.probe_session(&project.dir, "codex", &[], ID).unwrap()).unwrap();
        ledger.conversation_set(counsel.id, None, "codex", ID, 10).unwrap();

        // The most a block of rules holds, which takes twice that in an answer; and one that takes `bytes`.
        let quotes = "\"".repeat(2_500);
        let saves = |bytes: usize| {
            let last = "\"".repeat(bytes / 2) + &"x".repeat(bytes % 2);
            save_rules(&rt, MemberRole::Counsel, [&quotes, &quotes, &last]);
        };
        let fits = |bytes: usize| {
            saves(bytes);
            let brief = rt.brief_of(&counsel, key).whole();
            fits_a_hook(&format!("{}\n\n{brief}", text::BRIEF_REPLACES_EARLIER), false, ANSWER_MOST)
        };
        let (mut most, mut past) = (1, 5_000);
        assert!(fits(most) && !fits(past));
        while past - most > 1 {
            let half = (most + past) / 2;
            *(if fits(half) { &mut most } else { &mut past }) = half;
        }
        // With that sentence left out of account, the last two would start, and be given a pointer. A launch
        // names the team as well, which the host gives apart: room for that is left before the edge.
        for (bytes, starts) in [(most - 200, true), (past, false), (most + 100, false)] {
            saves(bytes);
            let check = rt.check_conversation_off_turn(key).unwrap();
            match rt.try_start(&counsel, key, None, &check) {
                Ok((live, _pane)) => {
                    assert!(starts, "{bytes} of {most}");
                    let grant = live.grant.clone();
                    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
                    let (said, _) = start_hook(&rt, &grant, ID, None, false);
                    assert!(said.starts_with(text::BRIEF_REPLACES_EARLIER) && said.contains("You are **@me**"));
                    rt.slots().remove(&key);
                }
                Err(why) => assert!(!starts && why.contains("Shorten the rules"), "{bytes} of {most}: {why}"),
            }
        }
    }

    /// Codex keeps nothing of what a hook gave as it compacts a conversation, and goes on from the
    /// launch's own instructions. Taken up on a role those have no room for, it is told that by the hook of
    /// its start, and again by the one that follows a compaction. One they hold is not told twice.
    #[tokio::test]
    async fn a_conversation_taken_up_on_a_long_role_is_told_it_again_once_compacted() {
        for (rules, again) in [(0, false), (2_500, true)] {
            let tmp = tempfile::tempdir().unwrap();
            let home = cf_base::paths::canonical(tmp.path()).unwrap();
            let (rt, project, chief) = codex_member(&home, MemberRole::Chief);
            let quotes = "\"".repeat(rules);
            save_rules(&rt, MemberRole::Chief, [&quotes, &quotes, ""]);
            write_rollout(&home, "thread-1", &project.dir, "");
            rt.board.ledger().conversation_set(chief.id, None, "codex", "thread-1", 10).unwrap();

            let key = PaneKey::own(chief.id);
            let (live, _pane) = rt.try_start(&chief, key, None, &lifecycle::ConvCheck::Unchecked).unwrap();
            assert_eq!(live.took_up.as_ref().map(|old| old.name.as_str()), Some("thread-1"));
            let grant = live.grant.clone();
            rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
            let asks = |told, compacted| start_hook(&rt, &grant, "thread-1", told, compacted);
            let role = "You are **@me**";
            let (said, revision) = asks(None, false);
            assert!(said.contains(role), "{rules}: {said}");
            asks(revision, false);
            assert!(!asks(None, false).0.contains(role), "{rules}: told once");
            assert_eq!(asks(None, true).0.contains(role), again, "{rules}");
        }
    }

    /// A terminal the person touched before any turn, whose board link is yet to come up: it may come only
    /// with the turn that nothing but the board's line would begin. It is started again on that line all
    /// the same, and nothing is typed or run in it. One with the line in its prompt is left as it is, for
    /// the person to enter or clear it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_touched_terminal_is_started_again_before_its_board_link_is_up() {
        const CLICK: &[u8] = b"\x1b[<0;3;3M\x1b[<0;3;3m";
        let cases: [(bool, &[&[u8]], bool); 5] = [
            (false, &[CLICK], true),
            (true, &[CLICK], false),
            // What they wrote, what they sent, and the conversation they asked for.
            (false, &[CLICK, b"half a thought"], false),
            (false, &[CLICK, b"do this", b"\r"], false),
            (false, &[b"/new", b"\r"], false),
        ];
        for (line_in_prompt, keys, again) in cases {
            let case = format!("line in its prompt: {line_in_prompt}, {keys:?}");
            let tmp = tempfile::tempdir().unwrap();
            let team = fixture::Team::new(tmp.path());
            let pane = command_pane(&team, "chief");
            let head = team.rt.next_unread(pane.key).unwrap();
            if line_in_prompt {
                team.rt.step_at(pane.key, || UptimeMs(0));
            }
            let typed = if line_in_prompt { vec![Step::TypeLine { upto: head }] } else { Vec::new() };
            assert_eq!(actions(&team.rt, pane.key), typed, "{case}");
            for keys in keys {
                team.rt.write_person_input_at(pane.handle.pane_id(), keys, || UptimeMs(1)).unwrap();
            }
            let pending = |live: &LivePane| live.link.as_ref().unwrap().state == fixture::State::Pending;
            let runs = || team.rt.slots()[&pane.key].live.as_ref().map(pending);
            team.rt.step_at(pane.key, || UptimeMs(PERSON_QUIET_MS));
            assert_eq!(runs(), Some(true), "{case}: the person may be at it");
            assert_eq!(actions(&team.rt, pane.key), typed, "{case}");
            team.rt.step_at(pane.key, || UptimeMs(PERSON_QUIET_MS + 1));
            assert_eq!(runs(), (!again).then_some(true), "{case}");
            if again {
                let ended = || !pane.handle.snapshot().alive;
                tokio::time::timeout(teardown::PATIENCE, async {
                    while !ended() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("ended, to be started again");
            } else {
                assert_eq!(actions(&team.rt, pane.key), typed, "{case}");
            }
        }
    }

    /// A hook that names a conversation of which nothing can be read on disk: it may be a sub-agent's, or
    /// one beside the terminal's own, and is as if it had not come.
    #[tokio::test]
    async fn cid06_a_hook_of_a_conversation_that_cannot_be_read_says_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let (team, pane) = touched(tmp.path(), &["root-1"]);
        let _conn = team.ready(&pane);
        let unread = write_rollout(tmp.path(), "unread", "/work/demo", "");
        std::fs::write(unread, b"\xff\xfe").unwrap();
        for turn in [false, true] {
            if turn {
                reports(&team, &pane, 200, ProgramState::Working);
                prompt_in(&team, &pane, "root-1", BoardCall::Started);
            }
            let before = (fresh(&team, &pane), saved(&team, &pane));
            assert_eq!(before, (turn, turn.then(|| "root-1".to_owned())));
            for session in ["nowhere", "unread"] {
                for hook in [BoardCall::Started, AS_A_TURN_STARTS, AS_A_SESSION_STARTS] {
                    prompt_in(&team, &pane, session, hook.clone());
                    let after = (fresh(&team, &pane), saved(&team, &pane));
                    assert_eq!(after, before, "{session}, turn {turn}: {hook:?}");
                }
            }
        }
    }

    /// `/side` opens a conversation beside the terminal's own, with a record of its own on disk (Codex
    /// 0.180.0): what it asks the board, and its hooks, say nothing of the one to write to.
    #[tokio::test]
    async fn cid06_a_side_conversation_is_neither_proven_nor_written_down() {
        let tmp = tempfile::tempdir().unwrap();
        let (team, pane) = touched(tmp.path(), &["root-1"]);
        let beside = r#","source":"cli","thread_source":"tui_side_chat","forked_from_id":"root-1""#;
        write_rollout(tmp.path(), "side-1", "/work/demo", beside);
        let (scope, _conn) = team.ready(&pane);
        let look = |session| {
            let show = BoardCall::Show { tasks: None };
            team.rt.handle_member(&scope, Some(&pane.pass), None, Some(session), None, show).unwrap();
        };
        look("root-1");
        with_telling(&team, &pane, |telling| {
            telling.keys(100, b"/side what is this");
            telling.keys(100, b"\r");
        });
        reports(&team, &pane, 200, ProgramState::Working);
        prompt_in(&team, &pane, "side-1", AS_A_SESSION_STARTS);
        look("side-1");
        reports(&team, &pane, 500, ProgramState::Done);
        assert!(!fresh(&team, &pane));
        assert_eq!(saved(&team, &pane).as_deref(), Some("root-1"));
        look("root-1");
        assert!(fresh(&team, &pane));
    }

    /// The board's server may be up only after the first prompt went in (Codex waits a second for it). That
    /// first connection takes nothing back; one after it does.
    #[tokio::test]
    async fn cid06_a_server_slow_to_start_leaves_the_first_turns_proof() {
        let tmp = tempfile::tempdir().unwrap();
        let (team, pane) = touched(tmp.path(), &["root-1"]);
        reports(&team, &pane, 200, ProgramState::Working);
        prompt_in(&team, &pane, "root-1", BoardCall::Started);
        for (stands, state) in [(true, ProgramState::Done), (false, ProgramState::Done)] {
            reports(&team, &pane, 500, state);
            let _conn = team.ready(&pane);
            assert_eq!(fresh(&team, &pane), stands);
        }
    }

    #[tokio::test]
    async fn cid06_non_proving_sources_only_hear_and_never_authorize_run() {
        let tmp = tempfile::tempdir().unwrap();
        let team = fixture::Team::new(tmp.path());
        let pane = command_pane(&team, "chief");
        let (scope, _conn) = team.ready(&pane);
        write_rollout(tmp.path(), "root-ok", "/work/demo", r#","source":"cli""#);
        write_rollout(tmp.path(), "sub-source", "/work/demo", r#","source":{"subagent":{"parent":"root-ok"}}"#);
        write_rollout(tmp.path(), "sub-parent", "/work/demo", r#","parent_thread_id":"root-ok""#);
        // Compressed .zst-only rollout must not prove a live thread.
        let zst_path = tmp.path().join(".codex/sessions/2026/12/15/rollout-2026-12-15T10-00-00-zst-only.jsonl.zst");
        std::fs::write(&zst_path, b"not-uncompressed").unwrap();

        // Touch the pane, after a turn that proved nothing, so only a proven thread can dispatch anything.
        a_turn_that_proves_nothing(&team, &pane);
        team.rt.slots().get_mut(&pane.key).unwrap().live.as_mut().unwrap().telling.keys(0, b"\x1b[B");
        let later = UptimeMs(PERSON_QUIET_MS + 1);

        // 1. Saved ledger conversation + taken-up marker never prove.
        team.rt.board.ledger().conversation_set(pane.key.member, None, "codex", "root-ok", 1).unwrap();
        team.rt.slots().get_mut(&pane.key).unwrap().live.as_mut().unwrap().session_used = true;
        team.rt.step_at(pane.key, || later);
        assert!(actions(&team.rt, pane.key).is_empty(), "saved/taken-up name must never prove");

        // 2. Unbound non-Started call even with a valid root rollout only hears.
        team.rt.handle(Some(&pane.pass), None, Some("root-ok"), None, BoardCall::Show { tasks: None }).unwrap();
        assert!(!team.rt.slots()[&pane.key].live.as_ref().unwrap().telling.thread_fresh());

        // 3. Sub-agent rollouts, missing rollout, and .zst-only rollout never prove on bound call or hook.
        for bad in ["sub-source", "sub-parent", "missing-rollout", "zst-only"] {
            team.rt
                .handle_member(&scope, Some(&pane.pass), None, Some(bad), None, BoardCall::Show { tasks: None })
                .unwrap();
            assert!(!team.rt.slots()[&pane.key].live.as_ref().unwrap().telling.thread_fresh(), "bound {bad}");
            team.rt.handle(Some(&pane.pass), None, Some(bad), None, BoardCall::Started).unwrap();
            assert!(!team.rt.slots()[&pane.key].live.as_ref().unwrap().telling.thread_fresh(), "hook {bad}");
        }

        // 4. Launch-time call (slot.live == None, slot.launching_dir == Some) only stores session_before.
        let taken_live = team.rt.slots().get_mut(&pane.key).unwrap().live.take();
        team.rt.slots().get_mut(&pane.key).unwrap().launching_dir = Some(tmp.path().to_path_buf());
        team.rt.handle(Some(&pane.pass), None, Some("root-ok"), None, BoardCall::Started).unwrap();
        assert_eq!(team.rt.slots()[&pane.key].session_before.as_deref(), Some("root-ok"));
        {
            let mut slots = team.rt.slots();
            let slot = slots.get_mut(&pane.key).unwrap();
            slot.launching_dir = None;
            let mut live = taken_live.unwrap();
            if let Some(before) = slot.session_before.take() {
                live.session_heard(&before);
            }
            assert!(!live.telling.thread_fresh(), "session_before must only hear, never prove");
            slot.live = Some(live);
        }
        team.rt.step_at(pane.key, || later);
        assert!(actions(&team.rt, pane.key).is_empty());
    }

    #[tokio::test]
    async fn cid06_a_b_a_and_late_callback_keep_reminder_until_read() {
        let tmp = tempfile::tempdir().unwrap();
        let team = fixture::Team::new(tmp.path());
        let pane = command_pane(&team, "chief");
        let (scope, _conn) = team.ready(&pane);
        write_rollout(tmp.path(), "root-a", "/work/demo", r#","source":"cli""#);
        write_rollout(tmp.path(), "root-b", "/work/demo", r#","source":"cli""#);

        // Touch the pane, then prove root-a and dispatch one Run.
        team.rt.slots().get_mut(&pane.key).unwrap().live.as_mut().unwrap().telling.keys(0, b"\x1b[B");
        team.rt
            .handle_member(&scope, Some(&pane.pass), None, Some("root-a"), None, BoardCall::Show { tasks: None })
            .unwrap();
        let after_quiet = UptimeMs(PERSON_QUIET_MS + 1);
        team.rt.step_at(pane.key, || after_quiet);
        assert_eq!(actions(&team.rt, pane.key).len(), 1);
        let (pane_id, run_gen, token) = {
            let slots = team.rt.slots();
            let live = slots[&pane.key].live.as_ref().unwrap();
            let d = live.dispatch.as_ref().unwrap();
            (live.pane_id.clone(), d.run_gen, d.token)
        };

        // Hear root-b then root-a again while command is in flight: proof voided (A -> B -> A).
        team.rt.handle(Some(&pane.pass), None, Some("root-b"), None, BoardCall::Show { tasks: None }).unwrap();
        team.rt.handle(Some(&pane.pass), None, Some("root-a"), None, BoardCall::Show { tasks: None }).unwrap();
        assert!(!team.rt.slots()[&pane.key].live.as_ref().unwrap().telling.thread_fresh());

        // Late callback from first root-a command: clears in-flight dispatch, keeps reminder row,
        // does not start a 30s HandedIn wait or retry.
        team.rt.command_ended(pane.key, &pane_id, run_gen, token, Outcome::Exit(true), None);
        assert!(team.rt.board.ledger().reminder_of(pane.key.member, pane.key.task).unwrap().is_some());

        // Bound call re-proves root-a, yet the standing reminder row STILL blocks any new Run.
        team.rt
            .handle_member(&scope, Some(&pane.pass), None, Some("root-a"), None, BoardCall::Show { tasks: None })
            .unwrap();
        assert!(team.rt.slots()[&pane.key].live.as_ref().unwrap().telling.thread_fresh());
        team.rt.step_at(pane.key, || UptimeMs(after_quiet.as_u64() + 50_000));
        assert_eq!(actions(&team.rt, pane.key).len(), 1, "standing reminder must still block Run");
        assert_eq!(
            team.rt.slots()[&pane.key].live.as_ref().unwrap().telling.held(after_quiet.as_u64() + 50_000, Some(1)),
            Some(Hold::ReminderUnresolved)
        );

        // Fresh verified inbox_read clears the standing reminder; next message dispatches natively.
        team.rt.handle_member(&scope, Some(&pane.pass), None, Some("root-a"), Some("r1"), BoardCall::Inbox).unwrap();
        assert_eq!(team.rt.board.ledger().reminder_of(pane.key.member, pane.key.task).unwrap(), None);
        let project = team.rt.board.ledger().project(1).unwrap().unwrap();
        let next_msg = team
            .rt
            .board
            .ledger()
            .message_add(
                &cf_ledger::NewMessage {
                    project_id: project.id,
                    to: Party::Member(pane.key.member),
                    from: Party::Person,
                    task_id: pane.key.task,
                    kind: cf_proto::MessageKind::Note,
                    body: "after read",
                    reply_to: None,
                    subject_member_id: None,
                },
                2,
            )
            .unwrap()
            .id;
        team.rt
            .slots()
            .get_mut(&pane.key)
            .unwrap()
            .live
            .as_mut()
            .unwrap()
            .telling
            .status(after_quiet.as_u64() + 60_000, Some(ProgramState::Done));
        let sel = team.rt.slots()[&pane.key].live.as_ref().unwrap().telling.selection();
        team.rt.step_at(pane.key, || UptimeMs(after_quiet.as_u64() + 100_000));
        assert_eq!(
            actions(&team.rt, pane.key).last(),
            Some(&Step::Run { session: "root-a".into(), upto: next_msg, selection: sel })
        );
    }

    fn telling<T>(rt: &BoardRuntime, key: PaneKey, look: impl FnOnce(&mut Telling) -> T) -> T {
        look(&mut rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap().telling)
    }

    /// A key before any proof, and a command sent in a proven terminal: each leaves its
    /// conversation unconfirmed, also once Esc is pressed, and nothing is typed or run there
    /// until a bound call of the run's own proves it. The half of a prompt's hook is
    /// [`cid06_a_hook_of_a_conversation_left_proves_nothing_and_is_not_written_down`].
    #[tokio::test]
    async fn cid_m17_after_a_key_or_a_sent_command_only_a_proving_call_has_it_told() {
        for (proven_before, keys) in [(false, &["\x1b[B", "\x1b"][..]), (true, &["/new", "\r", "\x1b"])] {
            let tmp = tempfile::tempdir().unwrap();
            let team = fixture::Team::new(tmp.path());
            let pane = command_pane(&team, "chief");
            let (scope, _conn) = team.ready(&pane);
            let calls_from = |root: &str| {
                write_rollout(tmp.path(), root, "/work/demo", r#","source":"cli""#);
                team.rt
                    .handle_member(&scope, Some(&pane.pass), None, Some(root), None, BoardCall::Show { tasks: None })
                    .unwrap();
            };
            a_turn_that_proves_nothing(&team, &pane);
            if proven_before {
                calls_from("root-1");
                assert!(telling(&team.rt, pane.key, |telling| telling.thread_fresh()));
            }
            for (at, keys) in (0..).zip(keys) {
                team.rt.write_person_input_at(pane.handle.pane_id(), keys.as_bytes(), || UptimeMs(at)).unwrap();
            }
            let head = team.rt.next_unread(pane.key);
            for at in [2 * PERSON_QUIET_MS, 86_400_000] {
                team.rt.step_at(pane.key, || UptimeMs(at));
                assert!(actions(&team.rt, pane.key).is_empty(), "nothing typed, nothing run");
                let held = telling(&team.rt, pane.key, |telling| telling.held(at, head));
                assert_eq!(held, Some(Hold::ThreadUnconfirmed));
            }
            let reminder = || team.rt.board.ledger().reminder_of(pane.key.member, pane.key.task).unwrap();
            assert_eq!(reminder(), None);
            calls_from("root-2");
            team.rt.step_at(pane.key, || UptimeMs(86_400_000));
            let selection = telling(&team.rt, pane.key, |telling| telling.selection());
            let run = Step::Run { session: "root-2".into(), upto: head.unwrap(), selection };
            assert_eq!(actions(&team.rt, pane.key), [run]);
            assert_eq!(reminder().map(|reminder| reminder.head), head);
        }
    }

    /// The conversation the host finds on disk by itself, unambiguous and a root's, is the
    /// terminal's name for it and no proof. The other sources of CID-M18 are in
    /// [`cid06_non_proving_sources_only_hear_and_never_authorize_run`].
    #[tokio::test]
    async fn cid_m18_a_scanned_rollout_names_the_conversation_and_proves_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        // 2026-12-15 00:00:00 UTC, before the rollout's time and its file's.
        let launched = EpochMs::from_raw(1_797_292_800_000);
        let codex: Vec<Arc<dyn Harness>> = vec![Arc::new(cf_harness::Codex)];
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(launched.as_u64())), codex);
        let team = fixture::Team::with_runtime(tmp.path(), rt);
        let pane = command_pane(&team, "chief");
        let ledger = team.rt.board.ledger();
        ledger.member_change(pane.key.member, "codex", None, None, None, &[]).unwrap();
        let _conn = team.ready(&pane);
        team.rt.slots().get_mut(&pane.key).unwrap().live.as_mut().unwrap().launched_at_ms = launched;
        telling(&team.rt, pane.key, |telling| telling.keys(0, b"\x1b[B"));
        let dir = ledger.project(1).unwrap().unwrap().dir;
        write_rollout(tmp.path(), "scanned", &dir, r#","source":"cli""#);

        assert!(team.rt.discover_session(pane.key, None, "codex", launched, &(None, None)));
        let saved = ledger.conversation_of(pane.key.member, None).unwrap();
        assert_eq!(saved, Some(("codex".to_owned(), "scanned".to_owned())));
        let at = PERSON_QUIET_MS + 1;
        team.rt.step_at(pane.key, || UptimeMs(at));
        assert!(actions(&team.rt, pane.key).is_empty(), "nothing typed, nothing run");
        assert_eq!(ledger.reminder_of(pane.key.member, None).unwrap(), None);
        let head = team.rt.next_unread(pane.key);
        assert_eq!(
            telling(&team.rt, pane.key, |t| (t.thread_fresh(), t.held(at, head))),
            (false, Some(Hold::ThreadUnconfirmed))
        );
    }
}

/// `SW-03`: synchronous off-turn `copy_said` and active specs registry lookup populate the
/// handover BEFORE `member_switch` commits, both on person Switch and when specs are enabled/disabled.
#[tokio::test]
async fn sw03_synchronous_copy_said_and_active_specs_populate_handover_before_member_switch() {
    use cf_harness::record::{Entry, RecordAt, RecordPlace, Who};

    struct TranscriptHarness {
        record_file: PathBuf,
    }

    impl Harness for TranscriptHarness {
        fn id(&self) -> &'static str {
            "txmock"
        }

        fn flags(&self) -> &'static [Flag] {
            &[]
        }

        fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
            MockHarness("txmock").launch(member)
        }

        fn record_at(&self, _place: &RecordPlace<'_>, _name: &str) -> Result<RecordAt, String> {
            Ok(RecordAt::File(self.record_file.clone()))
        }

        fn record_entries(&self, text: &str) -> Vec<Entry> {
            text.lines()
                .filter_map(|line| {
                    let mut parts = line.splitn(3, '\t');
                    let who = match parts.next()? {
                        "person" => Who::Person,
                        "agent" => Who::Agent,
                        "tool" => Who::Tool,
                        _ => return None,
                    };
                    let at_ms = parts.next()?.parse::<u64>().ok();
                    let body = parts.next()?.to_owned();
                    Some(Entry { who, text: body, at_ms })
                })
                .collect()
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let record_file = tmp.path().join("sess-tx.log");
    std::fs::write(
        &record_file,
        "person\t1000\tImplement exponential backoff on webhook retries.\n\
         tool\t1100\tRAW_TOOL_DUMP curl https://example.invalid\n\
         agent\t1200\tPlanned exponential backoff with jitter. Proceed?\n\
         person\t1300\tOK\n",
    )
    .unwrap();

    let rt = make_runtime_with(
        tmp.path(),
        Arc::new(ManualClock::at(10_000)),
        vec![Arc::new(TranscriptHarness { record_file: record_file.clone() }), Arc::new(MockHarness("mock"))],
    );
    let p = project_of(&rt, tmp.path(), "p");
    // Create `.specs/registry.md` in project dir with active + completed specs.
    let specs_dir = Path::new(&p.dir).join(".specs");
    std::fs::create_dir_all(&specs_dir).unwrap();
    std::fs::write(
        specs_dir.join("registry.md"),
        "# Spec Registry\n\n\
         | ID | Title | Status | Priority | Progress | Updated |\n\
         |---|---|---|---|---|---|\n\
         | done-spec | Already shipped | completed | high | 5/5 | 2026-12-01 |\n\
         | webhook-retries | Webhook retry backoff | active | high | 1/3 | 2026-12-16 |\n",
    )
    .unwrap();
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "txmock", None);
    let ledger = rt.board.ledger();
    ledger.conversation_set(chief.id, None, "txmock", "sess-tx", 1_000).unwrap();
    // Specs on, as an earlier build saved it.
    ledger.project_specs_set(p.id, Some(true), None).unwrap();
    // Nothing in `said_of` before the Switch — synchronous off-turn `copy_said` must populate it!
    assert!(ledger.said_of(chief.id).unwrap().is_empty());

    let reply = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::MemberSwitch {
                name: "chief".into(),
                harness: "mock".into(),
                model: None,
                effort: None,
                read: None,
                now: true,
                skip_history: false,
            },
        )
        .unwrap();
    assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{reply:?}");

    // Read handover IMMEDIATELY (zero sleep/polling) — must ALREADY contain synced transcript + specs!
    let handovers = handovers_to(&rt, &p, chief.id);
    assert_eq!(handovers.len(), 1);
    let body = &handovers[0].1;
    assert!(body.contains("Implement exponential backoff on webhook retries."), "{body}");
    assert!(body.contains("followed by \"OK\""), "{body}");
    assert!(body.contains("Planned exponential backoff with jitter. Proceed?"), "{body}");
    assert!(!body.contains("RAW_TOOL_DUMP"), "{body}");
    assert!(body.contains("Active project specifications (reference):"), "{body}");
    assert!(body.contains("Registry: .specs/registry.md"), "{body}");
    assert!(body.contains("webhook-retries (active, 1/3): Webhook retry backoff"), "{body}");
    assert!(!body.contains("done-spec"), "completed spec must be excluded: {body}");
    assert!(body.contains("This handover is reference context only"), "{body}");
    assert!(!body.contains("Then tell "), "{body}");

    // With specs off, another switch names no active specs.
    ledger.project_specs_set(p.id, Some(false), None).unwrap();
    let reply = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::MemberSwitch {
                name: "chief".into(),
                harness: "txmock".into(),
                model: None,
                effort: None,
                read: None,
                now: true,
                skip_history: false,
            },
        )
        .unwrap();
    assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{reply:?}");
    let latest = handovers_to(&rt, &p, chief.id).pop().unwrap().1;
    assert!(!latest.contains("Active project specifications"), "{latest}");
    assert!(!latest.contains(".specs/registry.md"), "{latest}");
}

/// A Native Spec of `p` titled after its `slug`, with one criterion, then set to `status`.
fn native_spec(
    rt: &BoardRuntime,
    p: &cf_ledger::Project,
    slug: &str,
    priority: cf_proto::NativeSpecPriority,
    status: cf_proto::NativeSpecStatus,
) {
    let criteria = [cf_proto::SpecCriterionInput { seq: None, text: "It works".to_owned() }];
    let input = cf_engine::NativeSpecCreateInput {
        slug,
        title: &format!("Title of {slug}"),
        priority,
        objective: "",
        body_md: "",
        milestones: &[],
        criteria: &criteria,
    };
    rt.board.native_spec_create(&Caller::Person, p, &input).unwrap();
    if status != cf_proto::NativeSpecStatus::Active {
        rt.board.native_spec_set_status(&Caller::Person, p, slug, status).unwrap();
    }
}

/// `SW-03`: a Switch handover names the project's Native Specs with the saved specs setting left
/// as it starts (off) and no specs folder on disk: active before paused, completed and archived
/// left out, each with its criteria and task progress.
#[tokio::test]
async fn sw03_native_specs_populate_handover_without_a_specs_folder() {
    use cf_proto::{NativeSpecPriority as Priority, NativeSpecStatus as Status};

    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    // Created first, so the ledger lists it last: the handover puts it first for being active.
    native_spec(&rt, &p, "live-spec", Priority::Low, Status::Active);
    rt.board.native_spec_criterion_accept(&Caller::Person, &p, "live-spec", 1, true).unwrap();
    let task = rt.board.ledger().task_add(p.id, "Build it", "Build the thing.", 10_000).unwrap();
    rt.board.native_spec_link_task(&Caller::Person, &p, "live-spec", task.id).unwrap();
    native_spec(&rt, &p, "paused-spec", Priority::High, Status::Paused);
    native_spec(&rt, &p, "done-spec", Priority::High, Status::Completed);
    native_spec(&rt, &p, "gone-spec", Priority::High, Status::Archived);
    assert!(!rt.board.ledger().effective_specs(&p).unwrap().on);
    assert!(!Path::new(&p.dir).join(".specs").exists());

    let reply = rt.handle(None, Some("p"), None, None, same_runs("chief", true, false)).unwrap();
    assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{reply:?}");

    let handovers = handovers_to(&rt, &p, chief.id);
    assert_eq!(handovers.len(), 1, "{handovers:?}");
    let body = &handovers[0].1;
    assert!(
        body.contains(
            "\nActive project specifications (reference):\n\
             - live-spec [active · low] (1/1 criteria, 0/1 tasks): Title of live-spec\n\
             - paused-spec [paused · high] (0/1 criteria, 0/0 tasks): Title of paused-spec\n"
        ),
        "{body}"
    );
    for gone in ["done-spec", "gone-spec", "Registry:"] {
        assert!(!body.contains(gone), "{gone:?} in:\n{body}");
    }
}

/// `SW-03`: the legacy `registry.md` is read only while the project has no Native Spec at all;
/// once it has any, only its active and paused ones are named, and with none of those, nothing.
/// A member on a `--blind` task is named none (`B2`).
#[tokio::test]
async fn sw03_handover_specs_fall_back_to_the_legacy_registry_only_without_native_specs() {
    use cf_proto::{NativeSpecPriority as Priority, NativeSpecStatus as Status};

    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let specs_dir = Path::new(&p.dir).join(".specs");
    std::fs::create_dir_all(&specs_dir).unwrap();
    std::fs::write(
        specs_dir.join("registry.md"),
        "| ID | Title | Status | Progress |\n|---|---|---|---|\n| legacy-spec | Legacy work | active | 1/3 |\n",
    )
    .unwrap();
    rt.board.ledger().project_specs_set(p.id, Some(true), None).unwrap();

    assert_eq!(
        rt.active_specs_for_handover(chief.id).as_deref(),
        Some("Registry: .specs/registry.md\n- legacy-spec (active, 1/3): Legacy work")
    );

    native_spec(&rt, &p, "shipped", Priority::High, Status::Completed);
    assert_eq!(rt.active_specs_for_handover(chief.id), None, "Native Specs exist: the legacy registry is not read");

    native_spec(&rt, &p, "next-up", Priority::Medium, Status::Active);
    let native = Some("- next-up [active · medium] (0/1 criteria, 0/0 tasks): Title of next-up");
    assert_eq!(rt.active_specs_for_handover(chief.id).as_deref(), native);
    assert_eq!(rt.active_specs_for_handover(w1.id).as_deref(), native);

    let blind = cf_engine::TaskNewOptions { blind: true, ..Default::default() };
    rt.board.task_new_given_with_options(&Caller::Person, &p, "Audit", "Review it.", "w1", None, blind).unwrap();
    assert_eq!(rt.active_specs_for_handover(w1.id), None, "a member on a blind task is named no spec");
    assert_eq!(rt.active_specs_for_handover(chief.id).as_deref(), native);
}

/// `T-1907` / `T-1903`: clearing `NEW_CONVERSATION` on the second healthy turn emits a single
/// board change increment (not two) while still clearing the note and preserving the fallback
/// delivery wake when no project exists for the member.
#[tokio::test]
async fn second_healthy_turn_clears_fresh_note_with_single_change_and_keeps_fallback_wake() {
    use std::sync::atomic::Ordering;

    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let key = PaneKey::own(chief.id);
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 300 }, 0, 0);
    telling.status(0, Some(ProgramState::Idle));
    let mut live = dummy_live_pane("p-fresh", "rg-fresh", telling);
    live.has_read = true;
    rt.slots()
        .insert(key, TerminalSlot { live: Some(live), note: Some(NEW_CONVERSATION.to_owned()), ..Default::default() });

    // First healthy turn leaves NEW_CONVERSATION intact.
    rt.record_report(key, "p-fresh", Some((ProgramState::Working, None)));
    rt.record_report(key, "p-fresh", Some((ProgramState::Idle, None)));
    assert_eq!(rt.slots()[&key].note.as_deref(), Some(NEW_CONVERSATION));

    // Second healthy turn begins, then ends -> clears note with EXACTLY ONE change & broadcast!
    rt.record_report(key, "p-fresh", Some((ProgramState::Working, None)));
    let mut rx = rt.subscribe();
    let before = rt.changes.load(Ordering::SeqCst);
    rt.record_report(key, "p-fresh", Some((ProgramState::Idle, None)));
    let after = rt.changes.load(Ordering::SeqCst);
    assert_eq!(rt.slots()[&key].note, None, "second healthy turn must clear NEW_CONVERSATION");
    assert_eq!(after - before, 1, "clearing NEW_CONVERSATION must emit exactly one board change");
    let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert_eq!(events.len(), 1, "expected exactly one broadcast event, got {events:?}");
    assert_eq!(events[0].0, "p");

    // Fallback wake preserved even when `project_of_member` returns None (no project row).
    let orphan_key = PaneKey::own(999_999);
    let mut telling2 = Telling::new(Way::Typed { enter_after_ms: 300 }, 0, 0);
    telling2.status(0, Some(ProgramState::Idle));
    let mut live2 = dummy_live_pane("p-orphan", "rg-orphan", telling2);
    live2.has_read = true;
    live2.healthy_turns = 1;
    rt.slots().insert(
        orphan_key,
        TerminalSlot { live: Some(live2), note: Some(NEW_CONVERSATION.to_owned()), ..Default::default() },
    );
    rt.record_report(orphan_key, "p-orphan", Some((ProgramState::Working, None)));
    let wake = rt.wake.notified();
    tokio::pin!(wake);
    wake.as_mut().enable();
    rt.record_report(orphan_key, "p-orphan", Some((ProgramState::Idle, None)));
    assert_eq!(rt.slots()[&orphan_key].note, None);
    tokio::time::timeout(Duration::from_millis(200), wake)
        .await
        .expect("fallback wake must fire even without a project row");
}

/// `T-1907` / `T-1903`: `turn_ended_unless_refused` delegates non-refused turns to
/// `turn_ended_from_record` (preserving late-flush single retry and cursor update) while keeping
/// the refusal bypass intact so refused turns never read or record a normal reply.
#[tokio::test]
async fn turn_ended_unless_refused_delegates_late_flush_and_bypasses_record_on_refusal() {
    use cf_harness::record::{Entry, RecordAt, RecordPlace, Refusal, Refused, Who};

    struct RecordMockHarness {
        record_file: PathBuf,
    }

    impl Harness for RecordMockHarness {
        fn id(&self) -> &'static str {
            "rec-mock"
        }

        fn flags(&self) -> &'static [Flag] {
            &[]
        }

        fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
            MockHarness("rec-mock").launch(member)
        }

        fn record_at(&self, _place: &RecordPlace<'_>, _name: &str) -> Result<RecordAt, String> {
            Ok(RecordAt::File(self.record_file.clone()))
        }

        fn record_entries(&self, text: &str) -> Vec<Entry> {
            text.lines()
                .filter_map(|line| {
                    let mut parts = line.splitn(3, '\t');
                    let who = match parts.next()? {
                        "person" => Who::Person,
                        "agent" => Who::Agent,
                        _ => return None,
                    };
                    let at_ms = parts.next()?.parse::<u64>().ok();
                    let body = parts.next()?.to_owned();
                    Some(Entry { who, text: body, at_ms })
                })
                .collect()
        }

        fn record_refusal(&self, text: &str) -> Option<Refusal> {
            text.contains("REFUSAL_RATE").then_some(Refusal {
                refused: Refused::Rate,
                said: "429 Too Many Requests".into(),
                at_ms: Some(10_500),
                resets_at_ms: None,
            })
        }
    }

    // Case 1: Non-refused turn whose agent reply flushes late (during RECORD_FLUSH_WAIT).
    let tmp1 = tempfile::tempdir().unwrap();
    let rec1 = tmp1.path().join("late.log");
    std::fs::write(&rec1, "person\t10000\tDo the task\n").unwrap();
    let rt1 = make_runtime_with(
        tmp1.path(),
        Arc::new(ManualClock::at(10_000)),
        vec![Arc::new(RecordMockHarness { record_file: rec1.clone() })],
    );
    let p1 = project_with_chief(&rt1, tmp1.path(), "p");
    let w1 = member_on(&rt1, &p1, "w1", MemberRole::Worker, "rec-mock", None);
    let k1 = routed_task_on(&rt1, &p1, &w1);
    let t1 = k1.task.unwrap();
    // Mark task Working with zero unread so `turn_end_counts` returns true (triggering single flush retry).
    rt1.board.inbox(&Caller::Member(w1.clone()), &p1).unwrap();
    assert_eq!(rt1.board.ledger().task(t1).unwrap().unwrap().state, cf_proto::TaskState::Working);
    rt1.board.ledger().conversation_set(w1.id, k1.task, "rec-mock", "s1", 10_000).unwrap();
    let mut telling1 = Telling::new(Way::Typed { enter_after_ms: 300 }, 0, 0);
    telling1.status(0, Some(ProgramState::Idle));
    let live1 = dummy_live_pane("p-late", "rg-late", telling1);
    rt1.slots().insert(k1, TerminalSlot { live: Some(live1), ..Default::default() });
    rt1.record_report(k1, "p-late", Some((ProgramState::Working, None)));
    let end1 = rt1.record_report(k1, "p-late", Some((ProgramState::Done, None))).expect("turn ended");
    assert!(end1.refusal_first, "Working task turn-end must take refusal_first path");
    let rec1_writer = rec1.clone();
    let writer = tokio::spawn(async move {
        // Flush AFTER REFUSAL_LOOK (initial read sees no reply) and BEFORE RECORD_FLUSH_WAIT completes.
        tokio::time::sleep(REFUSAL_LOOK + Duration::from_millis(80)).await;
        std::fs::write(&rec1_writer, "person\t10000\tDo the task\nagent\t10500\tLate flushed answer\n").unwrap();
    });
    Arc::clone(&rt1).turn_ended_unless_refused(end1).await;
    writer.await.unwrap();
    assert_eq!(
        rt1.board.ledger().task(t1).unwrap().unwrap().said.as_deref(),
        Some("Late flushed answer"),
        "delegated late-flush retry must capture the reply"
    );
    {
        let slots = rt1.slots();
        let live = slots[&k1].live.as_ref().unwrap();
        assert!(live.last_seen_reply.is_some(), "reply cursor must advance after late flush");
        assert!(!live.refusal_check, "refusal_check must clear on settlement");
    }

    // Case 2: Refused turn bypasses transcript reply reader and preserves previous cursor.
    let tmp2 = tempfile::tempdir().unwrap();
    let rec2 = tmp2.path().join("refused.log");
    std::fs::write(&rec2, "person\t10000\tDo the task\nagent\t10600\tShould be bypassed\nREFUSAL_RATE\n").unwrap();
    let rt2 = make_runtime_with(
        tmp2.path(),
        Arc::new(ManualClock::at(10_500)),
        vec![Arc::new(RecordMockHarness { record_file: rec2 })],
    );
    let p2 = project_with_chief(&rt2, tmp2.path(), "p");
    let w2 = member_on(&rt2, &p2, "w2", MemberRole::Worker, "rec-mock", None);
    let k2 = routed_task_on(&rt2, &p2, &w2);
    let t2 = k2.task.unwrap();
    rt2.board.inbox(&Caller::Member(w2.clone()), &p2).unwrap();
    rt2.board.ledger().conversation_set(w2.id, k2.task, "rec-mock", "s2", 10_000).unwrap();
    let mut telling2 = Telling::new(Way::Typed { enter_after_ms: 300 }, 0, 0);
    telling2.status(0, Some(ProgramState::Idle));
    let prev_cursor = Some((0usize, Some(EpochMs::from_raw(9_000)), 42u64));
    let mut live2 = dummy_live_pane("p-ref", "rg-ref", telling2);
    live2.last_seen_reply = prev_cursor;
    rt2.slots().insert(k2, TerminalSlot { live: Some(live2), ..Default::default() });
    rt2.record_report(k2, "p-ref", Some((ProgramState::Working, None)));
    let end2 = rt2.record_report(k2, "p-ref", Some((ProgramState::Done, None))).expect("turn ended");
    assert!(end2.refusal_first, "Working task turn-end must take refusal_first path");
    Arc::clone(&rt2).turn_ended_unless_refused(end2).await;
    assert_eq!(
        rt2.board.ledger().task(t2).unwrap().unwrap().said,
        None,
        "refusal path must bypass turn_ended_from_record and normal turn_ended_saying"
    );
    assert_eq!(rt2.board.waiting_for(w2.id, k2.task).unwrap(), 0, "refusal must not nudge worker");
    {
        let slots = rt2.slots();
        let slot = &slots[&k2];
        assert!(slot.rate_limited, "settled rate refusal must mark slot rate_limited");
        assert!(slot.dismissed.is_some(), "settled refusal must mark the refused run dismissed");
        let live = slot.live.as_ref().unwrap();
        assert_eq!(live.last_seen_reply, prev_cursor, "refusal must leave reply cursor unchanged");
        assert!(!live.refusal_check, "refusal_check must clear on settlement");
    }
}
