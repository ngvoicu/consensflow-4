//! `QM-05`, `QM-A32`, `QM-A33` (T-947): `task assign` of a task held for a usage or credit limit,
//! given to another member through the hold's own stop, by exactly one of three cases: the hold's
//! stop still ending (the request joins that one stop off the board's turn), already proven (one
//! transaction), or already not confirmed (blocked at once, in one transaction). Each case
//! answers with the task as the store records it, and its receipt says the same.
//!
//! Each test says what it observes (`observed`: real stops of real children, their results as
//! they came, only held back), what it injects (`injected`: the real stop's result reported as
//! not confirmed) and what it seeds (`seeded`: the ledger's own rows written through its API).
#![cfg(unix)]

use super::*;
use cf_proto::board::Coverage;
use teardown::{inject_unconfirmed, with_delayed_result, ControlledPane, Ends, PATIENCE};

const NO_LONGER: &str = "is no longer the one asked for: nothing was done";

/// A spent usage allowance, as a harness reports it.
fn spent() -> cf_harness::record::Refusal {
    cf_harness::record::Refusal {
        at_ms: Some(NOW),
        resets_at_ms: Some(NOW + 1_000),
        ..refusal(cf_harness::record::Refused::Usage)
    }
}

/// `pane`'s turn ends in `why`, and stands: the board takes it as it does a harness's own.
fn fail(e: &Ends, pane: &ControlledPane, why: cf_harness::record::Refusal) {
    let seq = e.live(pane.key, |live| {
        live.telling.status(1, Some(ProgramState::Error));
        live.error_seq
    });
    e.rt.error_stood(pane.key, &pane.id, seq, None, (Some(why), None));
}

/// The worker the held task is given to.
fn target(e: &Ends) -> cf_ledger::Member {
    member_on(&e.rt, &e.project, "w4", MemberRole::Worker, "stand", None)
}

/// A run grant of `member`'s own terminal, as a launch issues it.
fn pass_of(e: &Ends, member: i64) -> String {
    let pass = format!("{GRANT_PREFIX}{member}-{}", Uuid::new_v4());
    e.rt.board.ledger().run_grant_issue(&pass, member, None, 1, NOW).unwrap();
    pass
}

fn chief(e: &Ends) -> i64 {
    e.rt.board.ledger().chief(e.project.id).unwrap().unwrap().id
}

fn label(e: &Ends) -> String {
    cf_proto::board::task_label(e.key.task.unwrap())
}

fn assign(e: &Ends, to: &str) -> BoardCall {
    assign_to(label(e), to)
}

/// A call through the board's own dispatch: a member's with its pass, the person's without.
fn ask(e: &Ends, pass: Option<&str>, op_id: Option<&str>, call: BoardCall) -> Result<BoardReply, BoardError> {
    e.rt.handle(pass, Some("p"), None, op_id, call)
}

fn view(reply: &BoardReply) -> &cf_proto::TaskView {
    match reply {
        BoardReply::Task { task } => task,
        other => panic!("not a task: {other:?}"),
    }
}

fn coverage(reply: &BoardReply) -> Coverage {
    view(reply).refusal.as_ref().expect("its refusal").coverage.clone()
}

/// The receipt saved for `op_id`, as its reply: none while it is pending.
fn receipt(e: &Ends, scope: &str, op_id: &str) -> Option<BoardReply> {
    let saved = e.rt.board.ledger().operation_receipt_get(scope, op_id).unwrap()?;
    saved.pending_stage.is_none().then(|| serde_json::from_str(&saved.reply_json).unwrap())
}

fn pending(e: &Ends, scope: &str, op_id: &str) -> bool {
    e.rt.board.ledger().operation_receipt_get(scope, op_id).unwrap().is_some_and(|r| r.pending_stage.is_some())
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

/// Everything a request could have changed of the held task and of who is told of it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Kept {
    task: (cf_proto::TaskState, Option<i64>, Option<i64>),
    needs: Vec<i64>,
    fact: Option<cf_ledger::MemberBlock>,
    stage: Option<cf_ledger::PendingHandoff>,
    unread: Vec<usize>,
    person: usize,
    launches: usize,
}

fn kept(e: &Ends, w4: i64) -> Kept {
    let l = e.rt.board.ledger();
    let id = e.key.task.unwrap();
    let task = l.task(id).unwrap().unwrap();
    Kept {
        task: (task.state, task.assignee, task.given_by),
        needs: l.task_dependencies_of(id).unwrap(),
        fact: l.member_block(e.seat).unwrap(),
        stage: l.pending_handoff_get(id).unwrap(),
        unread: [e.seat, e.owner, chief(e), w4].map(|m| l.unread_for_member(m).unwrap().len()).to_vec(),
        person: l.unread_for_person(e.project.id).unwrap().len(),
        launches: e.launches().len(),
    }
}

/// A held task whose hold's stop is proven: its terminal ended for real, and seen to.
fn proven_hold(e: &Ends) -> ControlledPane {
    let pane = e.pane(e.key);
    fail(e, &pane, spent());
    pane.assert_ended();
    let l = e.rt.board.ledger();
    assert!(l.member_block(e.seat).unwrap().unwrap().tasks.iter().any(|t| Some(t.task_id) == e.key.task));
    assert!(l.latest_stop(e.seat, e.key.task).unwrap().unwrap().proven_at_ms.is_some());
    assert!(e.rt.start_blocked(e.key).is_none());
    pane
}

type Reply = Result<BoardReply, BoardError>;

/// Runs `call` on a thread of its own, and comes back once the task's stage is `staged` (looked
/// at again at each change the board announces), or once the call is over: a call that is over
/// before it staged anything fails the test, with what it came to. Its reply comes later.
fn asked<'s, 'e: 's>(
    scope: &'s std::thread::Scope<'s, 'e>,
    e: &'e Ends,
    staged: impl Fn(Option<cf_ledger::PendingHandoff>) -> bool + Send + 'e,
    call: impl FnOnce() -> Reply + Send + 'e,
) -> std::sync::mpsc::Receiver<Reply> {
    let task = e.key.task.unwrap();
    let is_staged = move || staged(e.rt.board.ledger().pending_handoff_get(task).unwrap());
    let (seen, waiting) = std::sync::mpsc::channel();
    let mut changes = e.rt.subscribe();
    let over = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (said, reply) = std::sync::mpsc::channel();
    scope.spawn({
        let (over, seen) = (over.clone(), seen.clone());
        move || {
            said.send(call()).unwrap();
            over.store(true, std::sync::atomic::Ordering::SeqCst);
            e.rt.announce(e.seat);
            let _ = seen.send(());
        }
    });
    let staged_now = Arc::new(std::sync::atomic::AtomicBool::new(false));
    scope.spawn({
        let staged_now = staged_now.clone();
        move || loop {
            if is_staged() {
                staged_now.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = seen.send(());
                return;
            }
            if over.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if let Err(tokio::sync::broadcast::error::RecvError::Closed) = changes.blocking_recv() {
                return;
            }
        }
    });
    waiting.recv_timeout(PATIENCE).expect("staged, or over");
    if !staged_now.load(std::sync::atomic::Ordering::SeqCst) {
        panic!("over before it staged anything: {:?}", reply.recv_timeout(PATIENCE));
    }
    reply
}

/// The hold of `pane`'s run, its stop's result held back after the real end was seen, while
/// `during` runs; then that result is let go.
fn during_hold<'e>(e: &'e Ends, pane: &'e ControlledPane, during: impl for<'s> FnOnce(&'s std::thread::Scope<'s, 'e>)) {
    let (ready, waiting) = std::sync::mpsc::channel();
    let (release, resume) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        // Dropped as this unwinds, so that a failing test lets the stop's result go at once.
        let release = release;
        scope.spawn(move || with_delayed_result(ready, resume, || fail(e, pane, spent())));
        waiting.recv_timeout(PATIENCE).unwrap();
        let l = e.rt.board.ledger();
        assert!(e.rt.turn.try_lock().is_ok());
        assert!(l.member_block(e.seat).unwrap().unwrap().tasks.iter().any(|t| Some(t.task_id) == e.key.task));
        assert!(l.stop_unproven(e.seat, e.key.task).unwrap());
        assert_eq!(teardown::Snapshot::of(&e.rt, e.key).stop_guard, Some((pane.id.clone(), pane.run_gen, false)));
        during(scope);
        release.send(()).unwrap();
    });
    pane.assert_ended();
}

/// The task's fact while a request waits: still `held`, never `moving`, with no stage of its own.
#[track_caller]
fn still_held(e: &Ends) {
    let block = e.rt.board.ledger().member_block(e.seat).unwrap().unwrap();
    assert!(block.tasks.iter().any(|t| Some(t.task_id) == e.key.task));
}

/// QM-A32, case 2: the hold's stop proven before the request. The owning Lead, the person and
/// the Chief (of a task it gave) each give it on once, in one transaction, with its receipt.
#[tokio::test]
async fn proven_hold_is_given_on_once_in_one_transaction_observed() {
    for caller in ["lead", "person", "chief"] {
        let e = Ends::new(MemberRole::Worker);
        let w4 = target(&e);
        let l = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pre = l.task_add(e.project.id, "before", "done before", 1).unwrap();
        l.task_set_state(pre.id, cf_proto::TaskState::Finished, 1).unwrap();
        l.task_dependencies_add(task, &[pre.id]).unwrap();
        let (pass, scope, by, owner) = match caller {
            "lead" => (Some(pass_of(&e, e.owner)), format!("m:{}", e.owner), Party::Member(e.owner), e.owner),
            "chief" => {
                l.task_set_given_by(task, Some(chief(&e))).unwrap();
                (Some(pass_of(&e, chief(&e))), format!("m:{}", chief(&e)), Party::Member(chief(&e)), chief(&e))
            }
            _ => (None, "person".to_owned(), Party::Person, e.owner),
        };
        e.queue(e.key, "an unread question's answer");
        let pane = proven_hold(&e);
        let before = kept(&e, w4.id);
        let owner_unread = l.unread_for_member(owner).unwrap().len();
        let call = if pass.is_some() { assign_worker(label(&e)) } else { assign_to(label(&e), "w4") };
        let reply = ask(&e, pass.as_deref(), Some("A"), call.clone()).unwrap();
        assert_eq!(view(&reply).assignee.as_deref(), Some("w4"), "{caller}");
        assert_eq!(view(&reply).state, cf_proto::TaskState::Queued, "{caller}");
        assert!(matches!(coverage(&reply), Coverage::Moved { to, .. } if to == "w4"), "{caller}");
        assert_eq!(receipt(&e, &scope, "A").as_ref(), Some(&reply), "{caller}");
        let moved = l.task(task).unwrap().unwrap();
        assert_eq!((moved.assignee, moved.given_by), (Some(w4.id), before.task.2), "{caller}");
        assert_eq!(l.task_dependencies_of(task).unwrap(), before.needs, "{caller}");
        let fact = l.refusal_provenance_of_task(task).unwrap().pop().unwrap();
        assert_eq!((fact.by, fact.to_member_id), (by, Some(w4.id)), "{caller}");
        assert!(l.pending_handoff_get(task).unwrap().is_none(), "{caller}");
        // The coordinator that moved it itself is told nothing; one that did not, once.
        let told = usize::from(caller == "person");
        assert_eq!(l.unread_for_member(owner).unwrap().len(), owner_unread + told, "{caller}");
        assert!(l.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_some(), "{caller}");
        // The same request again replays its reply and changes nothing.
        let after = kept(&e, w4.id);
        assert_eq!(ask(&e, pass.as_deref(), Some("A"), call.clone()).unwrap(), reply, "{caller}");
        assert_eq!(kept(&e, w4.id), after, "{caller}");
        // One executor: the member named starts it once, and nothing starts on the held one.
        e.passes();
        e.passes();
        assert_eq!(e.launches().len(), 1, "{caller}");
        e.started(PaneKey { member: w4.id, task: Some(task) }).assert_runs();
        assert!(e.rt.slots().get(&e.key).is_none_or(|slot| slot.live.is_none()), "{caller}");
        // A fresh request finds it on hold no more.
        let again = ask(&e, pass.as_deref(), Some("B"), call);
        assert!(matches!(again, Err(BoardError::Refused(_))), "{caller}: {again:?}");
        assert!(receipt(&e, &scope, "B").is_none(), "{caller}");
    }
}

/// QM-A32, lined target: the member named is busy, so the task waits at the end of its line.
#[tokio::test]
async fn proven_hold_to_a_busy_member_waits_at_the_end_of_its_line_observed() {
    let e = Ends::new(MemberRole::Worker);
    let w4 = target(&e);
    let l = e.rt.board.ledger();
    let busy = routed_task_on(&e.rt, &e.project, &w4);
    proven_hold(&e);
    let reply = ask(&e, None, Some("A"), assign_to(label(&e), "w4")).unwrap();
    assert_eq!(view(&reply).assignee.as_deref(), Some("w4"));
    assert_eq!(view(&reply).state, cf_proto::TaskState::Lined);
    assert_eq!(receipt(&e, "person", "A").as_ref(), Some(&reply));
    assert_eq!(l.task(busy.task.unwrap()).unwrap().unwrap().state, cf_proto::TaskState::Working);
    e.passes();
    let held = e.key.task.unwrap().to_string();
    assert!(e.launches().iter().all(|launch| launch.task.as_deref() != Some(held.as_str())));
}

/// QM-A33, case 3: the hold's stop already not confirmed. The request is blocked at once, in one
/// transaction with its receipt, and stays so: Try again is refused, and nothing commits or starts
/// on a later pass, after a late proof too. The same request replays its blocked reply; a fresh
/// one, after the proof, commits once.
#[tokio::test]
async fn unconfirmed_hold_blocks_at_once_and_a_fresh_request_after_its_proof_commits_once_injected() {
    let e = Ends::new(MemberRole::Worker);
    let w4 = target(&e);
    let l = e.rt.board.ledger();
    let task = e.key.task.unwrap();
    let pane = e.pane(e.key);
    inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
    fail(&e, &pane, spent());
    pane.assert_ended();
    assert_eq!(teardown::Snapshot::of(&e.rt, e.key).stop_guard, Some((pane.id.clone(), pane.run_gen, true)));
    let blocked = ask(&e, None, Some("A"), assign_to(label(&e), "w4")).unwrap();
    assert_eq!(view(&blocked).assignee.as_deref(), Some("seat"));
    assert_eq!(coverage(&blocked), Coverage::Blocked { to: "w4".to_owned() });
    assert_eq!(receipt(&e, "person", "A").as_ref(), Some(&blocked));
    assert_eq!(l.pending_handoff_get(task).unwrap().unwrap().to_member, w4.id);
    assert!(l.pending_handoff_get(task).unwrap().unwrap().blocked);
    let before = kept(&e, w4.id);
    e.passes();
    assert!(e.launches().is_empty());
    assert!(e.rt.start_blocked(e.key).is_some());
    assert!(e.start().is_err());
    assert_eq!(ask(&e, None, Some("A"), assign_to(label(&e), "w4")).unwrap(), blocked);
    assert_eq!(kept(&e, w4.id), before);
    // The end confirmed late: nothing commits by itself, and the replay stays the same.
    e.rt.seen_ended(&pane.id);
    assert!(e.rt.end_leftovers(&pane.handle));
    assert!(e.rt.start_blocked(e.key).is_none());
    assert!(l.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
    e.passes();
    assert!(e.launches().is_empty());
    assert_eq!(kept(&e, w4.id), before);
    assert_eq!(ask(&e, None, Some("A"), assign_to(label(&e), "w4")).unwrap(), blocked);
    // A fresh request commits once.
    let moved = ask(&e, None, Some("B"), assign_to(label(&e), "w4")).unwrap();
    assert_eq!(view(&moved).assignee.as_deref(), Some("w4"));
    assert!(matches!(coverage(&moved), Coverage::Moved { to, .. } if to == "w4"));
    assert_eq!(receipt(&e, "person", "B").as_ref(), Some(&moved));
    e.passes();
    e.passes();
    assert_eq!(e.launches().len(), 1);
    assert_eq!(ask(&e, None, Some("A"), assign_to(label(&e), "w4")).unwrap(), blocked);
    assert_eq!(ask(&e, None, Some("B"), assign_to(label(&e), "w4")).unwrap(), moved);
}

/// QM-A32/QM-A33, case 1, positive: while the hold's one stop is still ending, the owning Lead
/// gives the task to @w4 with X, then again with a fresh Y. Y replaces X's stage and finishes X
/// as superseded, with the task as recorded; retries of X and Y repeat nothing; X reused for
/// another request is refused. Released, only Y commits, once, joining that one stop.
#[tokio::test]
async fn ending_hold_joins_its_one_stop_replacement_and_replay_observed() {
    let e = Ends::new(MemberRole::Worker);
    let w4 = target(&e);
    let l = e.rt.board.ledger();
    let task = e.key.task.unwrap();
    let pane = e.pane(e.key);
    let pass = pass_of(&e, e.owner);
    let scope_of_lead = format!("m:{}", e.owner);
    let other = l.task_add(e.project.id, "other", "another task", 1).unwrap().id;
    let (mut x, mut y) = (None, None);
    let mut superseded = None;
    let mut stage_x = 0;
    during_hold(&e, &pane, |scope| {
        let before = kept(&e, w4.id);
        let starts = e.rt.run_gen.load(std::sync::atomic::Ordering::SeqCst);
        x = Some(asked(scope, &e, |h| h.is_some(), || ask(&e, Some(&pass), Some("X"), assign_worker(label(&e)))));
        let staged = l.pending_handoff_get(task).unwrap().unwrap();
        assert!(!staged.blocked && !staged.after_turn);
        assert_eq!((staged.to_member, staged.asked_by), (w4.id, Party::Member(e.owner)));
        stage_x = staged.stage_id;
        still_held(&e);
        assert!(pending(&e, &scope_of_lead, "X"));
        // The same request again repeats nothing; X for another request is refused.
        in_progress(ask(&e, Some(&pass), Some("X"), assign_worker(label(&e))));
        let elsewhere = assign_worker(cf_proto::board::task_label(other));
        another_request(ask(&e, Some(&pass), Some("X"), elsewhere));
        let say = BoardCall::Say { to: "seat".into(), body: "another call".into(), task_id: Some(label(&e)) };
        another_request(ask(&e, Some(&pass), Some("X"), say));
        let with_x = kept(&e, w4.id);
        assert_eq!(Kept { stage: None, ..with_x }, Kept { stage: None, ..before.clone() });
        // A fresh Y, naming the same member, replaces X's stage and finishes X as superseded.
        y = Some(asked(
            scope,
            &e,
            move |h| h.is_some_and(|h| h.stage_id != stage_x),
            || ask(&e, Some(&pass), Some("Y"), assign_worker(label(&e))),
        ));
        still_held(&e);
        assert!(pending(&e, &scope_of_lead, "Y"));
        let x_said = receipt(&e, &scope_of_lead, "X").expect("X finished as superseded");
        assert_eq!(view(&x_said).assignee.as_deref(), Some("seat"));
        assert_eq!(coverage(&x_said), Coverage::Held { not_moved_to: None });
        assert_eq!(ask(&e, Some(&pass), Some("X"), assign_worker(label(&e))).unwrap(), x_said);
        in_progress(ask(&e, Some(&pass), Some("Y"), assign_worker(label(&e))));
        superseded = Some(x_said);
        // No move, no note, no start, no new stop meanwhile.
        let during = kept(&e, w4.id);
        assert_eq!(Kept { stage: None, ..during }, Kept { stage: None, ..before.clone() });
        assert_eq!(e.rt.run_gen.load(std::sync::atomic::Ordering::SeqCst), starts);
        assert!(e.rt.start_blocked(e.key).is_some());
    });
    let superseded = superseded.unwrap();
    let x = x.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
    let y = y.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
    // X's own reply is its receipt: the task as it was recorded, not moved.
    assert_eq!(x, superseded);
    assert_eq!(view(&y).assignee.as_deref(), Some("w4"));
    assert!(matches!(coverage(&y), Coverage::Moved { to, .. } if to == "w4"));
    assert_eq!(receipt(&e, &scope_of_lead, "Y").as_ref(), Some(&y));
    assert!(l.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
    assert!(l.pending_handoff_get(task).unwrap().is_none());
    let fact = l.refusal_provenance_of_task(task).unwrap().pop().unwrap();
    assert_eq!((fact.by, fact.to_member_id), (Party::Member(e.owner), Some(w4.id)));
    // Automatic handling is quiet. The Lead made the move itself.
    assert!(l.unread_for_member(e.owner).unwrap().is_empty());
    e.passes();
    e.passes();
    assert_eq!(e.launches().len(), 1);
    // A replay or a late completion of X changes nothing for Y.
    let after = kept(&e, w4.id);
    assert_eq!(ask(&e, Some(&pass), Some("X"), assign_worker(label(&e))).unwrap(), superseded);
    assert_eq!(ask(&e, Some(&pass), Some("Y"), assign_worker(label(&e))).unwrap(), y);
    assert_eq!(kept(&e, w4.id), after);
    assert_ne!(stage_x, 0);
}

/// QM-A33, case 1, negative: released with an injected negative, the waiting request is blocked,
/// with its receipt. A late proof commits nothing by itself and the replay stays blocked; a fresh
/// request then commits once.
#[tokio::test]
async fn ending_hold_joins_its_one_stop_and_blocks_injected() {
    let e = Ends::new(MemberRole::Worker);
    let w4 = target(&e);
    let l = e.rt.board.ledger();
    let task = e.key.task.unwrap();
    let pane = e.pane(e.key);
    let pass = pass_of(&e, e.owner);
    let scope_of_lead = format!("m:{}", e.owner);
    inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
    let mut x = None;
    during_hold(&e, &pane, |scope| {
        x = Some(asked(scope, &e, |h| h.is_some(), || ask(&e, Some(&pass), Some("X"), assign_worker(label(&e)))));
        still_held(&e);
        in_progress(ask(&e, Some(&pass), Some("X"), assign_worker(label(&e))));
    });
    let blocked = x.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
    assert_eq!(view(&blocked).assignee.as_deref(), Some("seat"));
    assert_eq!(coverage(&blocked), Coverage::Blocked { to: "w4".to_owned() });
    assert_eq!(receipt(&e, &scope_of_lead, "X").as_ref(), Some(&blocked));
    assert!(l.pending_handoff_get(task).unwrap().unwrap().blocked);
    assert!(l.pending_handoff_get(task).unwrap().unwrap().blocked);
    assert!(e.rt.start_blocked(e.key).is_some());
    let before = kept(&e, w4.id);
    e.passes();
    assert!(e.launches().is_empty());
    assert!(e.rt.end_leftovers(&pane.handle));
    assert!(l.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
    e.passes();
    assert_eq!(kept(&e, w4.id), before);
    assert_eq!(ask(&e, Some(&pass), Some("X"), assign_worker(label(&e))).unwrap(), blocked);
    let moved = ask(&e, Some(&pass), Some("Z"), assign_worker(label(&e))).unwrap();
    assert_eq!(view(&moved).assignee.as_deref(), Some("w4"));
    e.passes();
    e.passes();
    assert_eq!(e.launches().len(), 1);
    assert_eq!(ask(&e, Some(&pass), Some("X"), assign_worker(label(&e))).unwrap(), blocked);
}

/// Case 1 with no `op_id`s, by the person: the first request, replaced, is told nothing was done;
/// only the second commits, once. The owning Lead is told once, by the move.
#[tokio::test]
async fn ending_hold_without_op_ids_by_the_person_observed() {
    let e = Ends::new(MemberRole::Worker);
    let w4 = target(&e);
    let l = e.rt.board.ledger();
    let task = e.key.task.unwrap();
    let pane = e.pane(e.key);
    let (mut x, mut y) = (None, None);
    during_hold(&e, &pane, |scope| {
        x = Some(asked(scope, &e, |h| h.is_some(), || ask(&e, None, None, assign_to(label(&e), "w4"))));
        let stage_x = l.pending_handoff_get(task).unwrap().unwrap().stage_id;
        y = Some(asked(
            scope,
            &e,
            move |h| h.is_some_and(|h| h.stage_id != stage_x),
            || ask(&e, None, None, assign_to(label(&e), "w4")),
        ));
        still_held(&e);
        assert!(l.unread_for_member(e.owner).unwrap().is_empty());
    });
    match x.unwrap().recv_timeout(PATIENCE).unwrap() {
        Err(BoardError::Refused(why)) if why.contains(NO_LONGER) => {}
        other => panic!("{other:?}"),
    }
    let y = y.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
    assert_eq!(view(&y).assignee.as_deref(), Some("w4"));
    let fact = l.refusal_provenance_of_task(task).unwrap().pop().unwrap();
    assert_eq!((fact.by, fact.to_member_id), (Party::Person, Some(w4.id)));
    assert_eq!(l.unread_for_member(e.owner).unwrap().len(), 1);
    e.passes();
    e.passes();
    assert_eq!(e.launches().len(), 1);
}

/// Case 1, interrupted while it waits: a pause (resumed or not), the Lead's pass revoked, a Stop
/// of the held member, or the host closing. Nothing is moved and nothing starts. The waiting
/// request is finished with the task as recorded (its move not committed), so nothing of it stays
/// claimed, except on a close: the next host finishes it blocked. A fresh request then commits once.
#[tokio::test]
async fn ending_hold_interrupted_commits_nothing_observed() {
    for interruption in ["pause", "pause and resume", "pass revoked", "stop", "close"] {
        let e = Ends::new(MemberRole::Worker);
        let w4 = target(&e);
        let l = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pane = e.pane(e.key);
        let pass = pass_of(&e, e.owner);
        let scope_of_lead = format!("m:{}", e.owner);
        let mut x = None;
        during_hold(&e, &pane, |scope| {
            x = Some(asked(scope, &e, |h| h.is_some(), || ask(&e, Some(&pass), Some("X"), assign_worker(label(&e)))));
            match interruption {
                "pause" => e.rt.set_paused(e.project.id, true),
                "pause and resume" => {
                    e.rt.set_paused(e.project.id, true);
                    e.rt.set_paused(e.project.id, false);
                }
                "pass revoked" => l.run_grant_revoke_token(&pass, NOW).unwrap(),
                "stop" => assert!(!e.stop()),
                _ => e.rt.closing(),
            }
        });
        let x = x.unwrap().recv_timeout(PATIENCE).unwrap();
        assert_eq!(l.task(task).unwrap().unwrap().assignee, Some(e.seat), "{interruption}");
        e.passes();
        assert!(e.launches().is_empty(), "{interruption}");
        assert!(l.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some(), "{interruption}");
        if interruption == "close" {
            assert!(x.is_err(), "{x:?}");
            // Left for the next host, which finishes it blocked: nothing commits by itself.
            assert!(pending(&e, &scope_of_lead, "X"));
            assert!(!l.pending_handoff_get(task).unwrap().unwrap().blocked);
            still_held(&e);
            continue;
        }
        let said = receipt(&e, &scope_of_lead, "X").expect("finished");
        assert_eq!(view(&said).assignee.as_deref(), Some("seat"), "{interruption}");
        assert!(
            matches!(coverage(&said), Coverage::Held { not_moved_to: Some(ref to) } if to == "w4"),
            "{interruption}: {said:?}"
        );
        match &x {
            Ok(reply) => assert_eq!(reply, &said, "{interruption}"),
            Err(BoardError::Refused(why)) if interruption == "pause" => assert!(why.contains("unavailable"), "{why}"),
            Err(error) => assert_eq!(interruption, "pass revoked", "{error:?}"),
        }
        assert!(l.pending_handoff_get(task).unwrap().is_none(), "{interruption}");
        let fact = l.member_block(e.seat).unwrap().unwrap();
        assert_eq!(fact.tasks.iter().find(|t| t.task_id == task).unwrap().not_moved_to, Some(w4.id), "{interruption}");
        if interruption == "pause" {
            e.call(BoardCall::ProjectResume).unwrap();
        }
        let moved = ask(&e, None, Some("fresh"), assign_to(label(&e), "w4")).unwrap();
        assert_eq!(view(&moved).assignee.as_deref(), Some("w4"), "{interruption}");
        e.passes();
        e.passes();
        assert_eq!(e.launches().len(), 1, "{interruption}");
    }
}

/// Case 1 and the person's Stop of the held member while its hold's stop still ends: the Stop
/// spends the request then waiting (X), and no other. A fresh request after it (Y), before that
/// stop's result, is carried out by that result: moved with it confirmed, blocked without (then,
/// after a late proof, a fresh request moves it once). Nothing starts on the stopped member,
/// which stays stopped, its pass dead; the one start is the task's, on the member named.
fn stop_then_a_fresh_request(e: &Ends, confirmed: bool) {
    let w4 = target(e);
    let l = e.rt.board.ledger();
    let task = e.key.task.unwrap();
    let held = task.to_string();
    let pane = e.pane(e.key);
    let lead = pass_of(e, e.owner);
    let seat_pass = pass_of(e, e.seat);
    let scope_of_lead = format!("m:{}", e.owner);
    if !confirmed {
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
    }
    let (mut x, mut y) = (None, None);
    let (mut superseded, mut told) = (None, None);
    during_hold(e, &pane, |scope| {
        x = Some(asked(scope, e, |h| h.is_some(), || ask(e, Some(&lead), Some("X"), assign_worker(label(e)))));
        let stage_x = l.pending_handoff_get(task).unwrap().unwrap().stage_id;
        assert!(!e.stop());
        assert!(l.member(e.seat).unwrap().unwrap().stopped);
        assert!(l.run_grant_lookup(&seat_pass).unwrap().unwrap().revoked_at_ms.is_some());
        still_held(e);
        told = Some(l.unread_for_member(e.owner).unwrap().len());
        y = Some(asked(
            scope,
            e,
            move |h| h.is_some_and(|h| h.stage_id != stage_x),
            || ask(e, Some(&lead), Some("Y"), assign_worker(label(e))),
        ));
        still_held(e);
        let x_said = receipt(e, &scope_of_lead, "X").expect("X finished as superseded");
        assert_eq!(view(&x_said).assignee.as_deref(), Some("seat"));
        assert_eq!(coverage(&x_said), Coverage::Held { not_moved_to: None });
        superseded = Some(x_said);
    });
    let superseded = superseded.unwrap();
    assert_eq!(x.unwrap().recv_timeout(PATIENCE).unwrap().unwrap(), superseded);
    let y = y.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
    assert_eq!(receipt(e, &scope_of_lead, "Y").as_ref(), Some(&y));
    if confirmed {
        assert_eq!(view(&y).assignee.as_deref(), Some("w4"));
        assert!(matches!(coverage(&y), Coverage::Moved { to, .. } if to == "w4"));
    } else {
        assert_eq!(view(&y).assignee.as_deref(), Some("seat"));
        assert_eq!(coverage(&y), Coverage::Blocked { to: "w4".to_owned() });
        e.passes();
        assert!(e.launches().is_empty());
        assert!(e.rt.end_leftovers(&pane.handle));
        let moved = ask(e, Some(&lead), Some("Z"), assign_worker(label(e))).unwrap();
        assert_eq!(view(&moved).assignee.as_deref(), Some("w4"));
    }
    assert_eq!(l.task(task).unwrap().unwrap().assignee, Some(w4.id));
    e.passes();
    e.passes();
    let launches = e.launches();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert_eq!(launches[0].task.as_deref(), Some(held.as_str()));
    assert!(l.member(e.seat).unwrap().unwrap().stopped);
    assert!(e.rt.board.caller(Some(&seat_pass)).is_err());
    // The Lead gave it on itself: it is told nothing more.
    assert_eq!(l.unread_for_member(e.owner).unwrap().len(), told.unwrap());
    // Replays change nothing.
    let after = kept(e, w4.id);
    assert_eq!(ask(e, Some(&lead), Some("X"), assign_worker(label(e))).unwrap(), superseded);
    assert_eq!(ask(e, Some(&lead), Some("Y"), assign_worker(label(e))).unwrap(), y);
    e.passes();
    assert_eq!(kept(e, w4.id), after);
}

#[tokio::test]
async fn a_stop_before_a_fresh_request_spends_only_the_waiting_one_observed() {
    stop_then_a_fresh_request(&Ends::new(MemberRole::Worker), true);
}

#[tokio::test]
async fn a_stop_before_a_fresh_request_spends_only_the_waiting_one_injected() {
    stop_then_a_fresh_request(&Ends::new(MemberRole::Worker), false);
}

/// Case 1, negative, with a proof that came late: the original wait's own word, not confirmed,
/// decides. A proof of the same run present once the waiting request has the board's turn again
/// (seeded: written through the ledger's own API before that word is given, as a later look
/// would write it) turns it into neither a move nor a move not committed: it is blocked, with
/// its receipt. The proof is kept: only a fresh request moves the task, once.
#[tokio::test]
async fn ending_hold_not_confirmed_blocks_its_request_though_a_proof_came_late_injected_seeded() {
    let e = Ends::new(MemberRole::Worker);
    let w4 = target(&e);
    let l = e.rt.board.ledger();
    let task = e.key.task.unwrap();
    let pane = e.pane(e.key);
    let pass = pass_of(&e, e.owner);
    let scope_of_lead = format!("m:{}", e.owner);
    inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
    let mut x = None;
    during_hold(&e, &pane, |scope| {
        x = Some(asked(scope, &e, |h| h.is_some(), || ask(&e, Some(&pass), Some("X"), assign_worker(label(&e)))));
        still_held(&e);
        let run = l.latest_stop(e.seat, Some(task)).unwrap().unwrap().run;
        assert!(l.record_stop_proof(&run, NOW).unwrap());
    });
    let blocked = x.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
    assert_eq!(view(&blocked).assignee.as_deref(), Some("seat"));
    assert_eq!(coverage(&blocked), Coverage::Blocked { to: "w4".to_owned() });
    assert_eq!(receipt(&e, &scope_of_lead, "X").as_ref(), Some(&blocked));
    assert!(l.pending_handoff_get(task).unwrap().unwrap().blocked);
    assert!(l.pending_handoff_get(task).unwrap().unwrap().blocked);
    assert!(l.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
    let before = kept(&e, w4.id);
    e.passes();
    e.passes();
    assert!(e.launches().is_empty());
    assert_eq!(kept(&e, w4.id), before);
    assert_eq!(ask(&e, Some(&pass), Some("X"), assign_worker(label(&e))).unwrap(), blocked);
    let moved = ask(&e, Some(&pass), Some("Z"), assign_worker(label(&e))).unwrap();
    assert_eq!(view(&moved).assignee.as_deref(), Some("w4"));
    e.passes();
    e.passes();
    assert_eq!(e.launches().len(), 1);
    assert_eq!(ask(&e, Some(&pass), Some("X"), assign_worker(label(&e))).unwrap(), blocked);
}

/// A held request whose caller's pass is revoked is refused as any call with that pass is, and
/// is never answered by what the board did meanwhile:
/// - replaced while it waits (X): not handed the task by its finished receipt. That record
///   stays, and the same caller with a valid pass is given it;
/// - case 2 by a Lead whose pass is revoked while its call waits for the board's turn: refused,
///   as a call that came after it is; nothing is moved, saved or started. Observed with the turn
///   held by the test; the call's own look at its pass before the turn is not ordered against
///   the revocation (no hook), so this guards the outcome either way.
#[tokio::test]
async fn a_held_request_whose_pass_is_revoked_is_refused_not_answered_observed() {
    {
        let e = Ends::new(MemberRole::Worker);
        target(&e);
        let l = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pane = e.pane(e.key);
        let pass = pass_of(&e, e.owner);
        let scope_of_lead = format!("m:{}", e.owner);
        let (mut x, mut y) = (None, None);
        let mut superseded = None;
        during_hold(&e, &pane, |scope| {
            x = Some(asked(scope, &e, |h| h.is_some(), || ask(&e, Some(&pass), Some("X"), assign_worker(label(&e)))));
            let stage_x = l.pending_handoff_get(task).unwrap().unwrap().stage_id;
            l.run_grant_revoke_token(&pass, NOW).unwrap();
            y = Some(asked(
                scope,
                &e,
                move |h| h.is_some_and(|h| h.stage_id != stage_x),
                || ask(&e, None, Some("Y"), assign_to(label(&e), "w4")),
            ));
            superseded = Some(receipt(&e, &scope_of_lead, "X").expect("X finished as superseded"));
        });
        match x.unwrap().recv_timeout(PATIENCE).unwrap() {
            Err(BoardError::NotAllowed(why)) if why.contains("revoked") => {}
            other => panic!("not refused: {other:?}"),
        }
        let y = y.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
        assert_eq!(view(&y).assignee.as_deref(), Some("w4"));
        assert_eq!(receipt(&e, "person", "Y").as_ref(), Some(&y));
        let superseded = superseded.unwrap();
        assert_eq!(coverage(&superseded), Coverage::Held { not_moved_to: None });
        assert_eq!(receipt(&e, &scope_of_lead, "X").as_ref(), Some(&superseded));
        assert!(ask(&e, Some(&pass), Some("X"), assign_worker(label(&e))).is_err());
        let again = pass_of(&e, e.owner);
        assert_eq!(ask(&e, Some(&again), Some("X"), assign_worker(label(&e))).unwrap(), superseded);
        e.passes();
        e.passes();
        assert_eq!(e.launches().len(), 1);
    }
    let e = Ends::new(MemberRole::Worker);
    let w4 = target(&e);
    let l = e.rt.board.ledger();
    let task = e.key.task.unwrap();
    proven_hold(&e);
    let pass = pass_of(&e, e.owner);
    let scope_of_lead = format!("m:{}", e.owner);
    let before = kept(&e, w4.id);
    let reply = std::thread::scope(|scope| {
        let turn = e.rt.turn.lock().unwrap();
        let call = scope.spawn(|| ask(&e, Some(&pass), Some("A"), assign_worker(label(&e))));
        l.run_grant_revoke_token(&pass, NOW).unwrap();
        drop(turn);
        call.join().unwrap()
    });
    match reply {
        Err(BoardError::NotAllowed(why)) if why.contains("revoked") => {}
        other => panic!("not refused: {other:?}"),
    }
    assert_eq!(l.task(task).unwrap().unwrap().assignee, Some(e.seat));
    assert!(l.operation_receipt_get(&scope_of_lead, "A").unwrap().is_none());
    e.passes();
    assert_eq!(kept(&e, w4.id), before);
    let moved = ask(&e, None, Some("B"), assign_to(label(&e), "w4")).unwrap();
    assert_eq!(view(&moved).assignee.as_deref(), Some("w4"));
    e.passes();
    e.passes();
    assert_eq!(e.launches().len(), 1);
}

/// The selector hazard: a held assignment's stage waiting for its hold's stop is never taken for
/// a manual move to settle, after that stop's end too, with or without an `op_id`. Seeded: the
/// stage is written through the ledger's own API, as the held assignment writes it.
#[tokio::test]
async fn waiting_held_assignment_never_commits_by_itself_seeded() {
    let e = Ends::new(MemberRole::Worker);
    let w4 = target(&e);
    let l = e.rt.board.ledger();
    let task = e.key.task.unwrap();
    let pane = e.pane(e.key);
    let mut staged = None;
    during_hold(&e, &pane, |_| {
        let stop = l.latest_stop(e.seat, Some(task)).unwrap().unwrap();
        let request = cf_ledger::HandoffRequest {
            task_id: task,
            from_member: e.seat,
            to_member: w4.id,
            why: "given on by the person",
            asked_by: Party::Person,
            run: cf_ledger::HandoffRun::Join(&stop.run),
            reservation: None,
        };
        l.pending_handoff_stage(request, None, None, NOW).unwrap();
        staged = l.pending_handoff_get(task).unwrap();
    });
    assert!(l.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
    let before = kept(&e, w4.id);
    assert_eq!(before.stage, staged);
    e.passes();
    assert_eq!(kept(&e, w4.id), before);
    still_held(&e);
}

/// Every refusal of `task assign` stays: a worker caller, a Lead that does not own the task,
/// naming the held member, naming its backup, an ordinary task under way, and a task stopped by
/// rate. Nothing is changed by any of them, and no receipt is saved.
#[tokio::test]
async fn held_assignment_keeps_every_refusal_observed() {
    let e = Ends::new(MemberRole::Worker);
    let w4 = target(&e);
    let l = e.rt.board.ledger();
    let reserve = member_on(&e.rt, &e.project, "reserve", MemberRole::Worker, "stand", None);
    l.member_set_stopped(reserve.id, true).unwrap();
    let other_lead = member_on(&e.rt, &e.project, "other", MemberRole::Lead, "stand", None);
    let under_way = routed_task_on(&e.rt, &e.project, &w4);
    for (key, name) in [(PaneKey::own(other_lead.id), "other"), (under_way, "w4")] {
        let live = dummy_live_pane(name, name, Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
        e.rt.slots().entry(key).or_default().live = Some(live);
    }
    l.task_set_given_by(under_way.task.unwrap(), Some(e.owner)).unwrap();
    proven_hold(&e);
    assert!(l.member_block(e.seat).unwrap().unwrap().tasks.iter().any(|t| Some(t.task_id) == e.key.task));
    let lead = pass_of(&e, e.owner);
    let worker = pass_of(&e, w4.id);
    let stranger = pass_of(&e, other_lead.id);
    let before = kept(&e, w4.id);
    let refused = |pass: Option<&str>, call: BoardCall, words: &str| {
        match ask(&e, pass, Some("R"), call) {
            Err(BoardError::Refused(why) | BoardError::NotAllowed(why)) if why.contains(words) => {}
            other => panic!("{words}: {other:?}"),
        }
        assert_eq!(kept(&e, w4.id), before, "{words}");
        for scope in
            ["person".to_owned(), format!("m:{}", e.owner), format!("m:{}", w4.id), format!("m:{}", other_lead.id)]
        {
            assert!(l.operation_receipt_get(&scope, "R").unwrap().is_none(), "{words}");
        }
    };
    refused(Some(&worker), assign_worker(label(&e)), "only the Chief");
    refused(Some(&stranger), assign_worker(label(&e)), "owner");
    refused(Some(&lead), assign(&e, "seat"), "person");
    refused(None, assign(&e, "reserve"), "unavailable");
    refused(Some(&lead), assign_worker(cf_proto::board::task_label(under_way.task.unwrap())), "already given out");
}

/// Rate is not exhaustion: a task stopped by a rate refusal is still "already given out", and
/// its terminal stays live in its error.
#[tokio::test]
async fn rate_stopped_task_is_still_already_given_out_observed() {
    let e = Ends::new(MemberRole::Worker);
    let w4 = target(&e);
    let pane = e.pane(e.key);
    let rate = cf_harness::record::Refusal {
        at_ms: Some(NOW),
        resets_at_ms: None,
        ..refusal(cf_harness::record::Refused::Rate)
    };
    fail(&e, &pane, rate);
    let before = kept(&e, w4.id);
    assert!(before.fact.is_none());
    match ask(&e, None, Some("R"), assign_to(label(&e), "w4")) {
        Err(BoardError::Refused(why)) if why.contains("already given out") => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(kept(&e, w4.id), before);
    assert!(e.rt.board.ledger().operation_receipt_get("person", "R").unwrap().is_none());
    pane.assert_runs();
}

/// The host recreated on the same store (QM-A33). Without the hold's proof the request is blocked
/// at once, with its receipt, and its replay says the same; with the proof recorded before the
/// close, a fresh request commits once. Seeded: the hold, its run's protection and its proof are
/// written through the ledger's own API, as the hold writes them.
#[tokio::test]
async fn reopened_hold_blocks_without_proof_and_commits_once_with_it_seeded() {
    for proven in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, _) = file_runtime(tmp.path());
        let p = project_with_chief(&rt, tmp.path(), "p");
        let seat = member_on(&rt, &p, "seat", MemberRole::Worker, "mock", None);
        let w4 = member_on(&rt, &p, "w4", MemberRole::Worker, "mock", None);
        let key = routed_task_on(&rt, &p, &seat);
        let task = key.task.unwrap();
        let ledger = rt.board.ledger();
        let run = cf_ledger::StopRun {
            member_id: seat.id,
            task_id: key.task,
            pane_id: "fixture".into(),
            run_gen: 1,
            host_open: ledger.host_open(),
        };
        ledger.protect_stop(&run).unwrap();
        block_on(ledger, key);
        if proven {
            assert!(ledger.record_stop_proof(&run, NOW).unwrap());
        }
        drop(rt);
        let (rt, _) = file_runtime(tmp.path());
        let ledger = rt.board.ledger();
        rt.set_paused(p.id, false);
        let call = assign_to(cf_proto::board::task_label(task), "w4");
        let reply = rt.handle(None, Some("p"), None, Some("A"), call.clone()).unwrap();
        let saved = ledger.operation_receipt_get("person", "A").unwrap().unwrap();
        assert_eq!(serde_json::from_str::<BoardReply>(&saved.reply_json).unwrap(), reply, "{proven}");
        assert!(ledger.member_block(seat.id).unwrap().is_some());
        if proven {
            assert_eq!(view(&reply).assignee.as_deref(), Some("w4"));
            let fact = ledger.refusal_provenance_of_task(task).unwrap().pop().unwrap();
            assert_eq!((fact.by, fact.to_member_id), (Party::Person, Some(w4.id)));
            assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        } else {
            assert_eq!(view(&reply).assignee.as_deref(), Some("seat"));
            assert_eq!(coverage(&reply), Coverage::Blocked { to: "w4".to_owned() });
            assert_eq!(ledger.pending_handoff_get(task).unwrap().unwrap().to_member, w4.id);
            assert!(ledger.pending_handoff_get(task).unwrap().unwrap().blocked);
            assert!(rt.start_blocked(key).is_some());
        }
        let task_after = ledger.task(task).unwrap().unwrap();
        assert_eq!(rt.handle(None, Some("p"), None, Some("A"), call).unwrap(), reply, "{proven}");
        assert_eq!(ledger.task(task).unwrap().unwrap(), task_after, "{proven}");
    }
}
#[tokio::test]
async fn m6309_project_retry_recovers_only_current_holds_once() {
    let e = Ends::new(MemberRole::Worker);
    let ledger = e.rt.board.ledger();
    let seat = PaneKey::own(chief(&e));
    let lead = PaneKey::own(e.owner);
    let sibling = e.task();
    let healthy = e.pane(sibling);
    let worker = e.pane(e.key);
    let chief_pane = e.pane(seat);
    let lead_pane = e.pane(lead);
    let unread = [seat, lead, e.key].map(|key| e.queue(key, "continue here"));
    let start = std::sync::Barrier::new(3);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            start.wait();
            fail(&e, &chief_pane, spent());
        });
        scope.spawn(|| {
            start.wait();
            fail(&e, &lead_pane, refusal(cf_harness::record::Refused::Credits));
        });
        start.wait();
        fail(&e, &worker, spent());
    });
    worker.assert_ended();
    let retry = |op| ask(&e, None, Some(op), BoardCall::ProjectRetryQuota);
    assert!(ask(&e, Some(&chief_pane.pass), None, BoardCall::ProjectRetryQuota).is_err());
    e.rt.set_paused(e.project.id, true);
    assert!(retry("paused").is_err());
    e.rt.set_paused(e.project.id, false);
    assert!(e.launches().is_empty());
    // Two windows race. Replaying either receipt must return its original count.
    let click = std::sync::Barrier::new(2);
    let request = |op| {
        click.wait();
        let reply = retry(op).unwrap();
        assert_eq!(retry(op).unwrap(), reply);
        let BoardReply::QuotaRetries { requested } = reply else { panic!("unexpected retry reply") };
        requested
    };
    let mut counts = std::thread::scope(|scope| {
        let first = scope.spawn(|| request("one"));
        [request("two"), first.join().unwrap()]
    });
    counts.sort();
    assert_eq!(counts, [0, 3]);
    e.until(|e| [seat, lead, e.key].iter().all(|key| e.slot(*key, |s| s.live.is_some()))).await;
    chief_pane.assert_ended();
    lead_pane.assert_ended();
    healthy.assert_runs();
    assert_eq!(e.launches().len(), 3);
    for id in unread {
        assert!(ledger.message(id).unwrap().unwrap().read_at_ms.is_none());
    }
    for key in [lead, seat, e.key] {
        assert!(ledger.member_block(key.member).unwrap().is_some());
        let next = e.started(key);
        let (caller, _link) = e.connect(&next);
        e.rt.record_report(key, &next.id, Some((ProgramState::Working, None)));
        e.rt.handle_member(&caller, Some(&next.pass), None, None, Some("read-work"), BoardCall::Inbox).unwrap();
        let end = e.rt.record_report(key, &next.id, Some((ProgramState::Done, None))).unwrap();
        e.rt.turn_ended_as_known(end, None, Some("resumed"), None);
        assert!(ledger.member_block(key.member).unwrap().is_none());
    }
    assert_eq!(retry("three").unwrap(), BoardReply::QuotaRetries { requested: 0 });
    assert_eq!(e.launches().len(), 3);
}

#[tokio::test]
async fn m6309_retry_skips_stopped_transferred_closed_and_unproven_work() {
    for case in ["stop", "transfer", "cancel", "done", "unproven", "cooldown"] {
        let e = Ends::new(MemberRole::Worker);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pane = e.pane(e.key);
        if case == "unproven" {
            inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        }
        fail(&e, &pane, spent());
        pane.assert_ended();
        match case {
            "stop" => ledger.member_set_stopped(e.seat, true).unwrap(),
            "transfer" => ledger.task_set_assignee(task, Some(target(&e).id), NOW).unwrap(),
            "cancel" => ledger.task_set_state(task, cf_proto::TaskState::Cancelled, NOW).unwrap(),
            "done" => ledger.task_set_state(task, cf_proto::TaskState::Done, NOW).unwrap(),
            "cooldown" => ledger.member_cooldown_set(e.seat, NOW + 100_000, "repeated harness errors").unwrap(),
            "unproven" => assert!(ledger.stop_unproven(e.seat, Some(task)).unwrap()),
            _ => unreachable!(),
        }
        let before = ledger.member_block(e.seat).unwrap();
        assert_eq!(e.call(BoardCall::ProjectRetryQuota).unwrap(), BoardReply::QuotaRetries { requested: 0 }, "{case}");
        assert_eq!(ledger.member_block(e.seat).unwrap(), before);
        assert!(e.launches().is_empty(), "{case}");
    }
}

#[tokio::test]
async fn m6309_one_wake_for_a_lead_with_an_interrupted_feature_and_empty_inbox() {
    let e = Ends::new(MemberRole::Lead);
    let task = routed_task_on(&e.rt, &e.project, &e.member()).task;
    let ledger = e.rt.board.ledger();
    let first = e.pane(e.key);
    fail(&e, &first, spent());
    assert!(ledger.unread_for_member(e.seat).unwrap().is_empty());
    assert_eq!(e.call(BoardCall::ProjectRetryQuota).unwrap(), BoardReply::QuotaRetries { requested: 1 });
    e.until(|e| e.slot(e.key, |s| s.live.as_ref().is_some_and(|l| l.pane_id != first.id))).await;
    first.assert_ended();
    let _turn = e.rt.turn.lock().unwrap();
    let inbox = ledger.unread_for_member(e.seat).unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].task_id, task);
    assert_eq!(inbox[0].kind, cf_proto::MessageKind::Nudge);
    assert!(!e.rt.board.wake_retried_seat(&e.member()).unwrap());
    assert_eq!(e.launches().len(), 1);
}

#[tokio::test]
async fn m6309_lead_retry_does_not_follow_a_replacement_feature_during_stop() {
    let e = Ends::new(MemberRole::Lead);
    let task = routed_task_on(&e.rt, &e.project, &e.member()).task.unwrap();
    let first = e.pane(e.key);
    fail(&e, &first, spent());
    let member = e.member();
    let stale = retry_call(e.rt.board.ledger(), member.id);
    let ledger = e.rt.board.ledger();
    ledger.task_set_state(task, cf_proto::TaskState::Cancelled, NOW).unwrap();
    let replacement = routed_task_on(&e.rt, &e.project, &member);
    assert!(e.call(stale).is_err());
    first.assert_ended();
    assert!(e.launches().is_empty());
    assert!(ledger.unread_for_member(e.seat).unwrap().is_empty());
    assert_ne!(replacement.task, Some(task));
}
