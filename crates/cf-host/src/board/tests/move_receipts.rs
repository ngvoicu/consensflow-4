//! Reservations and replay while a handoff, launch or acceptance is in progress.
#![cfg(unix)]
use super::*;
use teardown::{Ends, PATIENCE};

#[track_caller]
fn in_progress(reply: Result<BoardReply, BoardError>) {
    match reply {
        Err(BoardError::Refused(why)) if why.contains("is still being carried out") => {}
        other => panic!("not refused as in progress: {other:?}"),
    }
}

#[track_caller]
fn another_request(reply: Result<BoardReply, BoardError>) {
    match reply {
        Err(BoardError::Refused(why)) if why.contains("was already used for a different request") => {}
        other => panic!("not refused as another request: {other:?}"),
    }
}

/// `SPEC` "Receipt reservation": a held assignment's reservation, pending in the ledger, is
/// seen by the board's reader of receipts. The same request is told it is still being carried
/// out, never that its receipt is corrupt, and nothing is done, replayed or removed; another
/// request under that `op_id`, of any task or call, is refused; another `op_id` is its own. Once
/// its owner finishes it, its reply is replayed exactly. Seeded: the stage and its reservation
/// are written through the ledger's own API, as the held assignment will write them.
#[tokio::test]
async fn a_pending_reservation_in_the_ledger_is_in_progress_until_its_owner_finishes_seeded() {
    use cf_ledger::{HandoffOutcome, HandoffRequest, HandoffRun, Reservation, StopRun};
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let seat = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let target = member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None);
    let task = routed_task_on(&rt, &p, &seat).task.unwrap();
    let other = routed_task_on(&rt, &p, &seat).task.unwrap();
    let ledger = rt.board.ledger();
    let label = cf_proto::board::task_label(task);
    let shown = rt.handle(None, Some("p"), None, None, BoardCall::TaskShow { task_id: Some(label.clone()) }).unwrap();
    let blocked_json = serde_json::to_string(&shown).unwrap();
    let assign = assign_to(label.clone(), "w2");
    let digest = crate::board::dispatch::request_digest(Some("p"), &assign);
    let run = StopRun {
        member_id: seat.id,
        task_id: Some(task),
        pane_id: "fixture".into(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    let reservation =
        Reservation { caller_scope: "person", op_id: "held", request_digest: &digest, interrupted_json: &blocked_json };
    let request = HandoffRequest {
        task_id: task,
        from_member: seat.id,
        to_member: target.id,
        why: "assigned by the user",
        asked_by: Party::Person,
        run: HandoffRun::Begin(&run),
        reservation: Some(reservation),
    };
    let stage = ledger.pending_handoff_stage(request, None, None, NOW).unwrap();
    let pending = ledger.operation_receipt_get("person", "held").unwrap().unwrap();
    assert_eq!((pending.pending_stage, pending.reply_json.as_str()), (Some(stage), ""));
    let call = |op: &str, call: BoardCall| rt.handle(None, Some("p"), None, Some(op), call);
    let kept = || {
        (
            ledger.operation_receipt_get("person", "held").unwrap(),
            ledger.pending_handoff_get(task).unwrap(),
            ledger.tasks(p.id).unwrap().iter().map(|t| (t.id, t.state, t.assignee)).collect::<Vec<_>>(),
            ledger.unread_for_member(seat.id).unwrap().len(),
            ledger.unread_for_member(target.id).unwrap().len(),
        )
    };
    let before = kept();
    for _ in 0..2 {
        in_progress(call("held", assign.clone()));
        assert_eq!(kept(), before, "durable across calls, never clobbered");
    }
    let elsewhere = assign_to(cf_proto::board::task_label(other), "w2");
    another_request(call("held", elsewhere));
    let note = BoardCall::Say { to: "w1".to_owned(), body: "another call".to_owned(), task_id: Some(label.clone()) };
    another_request(call("held", note.clone()));
    assert_eq!(kept(), before);
    // Another op_id of the person's is its own.
    call("own", note).unwrap();
    assert_eq!(ledger.unread_for_member(seat.id).unwrap().len(), before.3 + 1);
    // Its owner finishes it, blocked, with its reply: that reply is replayed, doing nothing.
    ledger.pending_handoff_finish(task, stage, HandoffOutcome::Blocked, Some(&blocked_json), NOW).unwrap();
    let finished = kept();
    assert_eq!(finished.0.as_ref().unwrap().pending_stage, None);
    for _ in 0..2 {
        assert_eq!(call("held", assign.clone()).unwrap(), shown);
    }
    assert_eq!(kept(), finished);
}

/// What the retry's thread or the adapter tells the test, whichever comes first.
enum Seen {
    /// The retry looked for a conversation's record: past its first look at its receipt, before
    /// the board's turn.
    Looked,
    /// The retry is over.
    Done,
}

/// A test adapter running `cat`, as [`teardown::Stand`] does, whose `launch` (made under the
/// board's turn) a test may hold once, and whose record lookup (made before the turn) tells the
/// test once that a call has passed its first look at its receipt.
#[derive(Default)]
struct Held {
    launches: std::sync::atomic::AtomicUsize,
    in_launch: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    looked: Mutex<Option<std::sync::mpsc::Sender<Seen>>>,
}

impl Harness for Held {
    fn id(&self) -> &'static str {
        "held"
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        self.launches.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let held = self.in_launch.lock().unwrap().take();
        if let Some((ready, release)) = held {
            ready.send(()).unwrap();
            let _ = release.recv_timeout(PATIENCE);
        }
        LaunchSpec {
            program: "/bin/cat".to_owned(),
            args: Vec::new(),
            status: StatusSource { settle_ms: 0, first_turn_within_ms: 0, passive_permission_block: None },
            conversation: Named::AsAsked,
            ..MockHarness(self.id()).launch(member)
        }
    }

    fn record_at(
        &self,
        _place: &cf_harness::record::RecordPlace<'_>,
        _name: &str,
    ) -> Result<cf_harness::record::RecordAt, String> {
        if let Some(looked) = self.looked.lock().unwrap().take() {
            let _ = looked.send(Seen::Looked);
        }
        Err("not looked for: taken to be there".to_owned())
    }
}

/// `ARCH-08`: a call that keeps the board's turn from its look at its receipt until its reply is
/// saved is never refused as still being carried out: the same request retried meanwhile waits
/// for that turn and is given the first call's own reply, doing nothing again; another request
/// under its `op_id` is refused, after that turn, doing nothing. Observed: the person's real Start
/// of a standing seat, a real `cat` started once, its adapter's `launch` held under the turn
/// after the first call took its `op_id`; the retry's own record lookup, before the turn, says
/// it is past its first look at its receipt. Limits: an accept's terminal end under the turn has
/// no hold of its own (`with_delayed_result` holds only a guarded end, which no accept begins),
/// so the held call here is a Start, through the same dispatch.
#[tokio::test]
async fn a_retry_while_the_first_call_keeps_the_turn_waits_for_its_reply_observed() {
    let mut e = Ends::new(MemberRole::Worker);
    let held = Arc::new(Held::default());
    Arc::get_mut(&mut e.rt).unwrap().harnesses.insert("held", held.clone());
    let counsel = member_on(&e.rt, &e.project, "counsel2", MemberRole::Counsel, "held", None);
    let ledger = e.rt.board.ledger();
    ledger.conversation_set(counsel.id, None, "held", "counsel2's conversation", 1).unwrap();
    let key = PaneKey::own(counsel.id);
    let start = BoardCall::MemberStart { name: "counsel2".to_owned() };
    let by_person = |op: Option<&str>, call: BoardCall| e.rt.handle(None, Some("p"), None, op, call);
    let (ready, waiting) = std::sync::mpsc::channel();
    let (release, resume) = std::sync::mpsc::channel();
    *held.in_launch.lock().unwrap() = Some((ready, resume));
    let (first, retried, other) = std::thread::scope(|scope| {
        // Let go, should this panic, so the first call is not held for long.
        let release = release;
        let first = scope.spawn(|| by_person(Some("X"), start.clone()));
        waiting.recv_timeout(PATIENCE).unwrap();
        // The first call is in its Start, under the board's turn, with X its own.
        assert!(e.rt.turn.try_lock().is_err());
        let claimed = ("person".to_owned(), "X".to_owned());
        assert!(e.rt.op_claims.lock().unwrap().contains_key(&claimed));
        assert_eq!(ledger.operation_receipt_get("person", "X").unwrap(), None);
        let (seen, look) = std::sync::mpsc::channel();
        *held.looked.lock().unwrap() = Some(seen.clone());
        let again = start.clone();
        let retried = scope.spawn(move || {
            let reply = by_person(Some("X"), again);
            let _ = seen.send(Seen::Done);
            reply
        });
        match look.recv_timeout(PATIENCE).unwrap() {
            Seen::Looked => {}
            Seen::Done => panic!("the retry did not wait for the first call's turn: {:?}", retried.join()),
        }
        assert!(e.rt.turn.try_lock().is_err(), "the first call keeps the turn");
        let note = BoardCall::Say { to: "seat".to_owned(), body: "another call".to_owned(), task_id: None };
        let other = scope.spawn(move || by_person(Some("X"), note));
        release.send(()).unwrap();
        (first.join().unwrap(), retried.join().unwrap(), other.join().unwrap())
    });
    let first = first.unwrap();
    assert!(matches!(&first, BoardReply::MemberStarted { failed: None, .. }), "{first:?}");
    assert_eq!(retried.unwrap(), first);
    another_request(other);
    let receipt = ledger.operation_receipt_get("person", "X").unwrap().unwrap();
    assert_eq!(receipt.reply_json, serde_json::to_string(&first).unwrap());
    assert!(e.rt.op_claims.lock().unwrap().is_empty());
    // One start, one terminal: nothing started, said or saved again.
    assert_eq!(held.launches.load(std::sync::atomic::Ordering::SeqCst), 1);
    let pane = e.rt.slots()[&key].live.as_ref().map(|live| live.pane_id.clone()).expect("started");
    assert!(ledger.unread_for_member(e.seat).unwrap().is_empty());
    assert_eq!(by_person(Some("X"), BoardCall::MemberStart { name: "counsel2".to_owned() }).unwrap(), first);
    assert_eq!(held.launches.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(e.rt.slots()[&key].live.as_ref().map(|live| live.pane_id.clone()), Some(pane));
}

/// `ARCH-08`: the person's accept with `op_id` X ends the task's terminal once and saves its
/// reply; the same accept again is given that reply, ending and saving nothing; another request
/// under X is refused; with no `op_id`, or another, the accept is refused as finished. Observed:
/// a real terminal of the task's, ended by the accept. Limits: the retry comes after the first
/// call is over (see [`a_retry_while_the_first_call_keeps_the_turn_waits_for_its_reply_observed`]
/// for a retry while the turn is kept).
#[tokio::test]
async fn an_accept_retried_with_its_op_id_replays_its_reply_once_over_observed() {
    let e = Ends::new(MemberRole::Worker);
    let pane = e.pane(e.key);
    let task = e.key.task.unwrap();
    let ledger = e.rt.board.ledger();
    e.rt.board.task_finish(&Caller::Member(e.member()), Some(task), "done").unwrap();
    let accept = BoardCall::TaskAccept { task_id: cf_proto::board::task_label(task), outcome: None };
    let by_person = |op: Option<&str>, call: BoardCall| e.rt.handle(None, Some("p"), None, op, call);
    let first = by_person(Some("X"), accept.clone()).unwrap();
    assert!(matches!(&first, BoardReply::Accept { .. }), "{first:?}");
    pane.assert_ended();
    let receipt = ledger.operation_receipt_get("person", "X").unwrap().unwrap();
    assert_eq!(receipt.reply_json, serde_json::to_string(&first).unwrap());
    let starts = e.rt.run_gen.load(std::sync::atomic::Ordering::SeqCst);
    for _ in 0..2 {
        assert_eq!(by_person(Some("X"), accept.clone()).unwrap(), first);
    }
    let note = BoardCall::Say { to: "seat".to_owned(), body: "another call".to_owned(), task_id: None };
    another_request(by_person(Some("X"), note));
    for op in [None, Some("Y")] {
        let again = by_person(op, accept.clone());
        assert!(matches!(&again, Err(BoardError::Refused(why)) if why.contains("is finished")), "{op:?}: {again:?}");
    }
    assert_eq!(ledger.operation_receipt_get("person", "Y").unwrap(), None);
    assert!(ledger.unread_for_member(e.seat).unwrap().iter().all(|m| m.body != "another call"));
    assert_eq!(e.rt.run_gen.load(std::sync::atomic::Ordering::SeqCst), starts);
    assert!(e.launches().is_empty());
}
