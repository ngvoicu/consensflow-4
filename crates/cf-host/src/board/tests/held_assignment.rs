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
use cf_ledger::{HeldWhy, RefusalCoverage};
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
    member_on(&e.rt, &e.project, "w4", MemberRole::Worker, "stand", None, None)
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
    BoardCall::TaskAssign { task_id: label(e), member: to.to_owned() }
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
    fact: Option<cf_ledger::Refusal>,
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
        fact: l.refusal(e.seat, Some(id)).unwrap(),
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
    assert!(matches!(l.refusal(e.seat, e.key.task).unwrap().unwrap().coverage, RefusalCoverage::Held(_)));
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
        assert_eq!(l.refusal(e.seat, e.key.task).unwrap().unwrap().coverage, RefusalCoverage::Held(HeldWhy::NoBackup));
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
    let fact = e.rt.board.ledger().refusal(e.seat, e.key.task).unwrap().unwrap();
    assert_eq!((fact.coverage, fact.stage_id), (RefusalCoverage::Held(HeldWhy::NoBackup), None));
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
        let reply = ask(&e, pass.as_deref(), Some("A"), assign(&e, "w4")).unwrap();
        assert_eq!(view(&reply).assignee.as_deref(), Some("w4"), "{caller}");
        assert_eq!(view(&reply).state, cf_proto::TaskState::Queued, "{caller}");
        assert!(matches!(coverage(&reply), Coverage::Moved { to, .. } if to == "w4"), "{caller}");
        assert_eq!(receipt(&e, &scope, "A").as_ref(), Some(&reply), "{caller}");
        let moved = l.task(task).unwrap().unwrap();
        assert_eq!((moved.assignee, moved.given_by), (Some(w4.id), before.task.2), "{caller}");
        assert_eq!(l.task_dependencies_of(task).unwrap(), before.needs, "{caller}");
        let fact = l.refusal(e.seat, Some(task)).unwrap().unwrap();
        assert_eq!((fact.coverage, fact.to_member_id), (RefusalCoverage::Moved(by), Some(w4.id)), "{caller}");
        assert!(l.pending_handoff_get(task).unwrap().is_none(), "{caller}");
        // The coordinator that moved it itself is told nothing; one that did not, once.
        let told = usize::from(caller == "person");
        assert_eq!(l.unread_for_member(owner).unwrap().len(), owner_unread + told, "{caller}");
        assert!(l.run_grant_lookup(&pane.pass).unwrap().unwrap().revoked_at_ms.is_some(), "{caller}");
        // The same request again replays its reply and changes nothing.
        let after = kept(&e, w4.id);
        assert_eq!(ask(&e, pass.as_deref(), Some("A"), assign(&e, "w4")).unwrap(), reply, "{caller}");
        assert_eq!(kept(&e, w4.id), after, "{caller}");
        // One executor: the member named starts it once, and nothing starts on the held one.
        e.passes();
        e.passes();
        assert_eq!(e.launches().len(), 1, "{caller}");
        e.started(PaneKey { member: w4.id, task: Some(task) }).assert_runs();
        assert!(e.rt.slots().get(&e.key).is_none_or(|slot| slot.live.is_none()), "{caller}");
        // A fresh request finds it on hold no more.
        let again = ask(&e, pass.as_deref(), Some("B"), assign(&e, "w4"));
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
    let reply = ask(&e, None, Some("A"), assign(&e, "w4")).unwrap();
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
    let blocked = ask(&e, None, Some("A"), assign(&e, "w4")).unwrap();
    assert_eq!(view(&blocked).assignee.as_deref(), Some("seat"));
    assert_eq!(coverage(&blocked), Coverage::Blocked { to: "w4".to_owned() });
    assert_eq!(receipt(&e, "person", "A").as_ref(), Some(&blocked));
    let fact = l.refusal(e.seat, Some(task)).unwrap().unwrap();
    assert_eq!((fact.coverage, fact.to_member_id), (RefusalCoverage::Blocked, Some(w4.id)));
    assert!(l.pending_handoff_get(task).unwrap().unwrap().blocked);
    let before = kept(&e, w4.id);
    e.passes();
    assert!(e.launches().is_empty());
    assert!(e.rt.start_blocked(e.key).is_some());
    assert!(e.start().is_err());
    assert_eq!(ask(&e, None, Some("A"), assign(&e, "w4")).unwrap(), blocked);
    assert_eq!(kept(&e, w4.id), before);
    // The end confirmed late: nothing commits by itself, and the replay stays the same.
    e.rt.seen_ended(&pane.id);
    assert!(e.rt.end_leftovers(&pane.handle));
    assert!(e.rt.start_blocked(e.key).is_none());
    assert!(l.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
    e.passes();
    assert!(e.launches().is_empty());
    assert_eq!(kept(&e, w4.id), before);
    assert_eq!(ask(&e, None, Some("A"), assign(&e, "w4")).unwrap(), blocked);
    // A fresh request commits once.
    let moved = ask(&e, None, Some("B"), assign(&e, "w4")).unwrap();
    assert_eq!(view(&moved).assignee.as_deref(), Some("w4"));
    assert!(matches!(coverage(&moved), Coverage::Moved { to, .. } if to == "w4"));
    assert_eq!(receipt(&e, "person", "B").as_ref(), Some(&moved));
    e.passes();
    e.passes();
    assert_eq!(e.launches().len(), 1);
    assert_eq!(ask(&e, None, Some("A"), assign(&e, "w4")).unwrap(), blocked);
    assert_eq!(ask(&e, None, Some("B"), assign(&e, "w4")).unwrap(), moved);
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
        x = Some(asked(scope, &e, |h| h.is_some(), || ask(&e, Some(&pass), Some("X"), assign(&e, "w4"))));
        let staged = l.pending_handoff_get(task).unwrap().unwrap();
        assert!(!staged.blocked && !staged.after_turn);
        assert_eq!((staged.to_member, staged.asked_by), (w4.id, Party::Member(e.owner)));
        stage_x = staged.stage_id;
        still_held(&e);
        assert!(pending(&e, &scope_of_lead, "X"));
        // The same request again repeats nothing; X for another request is refused.
        in_progress(ask(&e, Some(&pass), Some("X"), assign(&e, "w4")));
        let elsewhere = BoardCall::TaskAssign { task_id: cf_proto::board::task_label(other), member: "w4".into() };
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
            || ask(&e, Some(&pass), Some("Y"), assign(&e, "w4")),
        ));
        still_held(&e);
        assert!(pending(&e, &scope_of_lead, "Y"));
        let x_said = receipt(&e, &scope_of_lead, "X").expect("X finished as superseded");
        assert_eq!(view(&x_said).assignee.as_deref(), Some("seat"));
        assert_eq!(coverage(&x_said), Coverage::Held { why: cf_proto::board::HeldWhy::NoBackup });
        assert_eq!(ask(&e, Some(&pass), Some("X"), assign(&e, "w4")).unwrap(), x_said);
        in_progress(ask(&e, Some(&pass), Some("Y"), assign(&e, "w4")));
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
    let fact = l.refusal(e.seat, Some(task)).unwrap().unwrap();
    assert_eq!((fact.coverage, fact.to_member_id), (RefusalCoverage::Moved(Party::Member(e.owner)), Some(w4.id)));
    // The Lead moved it itself: its one note is the hold's.
    assert_eq!(l.unread_for_member(e.owner).unwrap().len(), 1);
    e.passes();
    e.passes();
    assert_eq!(e.launches().len(), 1);
    // A replay or a late completion of X changes nothing for Y.
    let after = kept(&e, w4.id);
    assert_eq!(ask(&e, Some(&pass), Some("X"), assign(&e, "w4")).unwrap(), superseded);
    assert_eq!(ask(&e, Some(&pass), Some("Y"), assign(&e, "w4")).unwrap(), y);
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
        x = Some(asked(scope, &e, |h| h.is_some(), || ask(&e, Some(&pass), Some("X"), assign(&e, "w4"))));
        still_held(&e);
        in_progress(ask(&e, Some(&pass), Some("X"), assign(&e, "w4")));
    });
    let blocked = x.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
    assert_eq!(view(&blocked).assignee.as_deref(), Some("seat"));
    assert_eq!(coverage(&blocked), Coverage::Blocked { to: "w4".to_owned() });
    assert_eq!(receipt(&e, &scope_of_lead, "X").as_ref(), Some(&blocked));
    assert_eq!(l.refusal(e.seat, Some(task)).unwrap().unwrap().coverage, RefusalCoverage::Blocked);
    assert!(l.pending_handoff_get(task).unwrap().unwrap().blocked);
    assert!(e.rt.start_blocked(e.key).is_some());
    let before = kept(&e, w4.id);
    e.passes();
    assert!(e.launches().is_empty());
    assert!(e.rt.end_leftovers(&pane.handle));
    assert!(l.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
    e.passes();
    assert_eq!(kept(&e, w4.id), before);
    assert_eq!(ask(&e, Some(&pass), Some("X"), assign(&e, "w4")).unwrap(), blocked);
    let moved = ask(&e, Some(&pass), Some("Z"), assign(&e, "w4")).unwrap();
    assert_eq!(view(&moved).assignee.as_deref(), Some("w4"));
    e.passes();
    e.passes();
    assert_eq!(e.launches().len(), 1);
    assert_eq!(ask(&e, Some(&pass), Some("X"), assign(&e, "w4")).unwrap(), blocked);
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
        x = Some(asked(scope, &e, |h| h.is_some(), || ask(&e, None, None, assign(&e, "w4"))));
        let stage_x = l.pending_handoff_get(task).unwrap().unwrap().stage_id;
        y = Some(asked(
            scope,
            &e,
            move |h| h.is_some_and(|h| h.stage_id != stage_x),
            || ask(&e, None, None, assign(&e, "w4")),
        ));
        still_held(&e);
        assert_eq!(l.unread_for_member(e.owner).unwrap().len(), 1);
    });
    match x.unwrap().recv_timeout(PATIENCE).unwrap() {
        Err(BoardError::Refused(why)) if why.contains(NO_LONGER) => {}
        other => panic!("{other:?}"),
    }
    let y = y.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
    assert_eq!(view(&y).assignee.as_deref(), Some("w4"));
    let fact = l.refusal(e.seat, Some(task)).unwrap().unwrap();
    assert_eq!((fact.coverage, fact.to_member_id), (RefusalCoverage::Moved(Party::Person), Some(w4.id)));
    assert_eq!(l.unread_for_member(e.owner).unwrap().len(), 2);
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
        target(&e);
        let l = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let pane = e.pane(e.key);
        let pass = pass_of(&e, e.owner);
        let scope_of_lead = format!("m:{}", e.owner);
        let mut x = None;
        during_hold(&e, &pane, |scope| {
            x = Some(asked(scope, &e, |h| h.is_some(), || ask(&e, Some(&pass), Some("X"), assign(&e, "w4"))));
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
            matches!(coverage(&said), Coverage::Held { why: cf_proto::board::HeldWhy::MoveNotCommitted { ref to } } if to == "w4"),
            "{interruption}: {said:?}"
        );
        match &x {
            Ok(reply) => assert_eq!(reply, &said, "{interruption}"),
            Err(_) => assert_eq!(interruption, "pass revoked"),
        }
        assert!(l.pending_handoff_get(task).unwrap().is_none(), "{interruption}");
        let fact = l.refusal(e.seat, Some(task)).unwrap().unwrap();
        assert_eq!(fact.coverage, RefusalCoverage::Held(HeldWhy::MoveNotCommitted), "{interruption}");
        if interruption == "pause" {
            e.call(BoardCall::ProjectResume).unwrap();
        }
        let moved = ask(&e, None, Some("fresh"), assign(&e, "w4")).unwrap();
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
        x = Some(asked(scope, e, |h| h.is_some(), || ask(e, Some(&lead), Some("X"), assign(e, "w4"))));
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
            || ask(e, Some(&lead), Some("Y"), assign(e, "w4")),
        ));
        still_held(e);
        let x_said = receipt(e, &scope_of_lead, "X").expect("X finished as superseded");
        assert_eq!(view(&x_said).assignee.as_deref(), Some("seat"));
        assert_eq!(coverage(&x_said), Coverage::Held { why: cf_proto::board::HeldWhy::NoBackup });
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
        let moved = ask(e, Some(&lead), Some("Z"), assign(e, "w4")).unwrap();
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
    assert_eq!(ask(e, Some(&lead), Some("X"), assign(e, "w4")).unwrap(), superseded);
    assert_eq!(ask(e, Some(&lead), Some("Y"), assign(e, "w4")).unwrap(), y);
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
        x = Some(asked(scope, &e, |h| h.is_some(), || ask(&e, Some(&pass), Some("X"), assign(&e, "w4"))));
        still_held(&e);
        let run = l.latest_stop(e.seat, Some(task)).unwrap().unwrap().run;
        assert!(l.record_stop_proof(&run, NOW).unwrap());
    });
    let blocked = x.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
    assert_eq!(view(&blocked).assignee.as_deref(), Some("seat"));
    assert_eq!(coverage(&blocked), Coverage::Blocked { to: "w4".to_owned() });
    assert_eq!(receipt(&e, &scope_of_lead, "X").as_ref(), Some(&blocked));
    assert_eq!(l.refusal(e.seat, Some(task)).unwrap().unwrap().coverage, RefusalCoverage::Blocked);
    assert!(l.pending_handoff_get(task).unwrap().unwrap().blocked);
    assert!(l.latest_stop(e.seat, Some(task)).unwrap().unwrap().proven_at_ms.is_some());
    let before = kept(&e, w4.id);
    e.passes();
    e.passes();
    assert!(e.launches().is_empty());
    assert_eq!(kept(&e, w4.id), before);
    assert_eq!(ask(&e, Some(&pass), Some("X"), assign(&e, "w4")).unwrap(), blocked);
    let moved = ask(&e, Some(&pass), Some("Z"), assign(&e, "w4")).unwrap();
    assert_eq!(view(&moved).assignee.as_deref(), Some("w4"));
    e.passes();
    e.passes();
    assert_eq!(e.launches().len(), 1);
    assert_eq!(ask(&e, Some(&pass), Some("X"), assign(&e, "w4")).unwrap(), blocked);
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
            x = Some(asked(scope, &e, |h| h.is_some(), || ask(&e, Some(&pass), Some("X"), assign(&e, "w4"))));
            let stage_x = l.pending_handoff_get(task).unwrap().unwrap().stage_id;
            l.run_grant_revoke_token(&pass, NOW).unwrap();
            y = Some(asked(
                scope,
                &e,
                move |h| h.is_some_and(|h| h.stage_id != stage_x),
                || ask(&e, None, Some("Y"), assign(&e, "w4")),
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
        assert_eq!(coverage(&superseded), Coverage::Held { why: cf_proto::board::HeldWhy::NoBackup });
        assert_eq!(receipt(&e, &scope_of_lead, "X").as_ref(), Some(&superseded));
        assert!(ask(&e, Some(&pass), Some("X"), assign(&e, "w4")).is_err());
        let again = pass_of(&e, e.owner);
        assert_eq!(ask(&e, Some(&again), Some("X"), assign(&e, "w4")).unwrap(), superseded);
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
        let call = scope.spawn(|| ask(&e, Some(&pass), Some("A"), assign(&e, "w4")));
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
    let moved = ask(&e, None, Some("B"), assign(&e, "w4")).unwrap();
    assert_eq!(view(&moved).assignee.as_deref(), Some("w4"));
    e.passes();
    e.passes();
    assert_eq!(e.launches().len(), 1);
}

/// The selector hazard: a held assignment's stage waiting for its hold's stop is never taken for
/// a manual move to settle, after that stop's end too, with or without an `op_id`. Seeded: the
/// stage is written through the ledger's own API, as the held assignment writes it.
#[tokio::test]
async fn waiting_held_assignment_is_never_settled_as_a_manual_move_seeded() {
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
    e.rt.after_turn_moves();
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
    let reserve = member_on(&e.rt, &e.project, "reserve", MemberRole::Worker, "stand", None, Some(e.seat));
    l.member_set_stopped(reserve.id, true).unwrap();
    let other_lead = member_on(&e.rt, &e.project, "other", MemberRole::Lead, "stand", None, None);
    let under_way = routed_task_on(&e.rt, &e.project, &w4);
    for (key, name) in [(PaneKey::own(other_lead.id), "other"), (under_way, "w4")] {
        let live = dummy_live_pane(name, name, Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
        e.rt.slots().entry(key).or_default().live = Some(live);
    }
    l.task_set_given_by(under_way.task.unwrap(), Some(e.owner)).unwrap();
    proven_hold(&e);
    assert_eq!(l.refusal(e.seat, e.key.task).unwrap().unwrap().coverage, RefusalCoverage::Held(HeldWhy::BackupStopped));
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
    refused(Some(&worker), assign(&e, "w4"), "only the Chief, a lead or the person");
    refused(Some(&stranger), assign(&e, "w4"), "owner's to give out");
    refused(Some(&lead), assign(&e, "seat"), "Use Try again");
    refused(None, assign(&e, "reserve"), "use Move to backup");
    let ordinary = BoardCall::TaskAssign {
        task_id: cf_proto::board::task_label(under_way.task.unwrap()),
        member: "seat".to_owned(),
    };
    refused(Some(&lead), ordinary, "already given out");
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
    match ask(&e, None, Some("R"), assign(&e, "w4")) {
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
        let seat = member_on(&rt, &p, "seat", MemberRole::Worker, "mock", None, None);
        let w4 = member_on(&rt, &p, "w4", MemberRole::Worker, "mock", None, None);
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
        ledger
            .refusal_record(&cf_ledger::Refusal {
                member_id: seat.id,
                task_id: key.task,
                kind: cf_ledger::RefusalKind::Usage,
                heading: "quota reached".into(),
                at_ms: NOW,
                provider_reset_ms: None,
                coverage: RefusalCoverage::Held(HeldWhy::NoBackup),
                to_member_id: None,
                told: false,
                stage_id: None,
            })
            .unwrap();
        if proven {
            assert!(ledger.record_stop_proof(&run, NOW).unwrap());
        }
        drop(rt);
        let (rt, _) = file_runtime(tmp.path());
        let ledger = rt.board.ledger();
        let call = BoardCall::TaskAssign { task_id: cf_proto::board::task_label(task), member: "w4".into() };
        let reply = rt.handle(None, Some("p"), None, Some("A"), call.clone()).unwrap();
        let saved = ledger.operation_receipt_get("person", "A").unwrap().unwrap();
        assert_eq!(serde_json::from_str::<BoardReply>(&saved.reply_json).unwrap(), reply, "{proven}");
        let fact = ledger.refusal(seat.id, Some(task)).unwrap().unwrap();
        if proven {
            assert_eq!(view(&reply).assignee.as_deref(), Some("w4"));
            assert_eq!((fact.coverage, fact.to_member_id), (RefusalCoverage::Moved(Party::Person), Some(w4.id)));
            assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        } else {
            assert_eq!(view(&reply).assignee.as_deref(), Some("seat"));
            assert_eq!(coverage(&reply), Coverage::Blocked { to: "w4".to_owned() });
            assert_eq!((fact.coverage, fact.to_member_id), (RefusalCoverage::Blocked, Some(w4.id)));
            assert!(ledger.pending_handoff_get(task).unwrap().unwrap().blocked);
            assert!(rt.start_blocked(key).is_some());
        }
        let task_after = ledger.task(task).unwrap().unwrap();
        assert_eq!(rt.handle(None, Some("p"), None, Some("A"), call).unwrap(), reply, "{proven}");
        assert_eq!(ledger.task(task).unwrap().unwrap(), task_after, "{proven}");
    }
}

fn add_backup_call(of: &str, name: &str, harness: &str, args: Vec<String>) -> BoardCall {
    BoardCall::MemberBackup {
        of: of.to_owned(),
        name: Some(name.to_owned()),
        harness: harness.to_owned(),
        model: None,
        effort: None,
        read: None,
        args,
    }
}

/// `m-6074`: exact owner board repro BEFORE acceptance AND AFTER host restart:
/// `@fe2` hits quota on a task (no backup), `@chief` reassigns it to `@fe1` (done awaiting
/// acceptance), and `@fe2-backup` is added AFTER reassignment. `@fe2`'s active warning retires
/// immediately on move commit (and stays retired after host restart), `T` stays untouched on
/// `@fe1` with `TaskView.refusal` provenance and historical messages preserved, and newer active
/// incidents on `@fe2` still render normally.
#[tokio::test]
async fn m6074_owner_repro_moved_warning_retires_before_acceptance_and_after_restart_and_backup_after_move_is_noop() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, _) = file_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let chief_id = rt.board.ledger().chief(p.id).unwrap().unwrap().id;
    let chief_pass = format!("{GRANT_PREFIX}{chief_id}-{}", Uuid::new_v4());
    rt.board.ledger().run_grant_issue(&chief_pass, chief_id, None, 1, NOW).unwrap();
    let chief_live = dummy_live_pane("chief", "chief", Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
    rt.slots().entry(PaneKey::own(chief_id)).or_default().live = Some(chief_live);

    let fe1 = member_on(&rt, &p, "fe1", MemberRole::Frontend, "mock", None, None);
    let fe2 = member_on(&rt, &p, "fe2", MemberRole::Frontend, "mock", None, None);
    let task = rt.board.task_new_given(&Caller::Person, &p, "Capabilities bar", "Polish it.", "fe2").unwrap();
    let key = PaneKey { member: fe2.id, task: Some(task.id) };
    let ledger = rt.board.ledger();
    let run = cf_ledger::StopRun {
        member_id: fe2.id,
        task_id: Some(task.id),
        pane_id: "pane-fe2".into(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    ledger.protect_stop(&run).unwrap();
    assert!(ledger.record_stop_proof(&run, NOW).unwrap());
    ledger
        .refusal_record(&cf_ledger::Refusal {
            member_id: fe2.id,
            task_id: Some(task.id),
            kind: cf_ledger::RefusalKind::Usage,
            heading: "Fable limit reached".into(),
            at_ms: NOW,
            provider_reset_ms: Some(NOW + 3_600_000),
            coverage: RefusalCoverage::Held(HeldWhy::NoBackup),
            to_member_id: None,
            told: false,
            stage_id: None,
        })
        .unwrap();
    // Active hold shows on @fe2 before move.
    let before_board = rt.view(&p, &Caller::Person).unwrap();
    let fe2_before = before_board.members.iter().find(|m| m.name == "fe2").unwrap();
    assert!(fe2_before.limit.is_some(), "active hold must show while held");

    // @chief reassigns the held task to @fe1.
    let task_label = cf_proto::board::task_label(task.id);
    let assign_reply = rt
        .handle(
            Some(&chief_pass),
            Some("p"),
            None,
            Some("assign-fe1"),
            BoardCall::TaskAssign { task_id: task_label.clone(), member: "fe1".into() },
        )
        .unwrap();
    assert_eq!(view(&assign_reply).assignee.as_deref(), Some("fe1"));

    // @fe1 reads and finishes the task (`Done`, awaiting acceptance).
    let fe1_caller = rt.board.caller(Some(&fe1.pass)).unwrap();
    rt.board.inbox(&fe1_caller, &p).unwrap();
    rt.board.task_finish(&fe1_caller, Some(task.id), "Polished and verified.").unwrap();

    // Now add @fe2-backup AFTER reassignment: must NOT touch the already-moved Done task.
    let backup_reply = rt
        .handle(None, Some("p"), None, Some("add-fe2-b"), add_backup_call("fe2", "fe2-backup", "mock", vec![]))
        .unwrap();
    assert!(matches!(backup_reply, BoardReply::Member { ref member } if member.name == "fe2-backup"));

    let check_board = |rt: &BoardRuntime, phase: &str| {
        let project = rt.board.ledger().project_by_slug("p").unwrap().unwrap();
        let board = rt.view(&project, &Caller::Person).unwrap();
        let fe2_view = board.members.iter().find(|m| m.name == "fe2").unwrap();
        assert_eq!(fe2_view.limit, None, "{phase}: @fe2 active limit must be retired immediately");
        assert_eq!(fe2_view.off, Some(cf_proto::Off::Ready), "{phase}: @fe2 shows real Ready state");
        let fe2_row = rt.board.ledger().member(fe2.id).unwrap().unwrap();
        assert_eq!(rt.board.next_try(&fe2_row).unwrap(), cf_proto::NextTry::TriesFirst, "{phase}");
        let fe1_view = board.members.iter().find(|m| m.name == "fe1").unwrap();
        assert_eq!(fe1_view.limit, None, "{phase}: @fe1 not marked");
        let task_view = board.tasks.iter().find(|t| t.id == task_label).unwrap();
        assert_eq!(task_view.state, cf_proto::TaskState::Done, "{phase}: task still awaiting acceptance");
        assert_eq!(task_view.assignee.as_deref(), Some("fe1"), "{phase}: task stayed on @fe1");
        let refusal = task_view.refusal.as_ref().expect("task refusal provenance preserved");
        assert_eq!(refusal.member, "fe2", "{phase}");
        assert_eq!(refusal.heading, "Fable limit reached", "{phase}");
        assert_eq!(
            refusal.coverage,
            Coverage::Moved { to: "fe1".into(), by: Some("chief".into()) },
            "{phase}: provenance must remain intact"
        );
        // Historical move note preserved in task messages.
        let history = rt.board.ledger().task_messages(task.id).unwrap();
        assert!(
            history.iter().any(|m| m.body.contains("is moved from @fe2 to @fe1")),
            "{phase}: historical move record must stay intact"
        );
    };

    // Verified BEFORE acceptance.
    check_board(&rt, "before acceptance");

    // Verified AFTER host restart on the same SQLite ledger.
    drop(rt);
    let (rt, _) = file_runtime(tmp.path());
    check_board(&rt, "after host restart");

    // Newer active incident on @fe2 still renders normally while old moved task keeps provenance.
    let project = rt.board.ledger().project_by_slug("p").unwrap().unwrap();
    let t2 = rt.board.task_new_given(&Caller::Person, &project, "New work", "Do more.", "fe2").unwrap();
    rt.board
        .ledger()
        .refusal_record(&cf_ledger::Refusal {
            member_id: fe2.id,
            task_id: Some(t2.id),
            kind: cf_ledger::RefusalKind::Usage,
            heading: "Fable limit reached".into(),
            at_ms: NOW + 60_000,
            provider_reset_ms: None,
            coverage: RefusalCoverage::Held(HeldWhy::NoBackup),
            to_member_id: None,
            told: false,
            stage_id: None,
        })
        .unwrap();
    let after_new = rt.view(&project, &Caller::Person).unwrap();
    let fe2_new = after_new.members.iter().find(|m| m.name == "fe2").unwrap();
    assert_eq!(
        fe2_new.limit.as_ref().and_then(|l| l.task.as_deref()),
        Some(cf_proto::board::task_label(t2.id).as_str()),
        "newer active hold on @fe2 renders normally"
    );
    assert!(rt.start_blocked(key).is_none());
}

/// `m-6074`: adding a new eligible backup BEFORE reassignment when a task is held solely because
/// it lacked a backup (`NoBackup` or `BackupLeft`) triggers the normal safe transfer ONCE after
/// confirmed stop, retires primary active warning immediately, preserves provenance & real slot
/// occupancy, and never duplicates on `op_id` replay.
#[tokio::test]
async fn m6074_new_backup_before_reassignment_transfers_once_for_no_backup_and_backup_left_observed() {
    for left_before in [false, true] {
        let e = Ends::new(MemberRole::Worker);
        if left_before {
            let old_b = ask(&e, None, None, add_backup_call("seat", "old-b", "stand", vec![])).unwrap();
            assert!(matches!(old_b, BoardReply::Member { .. }));
            ask(&e, None, None, BoardCall::MemberRemove { name: "old-b".into(), handover_to: None }).unwrap();
        }
        let pane = e.pane(e.key);
        fail(&e, &pane, spent());
        pane.assert_ended();

        let task_id = e.key.task.unwrap();
        let ledger = e.rt.board.ledger();
        let expected_why = if left_before { HeldWhy::BackupLeft } else { HeldWhy::NoBackup };
        let held_fact = ledger.refusal(e.seat, Some(task_id)).unwrap().unwrap();
        assert_eq!(held_fact.coverage, RefusalCoverage::Held(expected_why), "left_before={left_before}");
        assert!(ledger.latest_stop(e.seat, Some(task_id)).unwrap().unwrap().proven_at_ms.is_some());

        // Adding the new backup triggers one-shot safe transfer immediately (stop already proven).
        let call = add_backup_call("seat", "seat-backup", "stand", vec![]);
        let reply = ask(&e, None, Some("add-b"), call.clone()).unwrap();
        let backup_id = ledger.member_by_name(e.project.id, "seat-backup").unwrap().unwrap().id;
        assert!(matches!(reply, BoardReply::Member { ref member } if member.name == "seat-backup"));

        let task = ledger.task(task_id).unwrap().unwrap();
        assert_eq!(task.assignee, Some(backup_id), "task moved to new backup (left_before={left_before})");
        assert_eq!(task.state, cf_proto::TaskState::Queued);
        let moved_fact = ledger.refusal(e.seat, Some(task_id)).unwrap().unwrap();
        assert_eq!(
            (moved_fact.coverage, moved_fact.to_member_id),
            (RefusalCoverage::Moved(Party::Board), Some(backup_id))
        );
        assert!(ledger.pending_handoff_get(task_id).unwrap().is_none());

        // Primary warning retired immediately; task provenance & real slot occupancy preserved.
        let board = e.rt.view(&e.project, &Caller::Person).unwrap();
        let seat_view = board.members.iter().find(|m| m.name == "seat").unwrap();
        assert_eq!(seat_view.limit, None, "primary active warning retires immediately on commit");
        let task_view = board.tasks.iter().find(|t| t.id == label(&e)).unwrap();
        assert_eq!(
            task_view.refusal.as_ref().map(|r| &r.coverage),
            Some(&Coverage::Moved { to: "seat-backup".into(), by: None })
        );
        let seat_row = ledger.member(e.seat).unwrap().unwrap();
        assert_eq!(
            e.rt.board.next_try(&seat_row).unwrap(),
            cf_proto::NextTry::AfterTask { task: label(&e), on: "seat-backup".into() },
            "real slot occupancy stays intact while backup holds the task"
        );
        // Exactly one moved brief delivered to backup; one move notice to owner.
        let backup_unread = ledger.unread_for_member(backup_id).unwrap();
        assert_eq!(backup_unread.len(), 1);
        assert!(backup_unread[0].body.contains("Moved to you from @seat"), "{:?}", backup_unread[0].body);

        // Replaying `MemberBackup` with the same `op_id` never duplicates anything.
        let replay = ask(&e, None, Some("add-b"), call).unwrap();
        assert_eq!(replay, reply);
        assert_eq!(ledger.unread_for_member(backup_id).unwrap().len(), 1);
    }
}

/// `m-6074`: while a held task's stop is still `Ending`, `BoardCall::MemberBackup` joins the
/// existing `StopGuard` wait off-turn:
/// - confirmed stop -> commits safe transfer ONCE;
/// - unconfirmed stop (`inject_unconfirmed`) -> records `Blocked`, task stays on primary, ZERO backup launch;
/// - explicit `task_assign` superseding during wait -> explicit reassignment wins cleanly.
#[tokio::test]
async fn m6074_new_backup_joins_active_ending_stop_and_respects_confirmation_block_and_supersede() {
    // 1. Confirmed stop during wait -> commits once.
    {
        let e = Ends::new(MemberRole::Worker);
        let pane = e.pane(e.key);
        let task_id = e.key.task.unwrap();
        let mut reply_rx = None;
        during_hold(&e, &pane, |scope| {
            reply_rx = Some(asked(
                scope,
                &e,
                |h| h.is_some_and(|h| !h.blocked && h.asked_by == Party::Board),
                || ask(&e, None, Some("B1"), add_backup_call("seat", "seat-b", "stand", vec![])),
            ));
            still_held(&e);
        });
        let reply = reply_rx.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
        assert!(matches!(reply, BoardReply::Member { ref member } if member.name == "seat-b"));
        let backup_id = e.rt.board.ledger().member_by_name(e.project.id, "seat-b").unwrap().unwrap().id;
        assert_eq!(e.rt.board.ledger().task(task_id).unwrap().unwrap().assignee, Some(backup_id));
        assert_eq!(
            e.rt.board.ledger().refusal(e.seat, Some(task_id)).unwrap().unwrap().coverage,
            RefusalCoverage::Moved(Party::Board)
        );
    }

    // 2. Unconfirmed stop during wait -> marks Blocked, zero launch on backup.
    {
        let e = Ends::new(MemberRole::Worker);
        let pane = e.pane(e.key);
        let task_id = e.key.task.unwrap();
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        let mut reply_rx = None;
        during_hold(&e, &pane, |scope| {
            reply_rx = Some(asked(
                scope,
                &e,
                |h| h.is_some_and(|h| !h.blocked && h.asked_by == Party::Board),
                || ask(&e, None, Some("B2"), add_backup_call("seat", "seat-b", "stand", vec![])),
            ));
        });
        let reply = reply_rx.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
        assert!(matches!(reply, BoardReply::Member { ref member } if member.name == "seat-b"));
        let ledger = e.rt.board.ledger();
        let backup_id = ledger.member_by_name(e.project.id, "seat-b").unwrap().unwrap().id;
        assert_eq!(ledger.task(task_id).unwrap().unwrap().assignee, Some(e.seat), "task must stay on primary");
        assert_eq!(ledger.refusal(e.seat, Some(task_id)).unwrap().unwrap().coverage, RefusalCoverage::Blocked);
        assert!(ledger.pending_handoff_get(task_id).unwrap().unwrap().blocked);
        assert!(ledger.unread_for_member(backup_id).unwrap().is_empty(), "backup receives nothing on blocked stop");
    }

    // 3. Explicit `task_assign` supersedes a waiting new-backup join during `Ending` stop.
    {
        let e = Ends::new(MemberRole::Worker);
        let w4 = target(&e);
        let pane = e.pane(e.key);
        let task_id = e.key.task.unwrap();
        let mut backup_rx = None;
        let mut assign_rx = None;
        during_hold(&e, &pane, |scope| {
            backup_rx = Some(asked(
                scope,
                &e,
                |h| h.is_some_and(|h| !h.blocked && h.asked_by == Party::Board),
                || ask(&e, None, Some("B3"), add_backup_call("seat", "seat-b", "stand", vec![])),
            ));
            let backup_stage = e.rt.board.ledger().pending_handoff_get(task_id).unwrap().unwrap().stage_id;
            assign_rx = Some(asked(
                scope,
                &e,
                move |h| h.is_some_and(|h| h.stage_id != backup_stage && h.to_member == w4.id),
                || ask(&e, None, Some("A3"), assign(&e, "w4")),
            ));
        });
        let _ = backup_rx.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
        let assign_reply = assign_rx.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
        assert_eq!(view(&assign_reply).assignee.as_deref(), Some("w4"));
        let ledger = e.rt.board.ledger();
        let backup_id = ledger.member_by_name(e.project.id, "seat-b").unwrap().unwrap().id;
        assert_eq!(ledger.task(task_id).unwrap().unwrap().assignee, Some(w4.id), "explicit assign wins");
        assert!(ledger.unread_for_member(backup_id).unwrap().is_empty(), "superseded backup untouched");
    }
}

/// `m-6074`: `BoardCall::MemberBackup` strictly respects:
/// - unconfirmed stop across restart (never bypasses `StopGuard` -> `Blocked`, zero backup launch),
/// - project pause (stays held, no transfer on pause or resume),
/// - paused Native Spec linked to the held task (stays held),
/// - cancelled / Done tasks (untouched),
/// - one-backup rule (`AlreadyMoved` never bounces again),
/// - backup ineligibility mid-wait (stopped / busy / active hold) and blind-task resume args.
#[tokio::test]
async fn m6074_new_backup_respects_unconfirmed_pause_spec_cancel_one_backup_and_ineligibility() {
    // (a) Unconfirmed stop across restart -> marks Blocked, never bypasses StopGuard.
    {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, _) = file_runtime(tmp.path());
        let p = project_with_chief(&rt, tmp.path(), "p");
        let seat = member_on(&rt, &p, "seat", MemberRole::Worker, "mock", None, None);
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
        ledger
            .refusal_record(&cf_ledger::Refusal {
                member_id: seat.id,
                task_id: key.task,
                kind: cf_ledger::RefusalKind::Usage,
                heading: "quota reached".into(),
                at_ms: NOW,
                provider_reset_ms: None,
                coverage: RefusalCoverage::Held(HeldWhy::NoBackup),
                to_member_id: None,
                told: false,
                stage_id: None,
            })
            .unwrap();
        drop(rt);
        let (rt, _) = file_runtime(tmp.path());
        // Reopened projects begin paused; resume it so the unconfirmed-stop guard itself is tested.
        rt.set_paused(p.id, false);
        rt.handle(None, Some("p"), None, Some("B-unconf"), add_backup_call("seat", "seat-b", "mock", vec![])).unwrap();
        let ledger = rt.board.ledger();
        let backup_id = ledger.member_by_name(p.id, "seat-b").unwrap().unwrap().id;
        assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(seat.id));
        assert_eq!(ledger.refusal(seat.id, Some(task)).unwrap().unwrap().coverage, RefusalCoverage::Blocked);
        assert!(ledger.pending_handoff_get(task).unwrap().unwrap().blocked);
        assert!(ledger.unread_for_member(backup_id).unwrap().is_empty());
    }

    // (b) Project paused -> stays held on backup add AND stays held after project resume.
    {
        let e = Ends::new(MemberRole::Worker);
        let pane = e.pane(e.key);
        let task_id = e.key.task.unwrap();
        fail(&e, &pane, spent());
        pane.assert_ended();
        e.rt.set_paused(e.project.id, true);
        ask(&e, None, Some("B-paused"), add_backup_call("seat", "seat-b", "stand", vec![])).unwrap();
        let ledger = e.rt.board.ledger();
        assert_eq!(ledger.task(task_id).unwrap().unwrap().assignee, Some(e.seat));
        assert_eq!(
            ledger.refusal(e.seat, Some(task_id)).unwrap().unwrap().coverage,
            RefusalCoverage::Held(HeldWhy::NoBackup)
        );
        // Resuming the project does NOT auto-transfer or launch the held task.
        ask(&e, None, None, BoardCall::ProjectResume).unwrap();
        assert_eq!(ledger.task(task_id).unwrap().unwrap().assignee, Some(e.seat));
        assert_eq!(
            ledger.refusal(e.seat, Some(task_id)).unwrap().unwrap().coverage,
            RefusalCoverage::Held(HeldWhy::NoBackup)
        );
    }

    // (c) Paused Native Spec linked to held task -> stays held.
    {
        let e = Ends::new(MemberRole::Worker);
        let pane = e.pane(e.key);
        let task_id = e.key.task.unwrap();
        fail(&e, &pane, spent());
        pane.assert_ended();
        let criteria = [cf_proto::SpecCriterionInput { seq: None, text: "Done".into() }];
        let spec_input = cf_engine::NativeSpecCreateInput {
            slug: "hold-spec",
            title: "Hold spec",
            priority: cf_proto::NativeSpecPriority::High,
            objective: "",
            body_md: "",
            milestones: &[],
            criteria: &criteria,
        };
        e.rt.board.native_spec_create(&Caller::Person, &e.project, &spec_input).unwrap();
        e.rt.board.native_spec_link_task(&Caller::Person, &e.project, "hold-spec", task_id).unwrap();
        e.rt.board
            .native_spec_set_status(&Caller::Person, &e.project, "hold-spec", cf_proto::NativeSpecStatus::Paused)
            .unwrap();
        assert_eq!(e.call(BoardCall::ProjectRetryQuota).unwrap(), BoardReply::QuotaRetries { requested: 0 });
        ask(&e, None, Some("B-spec"), add_backup_call("seat", "seat-b", "stand", vec![])).unwrap();
        let ledger = e.rt.board.ledger();
        assert_eq!(ledger.task(task_id).unwrap().unwrap().assignee, Some(e.seat));
        assert_eq!(
            ledger.refusal(e.seat, Some(task_id)).unwrap().unwrap().coverage,
            RefusalCoverage::Held(HeldWhy::NoBackup)
        );
    }

    // (d) Cancelled task -> untouched.
    {
        let e = Ends::new(MemberRole::Worker);
        let pane = e.pane(e.key);
        let task_id = e.key.task.unwrap();
        fail(&e, &pane, spent());
        pane.assert_ended();
        ask(&e, None, None, BoardCall::TaskCancel { task_id: label(&e), reason: Some("dropped".into()) }).unwrap();
        ask(&e, None, Some("B-cancel"), add_backup_call("seat", "seat-b", "stand", vec![])).unwrap();
        let ledger = e.rt.board.ledger();
        assert_eq!(ledger.task(task_id).unwrap().unwrap().state, cf_proto::TaskState::Cancelled);
        let backup_id = ledger.member_by_name(e.project.id, "seat-b").unwrap().unwrap().id;
        assert!(ledger.unread_for_member(backup_id).unwrap().is_empty());
    }

    // (e) One-backup rule (`AlreadyMoved`): task moved once to @w4, then @w4 refused -> adding
    // @w4-backup NEVER transfers or bounces it again.
    {
        let e = Ends::new(MemberRole::Worker);
        let w4 = target(&e);
        let pane = e.pane(e.key);
        let task_id = e.key.task.unwrap();
        fail(&e, &pane, spent());
        pane.assert_ended();
        ask(&e, None, None, assign(&e, "w4")).unwrap();
        assert_eq!(e.rt.board.ledger().task(task_id).unwrap().unwrap().assignee, Some(w4.id));
        let w4_key = PaneKey { member: w4.id, task: Some(task_id) };
        let w4_pane = e.pane(w4_key);
        fail(&e, &w4_pane, spent());
        w4_pane.assert_ended();
        assert_eq!(
            e.rt.board.ledger().refusal(w4.id, Some(task_id)).unwrap().unwrap().coverage,
            RefusalCoverage::Held(HeldWhy::AlreadyMoved)
        );
        ask(&e, None, Some("B-w4"), add_backup_call("w4", "w4-b", "stand", vec![])).unwrap();
        let ledger = e.rt.board.ledger();
        let w4b_id = ledger.member_by_name(e.project.id, "w4-b").unwrap().unwrap().id;
        assert_eq!(ledger.task(task_id).unwrap().unwrap().assignee, Some(w4.id), "AlreadyMoved must never bounce");
        assert!(ledger.unread_for_member(w4b_id).unwrap().is_empty());
    }

    // (f) Backup becomes ineligible mid-wait (stopped, busy, or on active model hold) -> declines cleanly.
    for reason in ["stopped", "busy", "model_hold"] {
        let e = Ends::new(MemberRole::Worker);
        let pane = e.pane(e.key);
        let task_id = e.key.task.unwrap();
        let mut reply_rx = None;
        let mut backup_id = 0;
        during_hold(&e, &pane, |scope| {
            reply_rx = Some(asked(
                scope,
                &e,
                |h| h.is_some_and(|h| !h.blocked && h.asked_by == Party::Board),
                || ask(&e, None, Some("B-inelig"), add_backup_call("seat", "seat-b", "stand", vec![])),
            ));
            let ledger = e.rt.board.ledger();
            backup_id = ledger.member_by_name(e.project.id, "seat-b").unwrap().unwrap().id;
            match reason {
                "stopped" => ledger.member_set_stopped(backup_id, true).unwrap(),
                "busy" => {
                    let other = ledger.task_add(e.project.id, "Other", "Busy.", NOW).unwrap();
                    ledger.task_set_assignee(other.id, Some(backup_id), NOW).unwrap();
                    ledger.task_set_state(other.id, cf_proto::TaskState::Working, NOW).unwrap();
                }
                "model_hold" => {
                    ledger.member_cooldown_set(backup_id, NOW + 3_600_000, "model unavailable or moved").unwrap();
                }
                _ => unreachable!(),
            }
        });
        let _ = reply_rx.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
        let ledger = e.rt.board.ledger();
        assert_eq!(ledger.task(task_id).unwrap().unwrap().assignee, Some(e.seat), "{reason}: must not transfer");
        assert_eq!(
            ledger.refusal(e.seat, Some(task_id)).unwrap().unwrap().coverage,
            RefusalCoverage::Held(HeldWhy::NoBackup),
            "{reason}: hold stays clean"
        );
        assert!(ledger.pending_handoff_get(task_id).unwrap().is_none(), "{reason}: stage discarded");
        assert!(ledger.unread_for_member(backup_id).unwrap().is_empty(), "{reason}: backup receives nothing");
    }

    // (g) Blind task with conversation-naming backup harness args -> skipped cleanly.
    {
        let mut e = Ends::new(MemberRole::Worker);
        if let Some(claude) = cf_harness::all().into_iter().find(|h| h.id() == "claude") {
            Arc::get_mut(&mut e.rt).unwrap().harnesses.insert("claude", claude);
        }
        let task_id = e.key.task.unwrap();
        let pane = e.pane(e.key);
        fail(&e, &pane, spent());
        pane.assert_ended();
        e.rt.board.ledger().task_set_blind(task_id, true).unwrap();
        ask(
            &e,
            None,
            Some("B-blind"),
            add_backup_call("seat", "seat-b", "claude", vec!["--resume".into(), "sess-1".into()]),
        )
        .unwrap();
        let ledger = e.rt.board.ledger();
        assert_eq!(ledger.task(task_id).unwrap().unwrap().assignee, Some(e.seat));
        assert_eq!(
            ledger.refusal(e.seat, Some(task_id)).unwrap().unwrap().coverage,
            RefusalCoverage::Held(HeldWhy::NoBackup)
        );
    }
}

/// `m-6074`: a Lead held solely for lacking a backup (`Held(NoBackup)`) with a live terminal
/// triggers its normal stop-confirmed `take_exchange` -> `Swapped` ONCE when a new backup is
/// configured, and does NOT swap when the project is paused or the Lead is stopped.
#[tokio::test]
async fn m6074_new_backup_for_held_lead_swaps_once_via_stop_guard_and_respects_pause_and_stop_observed() {
    // 1. Active held Lead with live terminal -> auto-swaps once via StopGuard.
    {
        let e = Ends::new(MemberRole::Lead);
        let pane = e.pane(e.key);
        fail(&e, &pane, spent());
        let ledger = e.rt.board.ledger();
        assert_eq!(ledger.refusal(e.seat, None).unwrap().unwrap().coverage, RefusalCoverage::Held(HeldWhy::NoBackup));
        let reply = ask(
            &e,
            None,
            Some("B-lead"),
            BoardCall::MemberBackup {
                of: "seat".into(),
                name: Some("seat-b".into()),
                harness: "stand".into(),
                model: Some("alt-model".into()),
                effort: None,
                read: None,
                args: vec![],
            },
        )
        .unwrap();
        assert!(matches!(reply, BoardReply::Member { ref member } if member.name == "seat-b"));
        pane.assert_ended();
        assert_eq!(ledger.refusal(e.seat, None).unwrap().unwrap().coverage, RefusalCoverage::Swapped);
        assert_eq!(ledger.member(e.seat).unwrap().unwrap().model.as_deref(), Some("alt-model"));
    }

    // 2. Paused project -> Lead stays held, no swap.
    {
        let e = Ends::new(MemberRole::Lead);
        let pane = e.pane(e.key);
        fail(&e, &pane, spent());
        e.rt.set_paused(e.project.id, true);
        ask(
            &e,
            None,
            Some("B-lead-paused"),
            BoardCall::MemberBackup {
                of: "seat".into(),
                name: Some("seat-b".into()),
                harness: "stand".into(),
                model: Some("alt-model".into()),
                effort: None,
                read: None,
                args: vec![],
            },
        )
        .unwrap();
        let ledger = e.rt.board.ledger();
        assert_eq!(ledger.refusal(e.seat, None).unwrap().unwrap().coverage, RefusalCoverage::Held(HeldWhy::NoBackup));
        assert_eq!(ledger.member(e.seat).unwrap().unwrap().model, None);
        pane.assert_runs();
    }
}

/// `m-6074` (`@r1` P1): adding a backup MUST NOT terminate a Lead's newer active/retrying turn.
/// A fresh message retries a held Lead without ending its `Held(NoBackup)` fact until
/// `standing_success`; starting the retry clears `refused_through` (and an active turn has
/// `telling.in_turn() == true`). Adding a backup in either state must leave the Lead's pane
/// running untouched.
#[tokio::test]
async fn m6074_new_backup_does_not_cut_held_lead_during_message_retry() {
    // 1. Fresh message starts a retry pane (`refused_through` cleared, `Held(NoBackup)` still in SQLite).
    {
        let e = Ends::new(MemberRole::Lead);
        let pane = e.pane(e.key);
        fail(&e, &pane, spent());
        let ledger = e.rt.board.ledger();
        assert_eq!(ledger.refusal(e.seat, None).unwrap().unwrap().coverage, RefusalCoverage::Held(HeldWhy::NoBackup));
        assert!(e.slot(e.key, |s| s.refused_through.is_some()));

        // Chief writes a fresh note to the held Lead, triggering the normal message-retry path.
        let chief_pass = pass_of(&e, chief(&e));
        ask(
            &e,
            Some(&chief_pass),
            None,
            BoardCall::Say { to: "seat".into(), body: "Try again.".into(), task_id: None },
        )
        .unwrap();
        e.passes();
        e.until(|e| e.slot(e.key, |s| s.live.as_ref().is_some_and(|live| live.pane_id != pane.id))).await;
        pane.assert_ended();
        let retry_pane_id = e.slot(e.key, |s| s.live.as_ref().unwrap().pane_id.clone());
        // Retry launched: `refused_through` is cleared while `Held(NoBackup)` still stands until `standing_success`.
        assert!(e.slot(e.key, |s| s.refused_through.is_none()));
        assert_eq!(ledger.refusal(e.seat, None).unwrap().unwrap().coverage, RefusalCoverage::Held(HeldWhy::NoBackup));

        // Adding a backup now MUST NOT cut the retrying Lead pane or swap runs!
        let reply = ask(
            &e,
            None,
            Some("B-lead-retry"),
            BoardCall::MemberBackup {
                of: "seat".into(),
                name: Some("seat-b".into()),
                harness: "stand".into(),
                model: Some("alt-model".into()),
                effort: None,
                read: None,
                args: vec![],
            },
        )
        .unwrap();
        assert!(matches!(reply, BoardReply::Member { ref member } if member.name == "seat-b"));
        assert_eq!(
            e.slot(e.key, |s| s.live.as_ref().map(|l| l.pane_id.clone())),
            Some(retry_pane_id),
            "retrying Lead pane must stay alive and uncut"
        );
        assert_eq!(ledger.refusal(e.seat, None).unwrap().unwrap().coverage, RefusalCoverage::Held(HeldWhy::NoBackup));
        assert_eq!(ledger.member(e.seat).unwrap().unwrap().model, None);
    }

    // 2. Active in-turn Lead pane (`telling.in_turn() == true`) even if `refused_through` is set -> must not cut.
    {
        let e = Ends::new(MemberRole::Lead);
        let pane = e.pane(e.key);
        fail(&e, &pane, spent());
        e.live(e.key, |live| {
            live.telling.status(2, Some(ProgramState::Working));
        });
        assert!(e.slot(e.key, |s| s.live.as_ref().is_some_and(|l| l.telling.in_turn())));
        ask(
            &e,
            None,
            Some("B-lead-busy"),
            BoardCall::MemberBackup {
                of: "seat".into(),
                name: Some("seat-b".into()),
                harness: "stand".into(),
                model: Some("alt-model".into()),
                effort: None,
                read: None,
                args: vec![],
            },
        )
        .unwrap();
        pane.assert_runs();
        assert_eq!(
            e.rt.board.ledger().refusal(e.seat, None).unwrap().unwrap().coverage,
            RefusalCoverage::Held(HeldWhy::NoBackup)
        );
    }
}

/// `m-6074` (`@r1` P2): if a joined new-backup transfer fails inside SQLite (e.g. an aborted
/// message insert while writing the moved brief), the rollback must NOT strand the earlier
/// committed `pending_handoffs` stage — the stage is settled cleanly so `Start`, a fresh note,
/// or `task_assign` can still recover the held task.
#[tokio::test]
async fn m6074_new_backup_joined_transfer_abort_settles_stage_without_stranding() {
    let tmp = tempfile::tempdir().unwrap();
    let mut e = Ends::new(MemberRole::Worker);
    let (rt, db) = file_runtime_at(tmp.path(), Arc::new(ManualClock::at(NOW)));
    e.rt = rt;
    Arc::get_mut(&mut e.rt).unwrap().harnesses.insert(e.stand.id(), e.stand.clone());
    Arc::get_mut(&mut e.rt).unwrap().began = Instant::now() - Duration::from_secs(300);
    e.project = project_of(&e.rt, tmp.path(), "p");
    let [_, owner] = [("chief", MemberRole::Chief), ("owner", MemberRole::Lead)].map(|(name, role)| {
        let id = member_on(&e.rt, &e.project, name, role, "stand", None, None).id;
        let live = dummy_live_pane(name, name, Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
        e.rt.slots().entry(PaneKey::own(id)).or_default().live = Some(live);
        id
    });
    e.owner = owner;
    let seat = member_on(&e.rt, &e.project, "seat", MemberRole::Worker, "stand", None, None);
    e.seat = seat.id;
    e.key = routed_task_on(&e.rt, &e.project, &seat);
    let task_id = e.key.task.unwrap();
    e.rt.board.ledger().task_set_given_by(task_id, Some(owner)).unwrap();

    let pane = e.pane(e.key);
    let mut reply_rx = None;
    let trigger_conn = rusqlite::Connection::open(&db).unwrap();
    during_hold(&e, &pane, |scope| {
        reply_rx = Some(asked(
            scope,
            &e,
            |h| h.is_some_and(|h| !h.blocked && h.asked_by == Party::Board),
            || ask(&e, None, Some("B-abort"), add_backup_call("seat", "seat-b", "stand", vec![])),
        ));
        // Abort any insert into `messages` while the joined transfer tries to write the moved brief.
        trigger_conn
            .execute_batch(
                "CREATE TRIGGER test_abort_brief_insert BEFORE INSERT ON messages
                 BEGIN SELECT RAISE(ABORT, 'simulated brief insert failure'); END;",
            )
            .unwrap();
    });
    let reply = reply_rx.unwrap().recv_timeout(PATIENCE).unwrap().unwrap();
    assert!(matches!(reply, BoardReply::Member { ref member } if member.name == "seat-b"));
    trigger_conn.execute_batch("DROP TRIGGER test_abort_brief_insert;").unwrap();

    let ledger = e.rt.board.ledger();
    // Stage MUST be settled (never left stranded), task stays cleanly held on primary.
    assert!(ledger.pending_handoff_get(task_id).unwrap().is_none(), "joined stage must not be stranded");
    assert_eq!(ledger.task(task_id).unwrap().unwrap().assignee, Some(e.seat));
    assert_eq!(
        ledger.refusal(e.seat, Some(task_id)).unwrap().unwrap().coverage,
        RefusalCoverage::Held(HeldWhy::NoBackup)
    );
    assert_eq!(ledger.refusal(e.seat, Some(task_id)).unwrap().unwrap().stage_id, None);
    let backup_id = ledger.member_by_name(e.project.id, "seat-b").unwrap().unwrap().id;
    assert!(ledger.unread_for_member(backup_id).unwrap().is_empty());

    // Subsequent recovery is NOT wedged: a fresh note or `task_assign` can recover the held task.
    assert!(e.rt.held_restart(e.key, super::super::held_recovery::Relaunch::Message).is_some());
    assert!(e.rt.held_restart(e.key, super::super::held_recovery::Relaunch::Start).is_some());
    let _w4 = target(&e);
    let moved = ask(&e, None, Some("A-recover"), assign(&e, "w4")).unwrap();
    assert_eq!(view(&moved).assignee.as_deref(), Some("w4"));
}

#[tokio::test]
async fn m6309_chief_swap_cannot_bounce_a_refused_lead_or_duplicate_its_notes() {
    for now in [true, false] {
        let e = Ends::new(MemberRole::Lead);
        let ledger = e.rt.board.ledger();
        let first = e.pane(e.key);
        let waiting = e.queue(e.key, "keep this instruction");
        fail(&e, &first, spent());
        let original = ledger.unread_for_member(chief(&e)).unwrap()[0].id;
        let diagnostic = ledger.unread_for_person(e.project.id).unwrap()[0].id;
        ledger.mark_read(&[original], NOW).unwrap();
        // Direct fixture setup keeps the hold intact until the Chief switches.
        let backup =
            member_on(&e.rt, &e.project, "reserve", MemberRole::Lead, "stand", Some("reserve-model"), Some(e.seat));
        let pass = pass_of(&e, chief(&e));
        let exchange = || ask(&e, Some(&pass), None, BoardCall::MemberToBackup { name: "seat".into(), now });
        exchange().unwrap();
        if !now {
            e.rt.switch_when_at_rest(e.seat);
        }
        first.assert_ended();
        assert_eq!(e.member().model, backup.model);
        let fact = ledger.refusal(e.seat, None).unwrap().unwrap();
        assert_eq!(fact.coverage, RefusalCoverage::Swapped);
        assert!(fact.told);
        let second = e.pane(e.key);
        fail(&e, &second, cf_harness::record::Refusal { said: "owner-private".into(), ..spent() });
        second.assert_runs();
        assert_eq!(e.member().model, backup.model);
        assert_eq!(
            ledger.refusal(e.seat, None).unwrap().unwrap().coverage,
            RefusalCoverage::Held(HeldWhy::AlreadySwapped)
        );
        assert!(exchange().is_err());
        let shown = e.rt.member_view(&e.member(), Viewer::Member).unwrap();
        assert!(shown.held.as_deref().unwrap().contains("Blocked"));
        assert!(ledger.unread_for_member(chief(&e)).unwrap().is_empty());
        let note = ledger.message(original).unwrap().unwrap();
        assert!(note.read_at_ms.is_some());
        assert!(note.body.contains("Blocked") && note.body.contains("one message"), "{note:?}");
        assert!(!note.body.contains("owner-private") && !note.body.contains("quota"));
        let owner = ledger.unread_for_person(e.project.id).unwrap();
        assert_eq!(owner.len(), 1);
        assert_eq!(owner[0].id, diagnostic);
        assert!(owner[0].body.contains("Blocked"));
        assert!(ledger.message(waiting).unwrap().unwrap().read_at_ms.is_none());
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
    assert!(ledger.refusal(e.seat, e.key.task).unwrap().is_none());
    for key in [lead, seat] {
        assert!(ledger.refusal(key.member, None).unwrap().is_some());
        let next = e.started(key);
        e.rt.record_report(key, &next.id, Some((ProgramState::Working, None)));
        let end = e.rt.record_report(key, &next.id, Some((ProgramState::Done, None))).unwrap();
        e.rt.turn_ended_as_known(end, None, None, None);
        assert!(ledger.refusal(key.member, None).unwrap().is_none());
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
        let before = ledger.refusal(e.seat, Some(task)).unwrap();
        assert_eq!(e.call(BoardCall::ProjectRetryQuota).unwrap(), BoardReply::QuotaRetries { requested: 0 }, "{case}");
        assert_eq!(ledger.refusal(e.seat, Some(task)).unwrap(), before);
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
    let run = e.rt.take_seat_retry(&member, Some(e.key)).unwrap().unwrap();
    let ledger = e.rt.board.ledger();
    ledger.task_set_state(task, cf_proto::TaskState::Cancelled, NOW).unwrap();
    let replacement = routed_task_on(&e.rt, &e.project, &member);
    e.rt.retry_taken_seat(&member, e.key, &run, Some(task));
    first.assert_ended();
    assert!(e.launches().is_empty());
    assert!(ledger.unread_for_member(e.seat).unwrap().is_empty());
    assert_ne!(replacement.task, Some(task));
}
