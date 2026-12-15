//! `QM-05`, `ARCH-08`, `SPEC` "Receipt reservation" (T-943): a call's `op_id` while the call is
//! still being carried out. A manual move "Now" lets the board's turn go while it waits for the
//! proof of its terminal's end: a retry of the same call in that wait does nothing and claims
//! nothing, another request under the same `op_id` is refused, and once the call is over its
//! own reply is replayed. A held assignment's pending reservation in the ledger reads the same.
//!
//! Each test says what it observes (`observed`: real stops of real children, results as they
//! came, only held back), what it injects (`injected`: the real stop's result reported as not
//! confirmed), and what it seeds (`seeded`: the ledger's own rows written through its API).
#![cfg(unix)]

use super::*;
use cf_proto::MoveOutcome::{AfterTurn, Blocked, Moved, NotEligible};
use teardown::{inject_unconfirmed, with_delayed_result, ControlledPane, Ends, PATIENCE};

const STOP_UNDER_WAY: &str = "its terminal's stop is already under way";
const NOT_CONFIRMED: &str = "its terminal could not be confirmed stopped";

fn backup(e: &Ends) -> cf_ledger::Member {
    member_on(&e.rt, &e.project, "reserve", MemberRole::Worker, "stand", None, Some(e.seat))
}

fn use_backup(now: bool) -> BoardCall {
    BoardCall::MemberToBackup { name: "seat".to_owned(), now }
}

/// The owning Lead's own pass: a run grant of its terminal's, as a launch issues it.
fn lead_pass(e: &Ends) -> String {
    let pass = format!("{GRANT_PREFIX}owner-{}", Uuid::new_v4());
    e.rt.board.ledger().run_grant_issue(&pass, e.owner, None, 1, NOW).unwrap();
    pass
}

/// The Lead's call, through the board's own dispatch.
fn by_lead(e: &Ends, pass: &str, op_id: Option<&str>, call: BoardCall) -> Result<BoardReply, BoardError> {
    e.rt.handle(Some(pass), Some("p"), None, op_id, call)
}

fn lead_scope(e: &Ends) -> String {
    format!("m:{}", e.owner)
}

/// Each move as the reply says it: the target asked for, the assignee recorded, the outcome
/// and why.
fn outcomes(reply: &BoardReply) -> Vec<(String, String, cf_proto::MoveOutcome, Option<String>)> {
    match reply {
        BoardReply::MemberSwitched { moves, .. } => {
            moves.iter().map(|m| (m.to.clone(), m.assignee.clone(), m.outcome, m.why.clone())).collect()
        }
        other => panic!("{other:?}"),
    }
}

fn under_way() -> (String, String, cf_proto::MoveOutcome, Option<String>) {
    ("reserve".to_owned(), "seat".to_owned(), NotEligible, Some(STOP_UNDER_WAY.to_owned()))
}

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

/// Everything a call could have said or changed of the seat's work, beside what runs.
#[derive(Debug, PartialEq, Eq)]
struct Said {
    unread: Vec<(i64, usize)>,
    person: usize,
    tasks: Vec<(i64, cf_proto::TaskState, Option<i64>)>,
    stops: Vec<Option<cf_ledger::StopProtection>>,
    stages: Vec<Option<cf_ledger::PendingHandoff>>,
    starts: i64,
    launches: usize,
}

fn said(e: &Ends, members: &[i64], keys: &[PaneKey]) -> Said {
    let ledger = e.rt.board.ledger();
    Said {
        unread: members.iter().map(|&m| (m, ledger.unread_for_member(m).unwrap().len())).collect(),
        person: ledger.messages_for_person(e.project.id).unwrap().len(),
        tasks: ledger.tasks(e.project.id).unwrap().iter().map(|t| (t.id, t.state, t.assignee)).collect(),
        stops: keys.iter().map(|k| ledger.latest_stop(k.member, k.task).unwrap()).collect(),
        stages: keys.iter().map(|k| ledger.pending_handoff_get(k.task.unwrap()).unwrap()).collect(),
        starts: e.rt.run_gen.load(std::sync::atomic::Ordering::SeqCst),
        launches: e.launches().len(),
    }
}

/// The Lead's move "Now" with `op_id` X, its proof held back after the real end of each
/// terminal it took, and `during` done meanwhile with the board's turn free. Gives its reply.
fn held_back(e: &Ends, pass: &str, during: impl FnOnce()) -> BoardReply {
    let (ready, waiting) = std::sync::mpsc::channel();
    let (release, resume) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let first = scope.spawn(move || {
            let mut reply = None;
            with_delayed_result(ready, resume, || reply = Some(by_lead(e, pass, Some("X"), use_backup(true))));
            reply.unwrap()
        });
        waiting.recv_timeout(PATIENCE).unwrap();
        assert!(e.rt.turn.try_lock().is_ok(), "the turn is let go while the proof is awaited");
        during();
        release.send(()).unwrap();
        first.join().unwrap()
    })
    .unwrap()
}

/// What a retry of X saw and did in the wait, and what the board shows of the lead's receipt.
fn retries_in_the_wait(e: &Ends, pass: &str, members: &[i64], keys: &[PaneKey]) {
    let ledger = e.rt.board.ledger();
    let before = said(e, members, keys);
    // The same request, as a member line made anew sends it: nothing done, nothing claimed.
    in_progress(by_lead(e, pass, Some("X"), use_backup(true)));
    in_progress(by_lead(e, pass, Some("X"), use_backup(true)));
    // Another request under X: the move "After turn", a note about another task, another
    // member's move. Refused before anything is done.
    another_request(by_lead(e, pass, Some("X"), use_backup(false)));
    let note = BoardCall::Say {
        to: "seat".to_owned(),
        body: "another call".to_owned(),
        task_id: keys.last().and_then(|k| k.task).map(cf_proto::board::task_label),
    };
    another_request(by_lead(e, pass, Some("X"), note));
    another_request(by_lead(e, pass, Some("X"), BoardCall::MemberToBackup { name: "reserve".to_owned(), now: true }));
    assert_eq!(ledger.operation_receipt_get(&lead_scope(e), "X").unwrap(), None, "no false final result");
    assert_eq!(said(e, members, keys), before);
    // A delivery pass moves and starts nothing meanwhile.
    e.rt.deliver();
    assert_eq!(said(e, members, keys), before);
}

/// `QM-05`: a retry of the Lead's move "Now" while its late proof is awaited does nothing,
/// claims nothing and saves nothing; another request under its `op_id` is refused; another
/// `op_id`, another caller and a call with none go on as before, each on its own. Once the
/// proof comes the task moves once, and X replays that move exactly, with the target and the
/// assignee recorded, doing nothing again. Observed: a real stop whose real positive result is
/// held back, never changed.
#[tokio::test]
async fn a_retry_while_a_manual_move_awaits_its_late_proof_does_nothing_and_replays_the_move_observed() {
    let e = Ends::new(MemberRole::Worker);
    let b = backup(&e);
    let pane = e.pane(e.key);
    e.queue(e.key, "pending");
    let pass = lead_pass(&e);
    let ledger = e.rt.board.ledger();
    let (members, keys) = ([e.owner, e.seat, b.id], [e.key]);
    let e = &e;
    let first = held_back(e, &pass, || {
        retries_in_the_wait(e, &pass, &members, &keys);
        // Independent: another op_id of the Lead's, the person's own X, and a call with no
        // op_id are each carried out, as before: the stop under way is not begun again.
        let stops = said(e, &members, &keys).stops;
        let y = by_lead(e, &pass, Some("Y"), use_backup(true)).unwrap();
        assert_eq!(outcomes(&y), [under_way()]);
        let person = e.rt.handle(None, Some("p"), None, Some("X"), use_backup(true)).unwrap();
        assert_eq!(outcomes(&person), [under_way()]);
        assert_eq!(outcomes(&by_lead(e, &pass, None, use_backup(true)).unwrap()), [under_way()]);
        assert_eq!(by_lead(e, &pass, Some("Y"), use_backup(true)).unwrap(), y);
        assert_eq!(said(e, &members, &keys).stops, stops);
        assert!(e.launches().is_empty());
    });
    assert_eq!(outcomes(&first), [("reserve".to_owned(), "reserve".to_owned(), Moved, None)]);
    pane.assert_ended();
    assert_eq!(ledger.task(e.key.task.unwrap()).unwrap().unwrap().assignee, Some(b.id));
    let stop = ledger.latest_stop(e.seat, e.key.task).unwrap().unwrap();
    assert_eq!(stop.run.run_gen, pane.run_gen);
    assert!(stop.proven_at_ms.is_some());
    let receipt = ledger.operation_receipt_get(&lead_scope(e), "X").unwrap().unwrap();
    assert_eq!(receipt.pending_stage, None);
    assert_eq!(receipt.reply_json, serde_json::to_string(&first).unwrap());
    // The replay is the move's own reply, and does nothing.
    let after = said(e, &members, &keys);
    for _ in 0..2 {
        assert_eq!(by_lead(e, &pass, Some("X"), use_backup(true)).unwrap(), first);
    }
    another_request(by_lead(e, &pass, Some("X"), use_backup(false)));
    assert_eq!(said(e, &members, &keys), after);
    // The backup's start is the move's alone: once, by the passes, never by a replay.
    e.passes();
    let started = said(e, &members, &keys);
    assert_eq!((started.launches, started.starts), (after.launches + 1, after.starts + 1));
    assert_eq!(by_lead(e, &pass, Some("X"), use_backup(true)).unwrap(), first);
    e.passes();
    assert_eq!(said(e, &members, &keys), started);
}

/// `QM-05`: the same, for a move whose stop is not confirmed: a retry in the wait does nothing,
/// and once the call is over X replays its blocked reply exactly (the target asked for, the
/// assignee kept), beginning no second stop. Injected: the real stop's result, held back and
/// then reported as not confirmed.
#[tokio::test]
async fn a_retry_while_a_manual_move_awaits_its_proof_replays_the_blocked_reply_injected() {
    let e = Ends::new(MemberRole::Worker);
    let b = backup(&e);
    let pane = e.pane(e.key);
    e.queue(e.key, "pending");
    let pass = lead_pass(&e);
    let ledger = e.rt.board.ledger();
    let (members, keys) = ([e.owner, e.seat, b.id], [e.key]);
    inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
    let e = &e;
    let first = held_back(e, &pass, || retries_in_the_wait(e, &pass, &members, &keys));
    assert!(e.rt.unconfirmed_ends.lock().unwrap().is_empty(), "the injection was used");
    assert_eq!(outcomes(&first), [("reserve".to_owned(), "seat".to_owned(), Blocked, Some(NOT_CONFIRMED.to_owned()))]);
    pane.assert_ended();
    let stage = ledger.pending_handoff_get(e.key.task.unwrap()).unwrap().unwrap();
    assert!(stage.blocked);
    let after = said(e, &members, &keys);
    for _ in 0..2 {
        assert_eq!(by_lead(e, &pass, Some("X"), use_backup(true)).unwrap(), first);
    }
    e.passes();
    assert_eq!(said(e, &members, &keys), after);
    assert_eq!(ledger.task(e.key.task.unwrap()).unwrap().unwrap().assignee, Some(e.seat));
}

/// A task's work, as far as a move could have changed it: its program running, the pane, grant,
/// run and turn its terminal is in, anything that ends, moves or errs it, its task, its note
/// unread, and its stop, stage and hold in the ledger.
#[derive(Debug, PartialEq, Eq)]
struct Work {
    runs: bool,
    live: Option<(String, String, Option<i64>, bool)>,
    ending: Option<(bool, bool, Option<String>, Option<String>)>,
    grant: Option<(i64, Option<i64>, i64, Option<u64>)>,
    task: (cf_proto::TaskState, Option<i64>),
    unread: bool,
    stop: Option<cf_ledger::StopProtection>,
    stage: Option<cf_ledger::PendingHandoff>,
    held: bool,
}

fn work(e: &Ends, key: PaneKey, pane: Option<&ControlledPane>, note: i64) -> Work {
    let ledger = e.rt.board.ledger();
    let task = key.task.unwrap();
    let (live, ending) = e.rt.slots().get(&key).map_or((None, None), |slot| {
        let live = slot.live.as_ref().map(|l| (l.pane_id.clone(), l.grant.clone(), l.run_gen(), l.command_running()));
        let ending = (
            slot.stop_guard.is_some(),
            slot.pending_exit.is_some(),
            slot.move_to_backup_at_rest.clone(),
            slot.start_error.clone(),
        );
        (live, Some(ending))
    });
    let grant = pane.and_then(|p| ledger.run_grant_lookup(&p.pass).unwrap());
    let t = ledger.task(task).unwrap().unwrap();
    Work {
        runs: pane.is_some_and(|p| p.handle.snapshot().alive),
        live,
        ending,
        grant: grant.map(|g| (g.member_id, g.task_id, g.run_gen, g.revoked_at_ms)),
        task: (t.state, t.assignee),
        unread: ledger.unread_for_member(key.member).unwrap().iter().any(|m| m.id == note),
        stop: ledger.latest_stop(key.member, key.task).unwrap(),
        stage: ledger.pending_handoff_get(task).unwrap(),
        held: ledger.task_held(task).unwrap(),
    }
}

/// A second task at work beside the first: its own terminal in its turn, on its own grant, with
/// a note of its owner's yet to read. What it is before any call, as [`work`] says it.
#[track_caller]
fn at_work(e: &Ends, pane: &ControlledPane) -> (i64, Work) {
    e.live(pane.key, |live| live.set_command_running(true));
    let note = e.queue(pane.key, "go on");
    let before = work(e, pane.key, Some(pane), note);
    let live = (pane.id.clone(), pane.pass.clone(), Some(pane.run_gen), true);
    assert_eq!(before.live, Some(live));
    assert_eq!(before.ending, Some((false, false, None, None)));
    assert_eq!(before.grant, Some((e.seat, pane.key.task, pane.run_gen, None)));
    assert_eq!(before.task, (cf_proto::TaskState::Working, Some(e.seat)));
    assert!(before.runs && before.unread && !before.held);
    assert_eq!((&before.stop, &before.stage), (&None, &None));
    (note, before)
}

/// `QM-05`, `A2-01` (T-987): a move of two tasks under way is one call and one receipt: X is
/// claimed from the first terminal taken until the whole reply, each task's move in it, is saved,
/// and replays it exactly. Both terminals are taken for the move, each on its own run, and the
/// retries in the wait do nothing to either. The backup takes one: the first commits, and the
/// second's commit finds the backup busy with it, so it is not made, its stage over, its task
/// still its worker's, and its row says so with the backup asked for. Seeded: the second task
/// under way beside the first, as an upgraded board's worker may hold it. Observed: both real
/// stops, the first's positive result held back.
#[tokio::test]
async fn a_retry_while_a_move_of_two_tasks_awaits_its_proof_waits_for_the_whole_reply_observed() {
    let e = Ends::new(MemberRole::Worker);
    let b = backup(&e);
    let second = e.task();
    let [taken, working] = [e.key, second].map(|key| e.pane(key));
    let (note, _) = at_work(&e, &working);
    let pass = lead_pass(&e);
    let ledger = e.rt.board.ledger();
    let (members, keys) = ([e.owner, e.seat, b.id], [e.key, second]);
    let e = &e;
    let mut seen = Vec::new();
    let first = held_back(e, &pass, || {
        seen.push(work(e, second, Some(&working), note));
        retries_in_the_wait(e, &pass, &members, &keys);
        seen.push(work(e, second, Some(&working), note));
    });
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0], seen[1], "the retries do nothing to the second while the first's proof is awaited");
    assert!(seen[0].live.is_none() && seen[0].stage.as_ref().is_some_and(|h| h.to_member == b.id && !h.after_turn));
    let not_made = ("reserve".to_owned(), "seat".to_owned(), NotEligible, None);
    assert_eq!(outcomes(&first), [moved_row(), not_made]);
    taken.assert_ended();
    working.assert_ended();
    let after = work(e, second, Some(&working), note);
    assert_eq!((after.task, after.stage, after.unread), ((cf_proto::TaskState::Working, Some(e.seat)), None, true));
    assert!(after.stop.is_some_and(|p| p.proven_at_ms.is_some() && p.run.run_gen == working.run_gen));
    let assignees = keys.map(|key| ledger.task(key.task.unwrap()).unwrap().unwrap().assignee);
    assert_eq!(assignees, [Some(b.id), Some(e.seat)]);
    let receipt = ledger.operation_receipt_get(&lead_scope(e), "X").unwrap().unwrap();
    assert_eq!(receipt.reply_json, serde_json::to_string(&first).unwrap(), "one receipt for the whole call");
    let after = said(e, &members, &keys);
    for _ in 0..2 {
        assert_eq!(by_lead(e, &pass, Some("X"), use_backup(true)).unwrap(), first);
    }
    assert_eq!(said(e, &members, &keys), after);
    assert!(e.launches().is_empty(), "nothing started by the call or its replays");
}

type Row = (String, String, cf_proto::MoveOutcome, Option<String>);

/// Moved: asked for the backup, and the backup's now.
fn moved_row() -> Row {
    ("reserve".to_owned(), "reserve".to_owned(), Moved, None)
}

/// `QM-05`: what did not change. A call that fails leaves no claim (asked again, it is carried
/// out again and fails the same way); "After turn" with an `op_id` stages once and replays its
/// own reply; with none, it is asked again as before. Observed: a real terminal in its turn.
#[tokio::test]
async fn a_failed_call_leaves_no_claim_and_after_turn_keeps_its_replay_observed() {
    let e = Ends::new(MemberRole::Worker);
    backup(&e);
    let pane = e.pane(e.key);
    let pass = lead_pass(&e);
    let ledger = e.rt.board.ledger();
    let nobody = || by_lead(&e, &pass, Some("E"), BoardCall::MemberToBackup { name: "nobody".to_owned(), now: true });
    for _ in 0..2 {
        assert!(matches!(nobody(), Err(BoardError::NotFound(_))), "{:?}", nobody());
    }
    assert_eq!(ledger.operation_receipt_get(&lead_scope(&e), "E").unwrap(), None);
    e.live(pane.key, |live| live.set_command_running(true));
    let waiting = by_lead(&e, &pass, Some("A"), use_backup(false)).unwrap();
    assert_eq!(outcomes(&waiting), [("reserve".to_owned(), "seat".to_owned(), AfterTurn, None)]);
    let stage = ledger.pending_handoff_get(e.key.task.unwrap()).unwrap().unwrap();
    assert!(stage.after_turn && !stage.blocked);
    assert_eq!(by_lead(&e, &pass, Some("A"), use_backup(false)).unwrap(), waiting);
    assert_eq!(ledger.pending_handoff_get(e.key.task.unwrap()).unwrap().unwrap(), stage);
    another_request(by_lead(&e, &pass, Some("A"), use_backup(true)));
    assert_eq!(ledger.pending_handoff_get(e.key.task.unwrap()).unwrap().unwrap(), stage);
    // With no op_id the request is made again, as it always was.
    assert_eq!(outcomes(&by_lead(&e, &pass, None, use_backup(false)).unwrap()), outcomes(&waiting));
    pane.assert_runs();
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
    let p = project_of(&rt, tmp.path(), "p");
    member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let seat = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let target = member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None, None);
    let task = routed_task_on(&rt, &p, &seat).task.unwrap();
    let other = routed_task_on(&rt, &p, &seat).task.unwrap();
    let ledger = rt.board.ledger();
    let label = cf_proto::board::task_label(task);
    let shown = rt.handle(None, Some("p"), None, None, BoardCall::TaskShow { task_id: Some(label.clone()) }).unwrap();
    let blocked_json = serde_json::to_string(&shown).unwrap();
    let assign = BoardCall::TaskAssign { task_id: label.clone(), member: "w2".to_owned() };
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
    let elsewhere = BoardCall::TaskAssign { task_id: cf_proto::board::task_label(other), member: "w2".to_owned() };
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
            status: StatusSource { settle_ms: 0, first_turn_within_ms: 0 },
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
    let lead = member_on(&e.rt, &e.project, "lead2", MemberRole::Lead, "held", None, None);
    let ledger = e.rt.board.ledger();
    ledger.conversation_set(lead.id, None, "held", "lead2's conversation", 1).unwrap();
    let key = PaneKey::own(lead.id);
    let start = BoardCall::MemberStart { name: "lead2".to_owned() };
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
    assert_eq!(by_person(Some("X"), BoardCall::MemberStart { name: "lead2".to_owned() }).unwrap(), first);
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

// T-949: an automatic quota move and a manual move of another task of the same worker's compete
// for the one backup. Whichever has begun first, backed and still to settle, keeps it.

/// The worker's quota refusal of `pane`'s turn, as its harness reports it (`QM-04`): the board
/// stops that terminal and moves its task to the backup on its own, or holds it there.
fn refuse(e: &Ends, pane: &ControlledPane) {
    let seq = e.live(pane.key, |live| {
        live.telling.status(1, Some(ProgramState::Error));
        live.error_seq
    });
    let quota = cf_harness::record::Refusal {
        at_ms: Some(NOW),
        resets_at_ms: Some(NOW + 1_000),
        ..refusal(cf_harness::record::Refused::Usage)
    };
    e.rt.error_stood(pane.key, &pane.id, seq, None, (Some(quota), None));
}

/// `start` on a thread of its own, the real positive result of the stop it makes held back after
/// the real end of its terminal; `during` meanwhile, given what lets that result go.
fn proof_held<T: Send>(start: impl FnOnce() -> T + Send, during: impl FnOnce(std::sync::mpsc::Sender<()>)) -> T {
    let (ready, waiting) = std::sync::mpsc::channel();
    let (release, resume) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let first = scope.spawn(move || {
            let mut out = None;
            with_delayed_result(ready, resume, || out = Some(start()));
            out.unwrap()
        });
        waiting.recv_timeout(PATIENCE).unwrap();
        during(release);
        first.join().unwrap()
    })
}

/// `pane`'s refusal, the board's own move of its task waiting for the proof of its end, and
/// `during` done in that wait with the board's turn free.
fn refused_held_back(e: &Ends, pane: &ControlledPane, during: impl FnOnce()) {
    proof_held(
        || refuse(e, pane),
        |release| {
            assert!(e.rt.turn.try_lock().is_ok(), "the turn is let go while the proof is awaited");
            during();
            release.send(()).unwrap();
        },
    );
}

/// How the ledger's refusal fact of `key`'s task covers it.
fn coverage(e: &Ends, key: PaneKey) -> Option<cf_ledger::RefusalCoverage> {
    e.rt.board.ledger().task_refusal(key.task.unwrap()).unwrap().map(|fact| fact.coverage)
}

/// The owner's notes that `key`'s task is held, the backup being busy with `other`'s.
fn busy_notes(e: &Ends, key: PaneKey, other: PaneKey) -> usize {
    let busy = format!("The backup is busy with {}.", cf_proto::board::task_label(other.task.unwrap()));
    let unread = e.rt.board.ledger().unread_for_member(e.owner).unwrap();
    unread.iter().filter(|m| m.task_id == key.task && m.body.contains(&busy)).count()
}

/// The refused task: the backup's, moved by the board on its own run's proven stop, the one
/// task the backup holds, and nothing started.
fn moved_by_the_board(e: &Ends, key: PaneKey, pane: &ControlledPane, backup: i64) -> bool {
    let ledger = e.rt.board.ledger();
    let stop = ledger.latest_stop(e.seat, key.task).unwrap();
    ledger.task(key.task.unwrap()).unwrap().unwrap().assignee == Some(backup)
        && coverage(e, key) == Some(cf_ledger::RefusalCoverage::Moved(Party::Board))
        && ledger.open_task_of(backup).unwrap().is_some_and(|t| Some(t.id) == key.task)
        && stop.is_some_and(|p| p.proven_at_ms.is_some() && p.run.run_gen == pane.run_gen)
        && e.launches().is_empty()
}

/// What the ledger and the owner hold of `key`'s refused task, held for the backup `other`'s
/// move takes: its assignee, its fact, its stage, its stop, and the notes saying so.
type HeldFor = (
    Option<i64>,
    Option<cf_ledger::RefusalCoverage>,
    Option<cf_ledger::PendingHandoff>,
    Option<cf_ledger::StopProtection>,
    usize,
);

fn held_for(e: &Ends, key: PaneKey, other: PaneKey) -> HeldFor {
    let ledger = e.rt.board.ledger();
    let task = key.task.unwrap();
    (
        ledger.task(task).unwrap().unwrap().assignee,
        coverage(e, key),
        ledger.pending_handoff_get(task).unwrap(),
        ledger.latest_stop(e.seat, key.task).unwrap(),
        busy_notes(e, key, other),
    )
}

/// `key`'s task, refused while `other`'s move to the backup ended: still its worker's, held with
/// the backup busy with `other`'s task, no stage of its own, its own stop proven, and its owner
/// told so once.
#[track_caller]
fn assert_held_for(seen: &HeldFor, e: &Ends, pane: &ControlledPane, other: PaneKey) {
    let (assignee, fact, stage, stop, notes) = seen;
    assert_eq!(*assignee, Some(e.seat));
    let busy = cf_ledger::HeldWhy::BackupBusy(other.task.unwrap());
    assert_eq!(*fact, Some(cf_ledger::RefusalCoverage::Held(busy)));
    assert_eq!(*stage, None);
    assert!(
        stop.as_ref()
            .is_some_and(|p| p.proven_at_ms.is_some() && p.run.pane_id == pane.id && p.run.run_gen == pane.run_gen),
        "{stop:?}"
    );
    assert_eq!(*notes, 1, "told once");
}

/// The owner's notes that `key`'s task is moved to the backup.
/// `QM-04`, `A2-01` (T-987): two quota refusals of the same worker's tasks for its one backup.
/// The first's automatic move waits for the proof of its terminal's end; the second, refused in
/// that wait, takes its own stop and, proven first, commits: the backup holds it. The first's
/// proof then comes, and its commit finds the backup busy: it is held, still its worker's, with
/// the backup busy with the second, no stage, its own stop proven, and its owner told once. Only
/// the second starts. Observed: both real stops; the first's result held back. Seeded: the
/// second task.
#[tokio::test]
async fn a_refusal_whose_backup_a_sibling_took_first_is_held_busy_at_its_commit_observed() {
    let e = Ends::new(MemberRole::Worker);
    let b = backup(&e);
    let second = e.task();
    let [first, refusing] = [e.key, second].map(|key| e.pane(key));
    e.live(second, |live| live.set_command_running(true));
    let e = &e;
    let mut in_wait = None;
    refused_held_back(e, &first, || {
        refuse(e, &refusing);
        refusing.assert_ended();
        in_wait = Some(moved_by_the_board(e, second, &refusing, b.id));
    });
    assert_eq!(in_wait, Some(true), "the second commits while the first's proof is awaited");
    first.assert_ended();
    assert_held_for(&held_for(e, e.key, second), e, &first, second);
    assert!(moved_by_the_board(e, second, &refusing, b.id));
    e.passes();
    assert_held_for(&held_for(e, e.key, second), e, &first, second);
    let moved = second.task.unwrap().to_string();
    assert!(e.launches().iter().all(|l| l.task.as_deref() == Some(moved.as_str())), "{:?}", e.launches());
}

fn moved_notes(e: &Ends, key: PaneKey) -> usize {
    let unread = e.rt.board.ledger().unread_for_member(e.owner).unwrap();
    unread.iter().filter(|m| m.task_id == key.task && m.body.contains(" is moved to @reserve")).count()
}

/// `QM-05`, `QM-07`, `QM-A19` (T-949): a manual move "Now" has taken its task's terminal and is
/// off the turn; the run's real positive result is published, and the pane's own watcher's look
/// at the same end ([`BoardRuntime::end_leftovers`]) confirms it first, lifting its guard and
/// recording its proof, before the move's owner has the turn back. A real pass in that gap,
/// with no turn held, leaves the stage to its owner: nothing moves, and nobody is told. The
/// owner then makes the move once and replies with what it did: moved, the backup asked for and
/// recorded as the assignee. The lead's own immediate move is told by that reply alone; the
/// person's, to the lead, once. Observed: the real stop, its result, the watcher's look and the
/// pass. Seeded: the ordering, by holding the call's own taken moves (`take_worker_moves`) and
/// finishing them (`finish_manual_moves`) after the watcher's look and the pass, as the call
/// does with the turn again.
#[tokio::test]
async fn a_pass_leaves_a_leads_manual_move_to_it_after_another_look_confirmed_its_end_observed() {
    left_to_its_owner(true);
}

/// As [`a_pass_leaves_a_leads_manual_move_to_it_after_another_look_confirmed_its_end_observed`],
/// the move the person's "Now", whose success the lead is told of once.
#[tokio::test]
async fn a_pass_leaves_the_persons_manual_move_to_it_after_another_look_confirmed_its_end_observed() {
    left_to_its_owner(false);
}

fn left_to_its_owner(by_lead: bool) {
    let e = Ends::new(MemberRole::Worker);
    let b = backup(&e);
    let taken = e.pane(e.key);
    let ledger = e.rt.board.ledger();
    let task = e.key.task.unwrap();
    let caller = if by_lead { Caller::Member(ledger.member(e.owner).unwrap().unwrap()) } else { Caller::Person };
    let manual = {
        let _turn = e.rt.turn.lock().unwrap();
        e.rt.take_worker_moves(&caller, &e.project, &e.member(), &b, true).unwrap()
    };
    assert!(manual.takes_terminals(), "by lead: {by_lead}");
    let stage = ledger.pending_handoff_get(task).unwrap().unwrap();
    assert!(!stage.after_turn && !stage.blocked && stage.to_member == b.id, "{stage:?}");
    let ends = e.rt.end_manual_runs(&manual);
    assert_eq!(ends, [true], "by lead: {by_lead}");
    taken.assert_ended();
    assert!(e.rt.end_leftovers(&taken.handle), "by lead: {by_lead}");
    assert!(e.slot(e.key, |slot| slot.stop_guard.is_none() && slot.live.is_none()), "by lead: {by_lead}");
    let proof = ledger.latest_stop(e.seat, e.key.task).unwrap().unwrap();
    assert!(
        proof.proven_at_ms.is_some() && proof.run.run_gen == taken.run_gen && Some(proof.id) == stage.protection_id
    );
    e.rt.after_turn_moves();
    let in_gap = (
        ledger.pending_handoff_get(task).unwrap(),
        ledger.task(task).unwrap().unwrap().assignee,
        moved_notes(&e, e.key),
    );
    let reply = {
        let _turn = e.rt.turn.lock().unwrap();
        e.rt.finish_manual_moves(&caller, manual, &ends).unwrap()
    };
    let told = usize::from(!by_lead);
    let after = (
        outcomes(&reply),
        ledger.task(task).unwrap().unwrap().assignee,
        ledger.pending_handoff_get(task).unwrap(),
        moved_notes(&e, e.key),
    );
    // The pass leaves the stage to its owner; the owner replies with the move it made.
    let expected = ((Some(stage), Some(e.seat), 0), (vec![moved_row()], Some(b.id), None, told));
    assert_eq!((in_gap, after), expected, "by lead: {by_lead}");
    assert_eq!(ledger.latest_stop(e.seat, e.key.task).unwrap(), Some(proof));
    assert!(e.launches().is_empty(), "by lead: {by_lead}");
    e.passes();
    assert_eq!(moved_notes(&e, e.key), told, "by lead: {by_lead}");
    let launched: Vec<Option<String>> = e.launches().into_iter().map(|l| l.task).collect();
    assert_eq!(launched, [Some(task.to_string())], "by lead: {by_lead}: the backup starts the moved task once");
}

/// `QM-05` (T-949): a manual move "Now" whose operation took its run and was let go unfinished,
/// its stop with it, leaves its stage to nobody. While that operation lives, a pass leaves the
/// stage to it; once it is gone, a pass makes the move once its end is confirmed, and the
/// task's lead, who has no reply, is told once. Observed: the real stop, its result, the
/// watcher's look and the passes. Seeded: the operation let go unfinished (its taken moves
/// dropped).
#[tokio::test]
async fn a_pass_makes_a_manual_move_its_operation_let_go_unfinished_observed() {
    let e = Ends::new(MemberRole::Worker);
    let b = backup(&e);
    let taken = e.pane(e.key);
    let ledger = e.rt.board.ledger();
    let task = e.key.task.unwrap();
    let caller = Caller::Member(ledger.member(e.owner).unwrap().unwrap());
    let manual = {
        let _turn = e.rt.turn.lock().unwrap();
        e.rt.take_worker_moves(&caller, &e.project, &e.member(), &b, true).unwrap()
    };
    assert!(manual.takes_terminals());
    assert_eq!(e.rt.end_manual_runs(&manual), [true]);
    taken.assert_ended();
    assert!(e.rt.end_leftovers(&taken.handle));
    e.rt.after_turn_moves();
    let stage = ledger.pending_handoff_get(task).unwrap();
    assert!(stage.is_some_and(|h| !h.blocked), "left to its operation while it lives");
    assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat));
    drop(manual);
    e.rt.after_turn_moves();
    let made = (
        ledger.task(task).unwrap().unwrap().assignee,
        ledger.pending_handoff_get(task).unwrap(),
        moved_notes(&e, e.key),
    );
    assert_eq!(made, (Some(b.id), None, 1));
    e.passes();
    assert_eq!(moved_notes(&e, e.key), 1);
    let launched: Vec<Option<String>> = e.launches().into_iter().map(|l| l.task).collect();
    assert_eq!(launched, [Some(task.to_string())], "the backup starts the moved task once");
}

/// The notes that `key`'s task was not moved, its terminal's end not confirmed: the person's,
/// and its lead's.
fn held_notes(e: &Ends, key: PaneKey) -> (usize, usize) {
    let ledger = e.rt.board.ledger();
    let held = "was NOT moved to backup";
    let person = ledger.messages_for_person(e.project.id).unwrap();
    let lead = ledger.unread_for_member(e.owner).unwrap();
    (
        person.iter().filter(|m| m.task_id == key.task && m.body.contains(held)).count(),
        lead.iter().filter(|m| m.task_id == key.task && m.body.contains(held)).count(),
    )
}

/// `QM-05`, `QM-07`, `QM-A19` (T-951): [`left_to_its_owner`]'s other order. A manual move "Now"
/// has taken its task's terminal and let the turn go; before its owner's very first look at that
/// run's end ([`BoardRuntime::end_manual_runs`]), the pane's own watcher
/// ([`BoardRuntime::end_leftovers`]) waits for the same end, proves it and lifts its guard, and
/// the pane is let go: nothing of that run is left for the owner to wait for. That run's own
/// proof, recorded first, is its end: the owner makes the move once and replies moved, the
/// backup asked for and recorded as the assignee, and nobody is told that the move is held. The
/// lead's own move is told by that reply alone; the person's, to the lead, once. Observed: the
/// real stop, its result, the watcher's look and the pass. Seeded: the ordering, by holding the
/// call's own taken moves (`take_worker_moves`) until after the watcher's look and the pass.
#[tokio::test]
async fn a_leads_manual_move_proven_by_its_watcher_before_the_lead_looks_is_made_once_observed() {
    proven_before_its_owner(true, false);
}

/// As [`a_leads_manual_move_proven_by_its_watcher_before_the_lead_looks_is_made_once_observed`],
/// the move the person's "Now", whose success the lead is told of once.
#[tokio::test]
async fn the_persons_manual_move_proven_by_its_watcher_before_it_looks_is_made_once_observed() {
    proven_before_its_owner(false, false);
}

/// As [`a_leads_manual_move_proven_by_its_watcher_before_the_lead_looks_is_made_once_observed`],
/// the taken run's program exiting by itself first (its input ends) and reaped, and only then
/// its watcher's look. Observed: that exit too.
#[tokio::test]
async fn a_manual_move_whose_run_exits_by_itself_and_is_proven_before_its_owner_looks_is_made_once_observed() {
    proven_before_its_owner(true, true);
}

fn proven_before_its_owner(by_lead: bool, by_itself: bool) {
    let case = format!("by lead: {by_lead}, by itself: {by_itself}");
    let e = Ends::new(MemberRole::Worker);
    let b = backup(&e);
    let taken = e.pane(e.key);
    let ledger = e.rt.board.ledger();
    let task = e.key.task.unwrap();
    let caller = if by_lead { Caller::Member(ledger.member(e.owner).unwrap().unwrap()) } else { Caller::Person };
    let manual = {
        let _turn = e.rt.turn.lock().unwrap();
        e.rt.take_worker_moves(&caller, &e.project, &e.member(), &b, true).unwrap()
    };
    assert!(manual.takes_terminals(), "{case}");
    let stage = ledger.pending_handoff_get(task).unwrap().unwrap();
    assert!(!stage.after_turn && !stage.blocked && stage.to_member == b.id, "{stage:?}");
    if by_itself {
        taken.handle.write_input(b"\x04").unwrap();
        taken.wait_reaped();
    }
    // The watcher's look, first: the run's real end, proven, its guard lifted, its pane let go.
    assert!(e.rt.end_leftovers(&taken.handle), "{case}");
    taken.assert_ended();
    let proof = ledger.latest_stop(e.seat, e.key.task).unwrap().unwrap();
    let first = (
        e.slot(e.key, |slot| slot.stop_guard.is_none() && slot.guarded_tree.is_none() && slot.live.is_none()),
        e.rt.panes.get(&taken.id).is_none(),
        proof.proven_at_ms.is_some()
            && proof.run.pane_id == taken.id
            && proof.run.run_gen == taken.run_gen
            && proof.run.host_open == ledger.host_open()
            && Some(proof.id) == stage.protection_id,
    );
    assert_eq!(first, (true, true, true), "{case}");
    e.rt.after_turn_moves();
    assert_eq!(ledger.pending_handoff_get(task).unwrap().as_ref(), Some(&stage), "{case}: left to its owner");
    // The owner's very first look: nothing of its run is left to wait for.
    let ends = e.rt.end_manual_runs(&manual);
    let reply = {
        let _turn = e.rt.turn.lock().unwrap();
        e.rt.finish_manual_moves(&caller, manual, &ends).unwrap()
    };
    let told = usize::from(!by_lead);
    let after = (
        ends,
        outcomes(&reply),
        ledger.task(task).unwrap().unwrap().assignee,
        ledger.pending_handoff_get(task).unwrap(),
        moved_notes(&e, e.key),
        held_notes(&e, e.key),
    );
    assert_eq!(after, (vec![true], vec![moved_row()], Some(b.id), None, told, (0, 0)), "{case}");
    assert_eq!(ledger.latest_stop(e.seat, e.key.task).unwrap(), Some(proof), "{case}");
    assert!(e.launches().is_empty(), "{case}");
    e.passes();
    assert_eq!((moved_notes(&e, e.key), held_notes(&e, e.key)), (told, (0, 0)), "{case}");
    let launched: Vec<Option<String>> = e.launches().into_iter().map(|l| l.task).collect();
    assert_eq!(launched, [Some(task.to_string())], "{case}: the backup starts the moved task once");
}

/// `QM-05`, `QM-A33` (T-951): the control of [`proven_before_its_owner`]. The owner of a manual
/// move "Now" looks first, and its own wait for that run's end is not confirmed; the watcher's
/// later look proves the same end and lifts its guard. That proof, late, changes nothing of the
/// owner's result: the move is blocked, once, with its notice to the person and the lead, and the
/// task stays with its worker; passes move and start nothing. Observed: the real stop, the
/// watcher's look and the passes. Injected: the owner's own result reported as not confirmed.
/// Seeded: the ordering, as in [`proven_before_its_owner`].
#[tokio::test]
async fn a_manual_moves_own_unconfirmed_end_stays_blocked_whatever_its_watcher_proves_later_injected() {
    let e = Ends::new(MemberRole::Worker);
    let b = backup(&e);
    let taken = e.pane(e.key);
    let ledger = e.rt.board.ledger();
    let task = e.key.task.unwrap();
    let caller = Caller::Member(ledger.member(e.owner).unwrap().unwrap());
    let manual = {
        let _turn = e.rt.turn.lock().unwrap();
        e.rt.take_worker_moves(&caller, &e.project, &e.member(), &b, true).unwrap()
    };
    assert!(manual.takes_terminals());
    let stage = ledger.pending_handoff_get(task).unwrap().unwrap();
    inject_unconfirmed(&e.rt, &taken.id, taken.run_gen);
    let ends = e.rt.end_manual_runs(&manual);
    assert_eq!(ends, [false]);
    taken.assert_ended();
    assert!(e.rt.end_leftovers(&taken.handle));
    let proof = ledger.latest_stop(e.seat, e.key.task).unwrap().unwrap();
    assert!(proof.proven_at_ms.is_some() && Some(proof.id) == stage.protection_id);
    assert!(e.slot(e.key, |slot| slot.stop_guard.is_none()));
    e.rt.after_turn_moves();
    assert_eq!(ledger.pending_handoff_get(task).unwrap().as_ref(), Some(&stage), "left to its owner");
    let reply = {
        let _turn = e.rt.turn.lock().unwrap();
        e.rt.finish_manual_moves(&caller, manual, &ends).unwrap()
    };
    let blocked = ("reserve".to_owned(), "seat".to_owned(), Blocked, Some(NOT_CONFIRMED.to_owned()));
    assert_eq!(outcomes(&reply), [blocked]);
    let frozen = ledger.pending_handoff_get(task).unwrap().unwrap();
    assert!(frozen.blocked && frozen.stage_id == stage.stage_id, "{frozen:?}");
    assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat));
    assert_eq!(held_notes(&e, e.key), (1, 1));
    e.passes();
    assert_eq!(ledger.pending_handoff_get(task).unwrap(), Some(frozen));
    assert_eq!((held_notes(&e, e.key), moved_notes(&e, e.key)), ((1, 1), 0));
    assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat));
    assert!(e.launches().is_empty());
}

/// `QM-05` (T-951): where nothing of a protected run is left for the operation that took it to
/// wait for, only that run's own proof is its end ([`BoardRuntime::end_protected_run`]). Once the
/// watcher has proven a manual move's run first: that pane and generation under another task, or
/// under the seat itself, a later generation, an earlier host's open and another pane are each
/// not that run, and none is an end; nor is a run of another task with nothing left whose own
/// protection is unproven, though an older run of that task is proven. An unprotected caller
/// ([`BoardRuntime::end_detached_run`]) still finds no end. The exact run's own proof is its end,
/// and the owner then makes the move once. Observed: the real stop, its result and the watcher's
/// look. Seeded: the ordering; the other task's two protections, through the ledger's own calls.
#[tokio::test]
async fn only_its_own_runs_proof_ends_a_protected_run_nothing_of_which_is_left_seeded() {
    let e = Ends::new(MemberRole::Worker);
    let b = backup(&e);
    let taken = e.pane(e.key);
    let ledger = e.rt.board.ledger();
    let task = e.key.task.unwrap();
    let caller = Caller::Member(ledger.member(e.owner).unwrap().unwrap());
    let manual = {
        let _turn = e.rt.turn.lock().unwrap();
        e.rt.take_worker_moves(&caller, &e.project, &e.member(), &b, true).unwrap()
    };
    assert!(manual.takes_terminals());
    let other = e.task();
    assert!(e.rt.end_leftovers(&taken.handle));
    taken.assert_ended();
    let run = ledger.latest_stop(e.seat, e.key.task).unwrap().unwrap();
    assert!(run.proven_at_ms.is_some() && e.rt.panes.get(&taken.id).is_none());
    let run = run.run;
    let gone_pane = |pane: &str, run_gen: i64| cf_ledger::StopRun {
        task_id: other.task,
        pane_id: pane.to_owned(),
        run_gen,
        ..run.clone()
    };
    let older = gone_pane("cf4-test-older-pane", run.run_gen + 10);
    ledger.protect_stop(&older).unwrap();
    assert!(ledger.record_stop_proof(&older, NOW).unwrap());
    let unproven = gone_pane("cf4-test-unproven-pane", run.run_gen + 11);
    ledger.protect_stop(&unproven).unwrap();
    let not_that_run = [
        cf_ledger::StopRun { task_id: other.task, ..run.clone() },
        cf_ledger::StopRun { task_id: None, ..run.clone() },
        cf_ledger::StopRun { run_gen: run.run_gen + 1, ..run.clone() },
        cf_ledger::StopRun { host_open: run.host_open - 1, ..run.clone() },
        cf_ledger::StopRun { pane_id: "cf4-test-other-pane".to_owned(), ..run.clone() },
        unproven.clone(),
    ];
    let ended: Vec<bool> = not_that_run.iter().map(|other| e.rt.end_protected_run(other)).collect();
    assert_eq!(ended, [false; 6]);
    assert!(ledger.stop_protection(&unproven).unwrap().is_some_and(|p| p.proven_at_ms.is_none()));
    assert!(!e.rt.end_detached_run(e.key, &run.pane_id), "an unprotected caller finds no end");
    assert!(e.rt.end_protected_run(&older), "each run's own proof is its end");
    assert!(e.rt.end_protected_run(&run));
    let ends = e.rt.end_manual_runs(&manual);
    let reply = {
        let _turn = e.rt.turn.lock().unwrap();
        e.rt.finish_manual_moves(&caller, manual, &ends).unwrap()
    };
    assert_eq!((ends, outcomes(&reply)), (vec![true], vec![moved_row()]));
    assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(b.id));
    assert_eq!(held_notes(&e, e.key), (0, 0));
}
