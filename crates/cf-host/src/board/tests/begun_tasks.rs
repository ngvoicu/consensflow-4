//! What becomes of a member's tasks as what it runs on is changed: one begun goes on in its
//! conversation, on what that was started on, and one its harness blocks goes to the new harness with
//! its full handover. Each terminal here is a real child of the test's ([`Ends`]).

use super::teardown::Ends;
use super::*;
use cf_ledger::Party;
use cf_proto::{Availability, MessageKind, TaskState};

/// [`Ends`] for a worker on `stand`, its model and effort said, with `plain` to change it to.
pub(super) fn worker() -> (Ends, Arc<super::teardown::Stand>) {
    let mut e = Ends::new(MemberRole::Worker);
    let plain = e.add_plain();
    e.rt.board.ledger().member_change(e.seat, "stand", Some("m-1"), Some("high"), None, &["--own".to_owned()]).unwrap();
    (e, plain)
}

fn change(harness: &str, model: &str, args: &[&str]) -> BoardCall {
    BoardCall::MemberChange {
        name: "seat".into(),
        new_name: None,
        harness: harness.into(),
        model: Some(model.into()),
        effort: None,
        read: None,
        args: args.iter().map(|&arg| arg.to_owned()).collect(),
    }
}

/// The ways the person changes the seat to [`to_plain`]: by hand, by a save of the Default Team that
/// its slot follows, and with the Default Team applied.
const WAYS: [&str; 3] = ["by hand", "saved", "applied"];

fn to_plain(e: &Ends, way: &str) -> BoardCall {
    let on = |harness: &str, model: &str, effort: Option<&str>, args: &str| cf_proto::board::MemberSpec {
        name: String::new(),
        role: MemberRole::Worker,
        harness: harness.into(),
        model: Some(model.into()),
        effort: effort.map(str::to_owned),
        read: None,
        args: vec![args.to_owned()],
        tier: Some(Tier::Standard),
        is_consensus_coordinator: false,
        in_consensus: false,
    };
    let save = |expected_revision, one| BoardCall::DefaultTeamSet { expected_revision, members: vec![one] };
    let first = |one| match e.rt.handle(None, None, None, None, save(None, one)).unwrap() {
        BoardReply::DefaultTeamSaved { revision, updated_projects, .. } if updated_projects.is_empty() => revision,
        reply => panic!("{reply:?}"),
    };
    let plain = on("plain", "m-2", None, "--of-plain");
    match way {
        "by hand" => change("plain", "m-2", &["--of-plain"]),
        "saved" => save(Some(first(on("stand", "m-1", Some("high"), "--own"))), plain),
        _ => {
            first(plain);
            BoardCall::TeamApplyDefault { slots: None }
        }
    }
}

/// Makes `call`, which may be about no project.
fn made(e: &Ends, call: BoardCall) {
    let about = (!matches!(call, BoardCall::DefaultTeamSet { .. })).then_some("p");
    e.rt.handle(None, about, None, None, call).unwrap();
}

/// What `key`'s live terminal was started on: its harness, model, effort and own arguments.
pub(super) fn started_on(e: &Ends, key: PaneKey) -> (String, Option<String>, Option<String>, Vec<String>) {
    e.live(key, |live| {
        let (harness, runs) = live.started_on.clone();
        (harness, runs.model, runs.effort, runs.args)
    })
}

pub(super) fn on(
    harness: &str,
    model: &str,
    effort: Option<&str>,
    args: &[&str],
) -> (String, Option<String>, Option<String>, Vec<String>) {
    let args = args.iter().map(|&arg| arg.to_owned()).collect();
    (harness.to_owned(), Some(model.to_owned()), effort.map(str::to_owned), args)
}

pub(super) fn conversation(e: &Ends, key: PaneKey) -> Option<(String, String)> {
    e.rt.board.ledger().conversation_of(key.member, key.task).unwrap()
}

/// The harness, name and task of each conversation the seat was in before.
pub(super) fn earlier(e: &Ends) -> Vec<(String, Option<String>, Option<i64>)> {
    let all = e.rt.board.ledger().earlier_conversations(e.seat).unwrap();
    all.into_iter().map(|one| (one.harness, one.name, one.task_id)).collect()
}

/// `key`'s terminal refused for the account's credit and ended for it, its stop proven.
fn held(e: &Ends, key: PaneKey) {
    let pane = e.pane(key);
    recovery::fail_credit(e, &pane);
    pane.assert_ended();
    assert!(e.rt.board.ledger().member_block(e.seat).unwrap().is_some());
}

/// A task begun is started again on its conversation, harness, model and effort, whatever its
/// member was changed to since, and without arguments meant for another harness; the member's next
/// task takes the change.
#[tokio::test]
async fn a_task_begun_stays_on_what_it_began_on_and_the_next_one_takes_the_change() {
    for way in WAYS {
        let (e, plain) = worker();
        let pane = e.pane(e.key);
        let kept = conversation(&e, e.key).unwrap();
        made(&e, to_plain(&e, way));
        assert_eq!(conversation(&e, e.key), Some(kept.clone()), "{way}");
        assert!(earlier(&e).is_empty(), "{way}");
        pane.assert_runs();

        let next = e.task();
        for restart in 1..=2 {
            assert!(e.stop());
            assert_eq!(e.start().unwrap(), None);
            assert_eq!(started_on(&e, e.key), on("stand", "m-1", Some("high"), &[]), "{way}, restart {restart}");
            e.started(e.key).assert_runs();
            assert_eq!(e.launches().last().unwrap().takes_up.as_ref(), Some(&kept.1));
            assert_eq!(started_on(&e, next), on("plain", "m-2", None, &["--of-plain"]), "{way}, restart {restart}");
            e.started(next).assert_runs();
        }
        assert_eq!((e.launches().len(), plain.launch_count()), (2, 2), "{way}");
        assert_eq!(conversation(&e, e.key), Some(kept), "{way}");
        e.stop();
    }
}

/// Within its harness, too: a model picked in the member's new arguments is the member's, and the
/// arguments that pick none go along. A conversation begun on the harness's own model stays there.
#[tokio::test]
async fn a_new_model_of_the_same_harness_is_not_given_to_a_task_begun() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
    let ledger = rt.board.ledger();
    let (begun, waiting) = (routed_task_on(&rt, &p, &w1), routed_task_on(&rt, &p, &w1));
    ledger.conversation_set(w1.id, begun.task, "claude", "c-1", 5).unwrap();
    ledger.conversation_launched(w1.id, begun.task, None, None, 5).unwrap();
    let args = ["--model", "opus", "--verbose"].map(str::to_owned);
    ledger.member_change(w1.id, "claude", None, Some("high"), None, &args).unwrap();

    let now = ledger.member(w1.id).unwrap().unwrap();
    let runs = |member: &cf_ledger::Member| {
        let runs = rt.runs_on(member);
        (runs.model, runs.effort, runs.args)
    };
    let kept = rt.member_at(&now, begun);
    assert_eq!(runs(&kept), (None, None, vec!["--verbose".to_owned()]));
    assert_eq!(rt.member_at(&kept, begun), kept);
    assert_eq!(rt.member_at(&now, waiting), now);
    assert_eq!(rt.member_at(&now, PaneKey::own(w1.id)), now);
}

/// A harness that names its own session is still heard once its member was changed: the task's
/// conversation is written down under the harness its terminal runs, and is what it goes on in.
#[tokio::test]
async fn a_running_tasks_session_is_named_after_its_member_was_changed() {
    let tmp = tempfile::tempdir().unwrap();
    let harnesses: Vec<Arc<dyn Harness>> = vec![Arc::new(cf_harness::Codex), Arc::new(MockHarness("other"))];
    // 2026-12-15 00:00:00 UTC, before the rollout's own time.
    let launched = EpochMs::from_raw(1_797_292_800_000);
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(launched.as_u64())), harnesses);
    let p = project_of(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "codex", Some("gpt-a"));
    let key = routed_task_on(&rt, &p, &w1);
    let mut live = dummy_live_pane("p1", "rg-1", Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
    live.started_on = ("codex".to_owned(), rt.runs_on(&w1));
    live.launched_at_ms = launched;
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
    let ledger = rt.board.ledger();
    ledger.member_change(w1.id, "other", Some("m-2"), None, None, &[]).unwrap();
    assert_eq!(rt.member_running(key).unwrap().harness, "codex");

    sessions::codex_thread_proof::write_rollout(tmp.path(), "scanned", &p.dir, r#","source":"cli""#);
    assert!(rt.discover_session(key, key.task, "codex", launched, &(Some("gpt-a".into()), None)));
    assert_eq!(ledger.conversation_of(w1.id, key.task).unwrap(), Some(("codex".into(), "scanned".into())));
    let now = ledger.member(w1.id).unwrap().unwrap();
    let kept = rt.member_at(&now, key);
    assert_eq!((kept.harness.as_str(), kept.model.as_deref()), ("codex", Some("gpt-a")));
}

/// A blocked member changed to another harness: its task begins a new conversation there at once,
/// told all it was told, asked and answered; the conversation it left stays in its history.
#[tokio::test]
async fn a_blocked_task_goes_to_the_new_harness_with_its_full_handover() {
    for way in WAYS {
        let (e, plain) = worker();
        let (ledger, task) = (e.rt.board.ledger(), e.key.task.unwrap());
        let say = |from, to, kind, body: &str, reply_to| {
            let message = cf_ledger::NewMessage {
                project_id: e.project.id,
                to,
                from,
                task_id: Some(task),
                kind,
                body,
                reply_to,
                subject_member_id: None,
            };
            ledger.message_add(&message, 2).unwrap().id
        };
        let (chief, seat) = (Party::Member(e.owner), Party::Member(e.seat));
        let mut read = vec![say(chief, seat, MessageKind::Task, "T: Build", None)];
        read.push(say(chief, seat, MessageKind::Note, "Use tabs.", None));
        let asked = say(seat, chief, MessageKind::Question, "Which file?", None);
        read.push(say(chief, seat, MessageKind::Answer, "a.txt", Some(asked)));
        ledger.mark_read(&read, 3).unwrap();
        held(&e, e.key);
        let left = conversation(&e, e.key).unwrap();
        e.stand.records_say();
        let record = e.record_path(e.key);
        std::fs::write(&record, format!("{}\nagent\t4\tHalf of it is written.\n", left.1)).unwrap();

        made(&e, to_plain(&e, way));
        // Copied before the new terminal could take its place.
        std::fs::remove_file(record).unwrap();
        assert_eq!((e.launches().len(), plain.launch_count()), (0, 1));
        assert_eq!(started_on(&e, e.key), on("plain", "m-2", None, &["--of-plain"]));
        let pane = e.started(e.key);
        pane.assert_runs();
        let block = ledger.member_block(e.seat).unwrap().unwrap();
        assert_eq!(e.rt.slots()[&e.key].retry_attempt, block.attempt);
        assert_eq!(block.attempt.unwrap().task_id, Some(task));
        assert_eq!(earlier(&e), [("stand".to_owned(), Some(left.1.clone()), Some(task))]);
        assert_eq!(ledger.earlier_conversations(e.seat).unwrap()[0].model.as_deref(), Some("m-1"));
        assert_eq!(conversation(&e, e.key), None, "a new one, not yet named");

        let unread = ledger.unread_for_member(e.seat).unwrap();
        let [brief] = &unread[..] else { panic!("{unread:?}") };
        assert_eq!((brief.task_id, brief.kind), (Some(task), MessageKind::Task));
        for part in ["Build it.", "Use tabs.", "Which file?", "a.txt", "You began this task and could not go on"] {
            assert!(brief.body.contains(part), "{part}: {}", brief.body);
        }
        let BoardReply::History { text, .. } = e
            .call(BoardCall::History {
                of: Some("seat".into()),
                page: None,
                find: None,
                tools: false,
                before: None,
                limit: None,
                message_id: None,
                participant: None,
                dialogue: false,
            })
            .unwrap()
        else {
            panic!("expected a history")
        };
        assert!(text.contains("Half of it is written.") && text.contains("m-1"), "{text}");

        // It goes on there from now: restarted, it is not sent back.
        ledger.conversation_set(e.seat, e.key.task, "plain", "new-1", 6).unwrap();
        ledger.conversation_launched(e.seat, e.key.task, Some("m-2"), None, 6).unwrap();
        assert_eq!(e.rt.member_running(e.key).unwrap().harness, "plain");
        e.stop();
    }
}

/// A block holds all its member's work, so its other tasks on that harness leave it as well, unless
/// their terminal is in a turn; one begun on another harness keeps its conversation.
#[tokio::test]
async fn a_blocked_members_other_tasks_on_that_harness_leave_it_too() {
    let (e, plain) = worker();
    let ledger = e.rt.board.ledger();
    let (idle, busy, elsewhere) = (e.task(), e.task(), e.task());
    for (key, harness) in [(idle, "stand"), (busy, "stand"), (elsewhere, "claude")] {
        ledger.conversation_set(e.seat, key.task, harness, "begun", 5).unwrap();
        ledger.conversation_launched(e.seat, key.task, Some("m-1"), None, 5).unwrap();
    }
    let (idles, works) = (e.pane(idle), e.pane(busy));
    e.live(busy, |live| live.telling.status(1, Some(ProgramState::Working)));
    held(&e, e.key);

    e.call(change("plain", "m-2", &[])).unwrap();
    idles.assert_ended();
    works.assert_runs();
    let left: Vec<_> = earlier(&e).into_iter().map(|(_, _, task)| task).collect();
    assert_eq!((left.len(), left.contains(&e.key.task), left.contains(&idle.task)), (2, true, true));
    assert_eq!(conversation(&e, busy).unwrap().0, "stand");
    assert_eq!(conversation(&e, elsewhere).unwrap().0, "claude");
    // One attempt on the new harness, for the task that was refused; the other waits for it.
    assert_eq!((e.launches().len(), plain.launch_count()), (0, 1));
    e.started(e.key).assert_runs();
    e.stop();
}

/// Paused, nothing is started: the task has already left its conversation, and the person's Try
/// again starts it on the new harness.
#[tokio::test]
async fn a_blocked_task_changed_while_its_project_is_paused_starts_there_by_try_again() {
    let (e, plain) = worker();
    held(&e, e.key);
    e.rt.set_paused(e.project.id, true);
    e.call(change("plain", "m-2", &[])).unwrap();
    assert_eq!((e.launches().len(), plain.launch_count(), conversation(&e, e.key)), (0, 0, None));
    e.rt.set_paused(e.project.id, false);
    e.call(retry_call(e.rt.board.ledger(), e.seat)).unwrap();
    assert_eq!((e.launches().len(), plain.launch_count()), (0, 1));
    e.started(e.key).assert_runs();
    e.stop();
}

/// Within its harness a blocked task keeps its conversation and takes the new model, at the
/// person's Try again; a new name alone moves nothing.
#[tokio::test]
async fn a_blocked_task_keeps_its_conversation_on_a_new_model_of_its_harness() {
    let (e, plain) = worker();
    held(&e, e.key);
    let kept = conversation(&e, e.key).unwrap();
    e.call(change("stand", "m-2", &[])).unwrap();
    assert!(e.launches().is_empty() && earlier(&e).is_empty());
    e.call(retry_call(e.rt.board.ledger(), e.seat)).unwrap();
    assert_eq!(started_on(&e, e.key), on("stand", "m-2", None, &[]));
    assert_eq!(e.launches()[0].takes_up, Some(kept.1.clone()));

    // An attempt under way on the harness it leaves is ended, and the task begins on the other.
    let attempt = e.started(e.key);
    e.call(change("plain", "m-3", &[])).unwrap();
    attempt.assert_ended();
    assert_eq!((e.launches().len(), plain.launch_count()), (1, 1));
    assert_eq!(started_on(&e, e.key), on("plain", "m-3", None, &[]));
    assert_eq!(earlier(&e).len(), 1);
    let on_plain = e.started(e.key);
    on_plain.assert_runs();
    let rename = BoardCall::MemberChange {
        name: "seat".into(),
        new_name: Some("seat-2".into()),
        harness: "plain".into(),
        model: Some("m-3".into()),
        effort: None,
        read: None,
        args: Vec::new(),
    };
    e.call(rename).unwrap();
    on_plain.assert_runs();
    assert_eq!((plain.launch_count(), earlier(&e).len()), (1, 1));
    e.call(BoardCall::MemberStop { name: "seat-2".into() }).unwrap();
}

/// A task whose terminal cannot be started on its harness goes to the new one as well, with no
/// block to retry.
#[tokio::test]
async fn a_task_whose_terminal_does_not_start_goes_to_the_new_harness() {
    let (e, plain) = worker();
    let pane = e.pane(e.key);
    assert!(e.rt.end_pane(e.key));
    pane.assert_ended();
    e.not_installed(true);
    assert!(e.start().unwrap().is_some());
    e.rt.set_paused(e.project.id, true);
    e.call(change("plain", "m-2", &[])).unwrap();
    assert_eq!((plain.launch_count(), conversation(&e, e.key)), (0, None));
    e.rt.set_paused(e.project.id, false);
    assert_eq!(e.start().unwrap(), None);
    assert_eq!(started_on(&e, e.key), on("plain", "m-2", None, &[]));
    assert_eq!(plain.launch_count(), 1);
    assert_eq!(earlier(&e).len(), 1);
    e.started(e.key).assert_runs();

    // One whose member rests is held up too, unless its terminal is in a turn.
    let stuck = || e.rt.stuck_tasks(&e.member()).unwrap();
    assert_eq!(stuck(), [0; 0]);
    e.rt.board.record_cooldown(e.seat, NOW + HOUR_MS, "model unavailable").unwrap();
    assert_eq!(stuck(), [e.key.task.unwrap()]);
    e.live(e.key, |live| live.telling.status(1, Some(ProgramState::Working)));
    assert_eq!(stuck(), [0; 0]);
    e.live(e.key, |live| live.telling.status(1, Some(ProgramState::Idle)));
    e.not_installed(false);
    e.rt.board.ledger().conversation_set(e.seat, e.key.task, "plain", "begun-there", 6).unwrap();
    let resting = e.started(e.key);
    e.call(change("stand", "m-3", &[])).unwrap();
    resting.assert_ended();
    assert_eq!(started_on(&e, e.key), on("stand", "m-3", None, &[]));
    e.started(e.key).assert_runs();
    e.stop();
}

/// A task that continues a finished one (`--after`) takes up its conversation only where that was: a
/// member changed to another harness since begins a new one, and back there takes it up.
#[tokio::test]
async fn a_continuing_task_begins_anew_on_another_harness_than_the_finished_one() {
    let (e, plain) = worker();
    let ledger = e.rt.board.ledger();
    let done = e.key.task.unwrap();
    e.pane(e.key);
    let kept = conversation(&e, e.key).unwrap();
    assert!(e.stop());
    ledger.conversation_archive_for_task(done, NOW, false).unwrap();
    ledger.task_set_state(done, TaskState::Finished, NOW).unwrap();

    for (harness, model, takes_up) in [("plain", "m-2", None), ("stand", "m-3", Some(kept.1.clone()))] {
        e.call(change(harness, model, &[])).unwrap();
        let next = e.task();
        ledger.task_set_continue_from(next.task.unwrap(), Some(done)).unwrap();
        assert_eq!(e.start().unwrap(), None);
        assert_eq!(started_on(&e, next), on(harness, model, None, &[]));
        assert_eq!(e.live(next, |live| live.took_up.as_ref().map(|took| took.name.clone())), takes_up);
        e.started(next).assert_runs();
        assert!(e.stop());
        ledger.task_set_state(next.task.unwrap(), TaskState::Finished, NOW).unwrap();
    }
    assert_eq!((e.launches().len(), plain.launch_count()), (1, 1));
}

/// `key`'s terminal reports `state` now.
fn reports(e: &Ends, key: PaneKey, state: ProgramState) {
    e.live(key, |live| live.telling.status(1, Some(state)));
}

fn begun_on(e: &Ends, key: PaneKey) -> Option<cf_ledger::ActiveConversation> {
    e.rt.board.ledger().conversation_active(key.member, key.task).unwrap()
}

/// The person's Try again of a blocked task, in the middle of its turn, is left to it by a change of
/// harness and by one of the model alone: its terminal runs on, in its conversation, on what that
/// was started on. The change ended the attempt's claim, so its turn's end ends the terminal, the
/// member stays blocked, and the next Try again takes the task up where it was.
#[tokio::test]
async fn a_retry_in_the_middle_of_its_turn_is_left_to_it() {
    for harness in ["plain", "stand"] {
        let (e, plain) = worker();
        let ledger = e.rt.board.ledger();
        held(&e, e.key);
        e.call(retry_call(ledger, e.seat)).unwrap();
        let retry = e.started(e.key);
        let before = begun_on(&e, e.key).unwrap();
        assert_eq!(before.launched.as_ref().unwrap().model.as_deref(), Some("m-1"));
        e.rt.record_report(e.key, &retry.id, Some((ProgramState::Working, None)));

        e.call(change(harness, "m-2", &[])).unwrap();
        retry.assert_runs();
        assert_eq!(begun_on(&e, e.key), Some(before.clone()), "{harness}");
        assert!(earlier(&e).is_empty(), "{harness}");
        assert_eq!((e.launches().len(), plain.launch_count()), (1, 0), "{harness}");

        let end = e.rt.record_report(e.key, &retry.id, Some((ProgramState::Done, None))).expect("a turn's end");
        e.rt.turn_ended_as_known(end, None, None, None);
        retry.assert_ended();
        assert!(ledger.member_block(e.seat).unwrap().unwrap().attempt.is_none());
        e.call(retry_call(ledger, e.seat)).unwrap();
        assert_eq!(started_on(&e, e.key), on("stand", "m-1", Some("high"), &[]), "{harness}");
        assert_eq!(e.launches().last().unwrap().takes_up, Some(before.name), "{harness}");
        e.started(e.key).assert_runs();
        e.stop();
    }
}

/// The seat's task held up with no terminal: its harness blocks it, or its terminal did not start.
fn held_up(e: &Ends, blocked: bool) {
    if blocked {
        held(e, e.key);
    } else {
        let pane = e.pane(e.key);
        assert!(e.rt.end_pane(e.key));
        pane.assert_ended();
        e.slot(e.key, |slot| slot.start_error = Some("it is not installed".to_owned()));
    }
}

/// A held-up task whose last terminal is still being started or ended, or was not seen to end, stays
/// where it is, blocked or not: what that terminal started may still write to its conversation and to
/// the project's folder.
#[tokio::test]
async fn a_held_up_task_whose_terminal_may_still_run_is_not_moved() {
    fn guard(slot: &mut TerminalSlot, state: StopState) {
        slot.stop_guard = Some(StopGuard { pane_id: "p-old".to_owned(), run_gen: 99, state });
    }
    type Set = fn(&mut TerminalSlot);
    let guards: [(&str, Set); 5] = [
        ("ending", |slot| guard(slot, StopState::Ending)),
        ("end unconfirmed", |slot| guard(slot, StopState::EndUnconfirmed)),
        ("leftovers unconfirmed", |slot| slot.ends_unconfirmed = true),
        ("starting", |slot| slot.launching_dir = Some(PathBuf::from("launch"))),
        ("exiting", |slot| slot.pending_exit = Some("p-old".to_owned())),
    ];
    for blocked in [true, false] {
        let (e, plain) = worker();
        let ledger = e.rt.board.ledger();
        held_up(&e, blocked);
        let (before, task) = (begun_on(&e, e.key), e.key.task.unwrap());
        let stays = |why: &str| {
            assert_eq!(e.rt.stuck_tasks(&e.member()).unwrap(), [0; 0], "{why} {blocked}");
            // Of a blocked member no change is taken at all while a stop of its is not proven.
            let refused = blocked && e.rt.start_blocked(e.key).is_some();
            assert_eq!(e.call(change("plain", "m-2", &[])).is_err(), refused, "{why} {blocked}");
            assert_eq!(begun_on(&e, e.key), before, "{why} {blocked}");
            assert_eq!((earlier(&e).len(), e.launches().len(), plain.launch_count()), (0, 0, 0), "{why} {blocked}");
        };
        let start_error = Some("it is not installed".to_owned());
        for (why, set) in guards {
            e.slot(e.key, |slot| {
                *slot = TerminalSlot { start_error: start_error.clone(), ..Default::default() };
                set(slot);
            });
            stays(why);
        }
        // Known from the ledger alone, as after the host was started again.
        e.slot(e.key, |slot| *slot = TerminalSlot { start_error, ..Default::default() });
        let run = cf_ledger::StopRun {
            member_id: e.seat,
            task_id: e.key.task,
            pane_id: "p-older".to_owned(),
            run_gen: 98,
            host_open: ledger.host_open(),
        };
        ledger.protect_stop(&run).unwrap();
        stays("stop not proven");

        // Seen to be gone, the same change moves it.
        assert!(ledger.record_stop_proof(&run, NOW).unwrap());
        assert_eq!(e.rt.stuck_tasks(&e.member()).unwrap(), [task], "{blocked}");
        e.call(change("plain", "m-2", &[])).unwrap();
        assert_eq!((earlier(&e).len(), plain.launch_count()), (1, 1), "{blocked}");
        e.started(e.key).assert_runs();
        e.stop();
    }
}

/// A task being moved to another member is left to that move while it is in flight. One whose move
/// failed, its terminal's stop proven, follows its member's change, and that move no longer holds it
/// back: not on the harness it leaves, nor on its own.
#[tokio::test]
async fn a_failed_move_of_a_task_holds_it_back_no_longer_once_its_member_is_changed() {
    for (blocked, harness) in [(true, "plain"), (true, "stand"), (false, "plain"), (false, "stand")] {
        let case = format!("{harness} {blocked}");
        let (e, plain) = worker();
        let ledger = e.rt.board.ledger();
        let to = member_on(&e.rt, &e.project, "w2", MemberRole::Worker, "claude", None);
        let other = e.task();
        e.pane(other);
        assert!(e.rt.end_pane(other));
        held_up(&e, blocked);
        if !blocked {
            e.rt.board.record_cooldown(e.seat, NOW + HOUR_MS, "model unavailable").unwrap();
        }
        let keys = [e.key, other];
        let stages = keys.map(|key| {
            let run = proven_stop(ledger, key);
            let request = cf_ledger::HandoffRequest {
                task_id: key.task.unwrap(),
                from_member: e.seat,
                to_member: to.id,
                why: "move",
                asked_by: Party::Person,
                run: cf_ledger::HandoffRun::Join(&run),
                reservation: None,
            };
            ledger.pending_handoff_stage(request, None, None, NOW).unwrap()
        });
        let staged = || keys.map(|key| ledger.pending_handoff_get(key.task.unwrap()).unwrap().map(|one| one.stage_id));
        let before = keys.map(|key| begun_on(&e, key));
        assert_eq!(e.rt.stuck_tasks(&e.member()).unwrap(), [0; 0], "{case}");
        e.call(change(harness, "m-2", &[])).unwrap();
        assert_eq!((keys.map(|key| begun_on(&e, key)), staged()), (before, stages.map(Some)), "{case}");

        for (key, stage) in keys.into_iter().zip(stages) {
            let failed = cf_ledger::HandoffOutcome::Blocked;
            ledger.pending_handoff_finish(key.task.unwrap(), stage, failed, None, NOW).unwrap();
        }
        // The change just made ended the rest.
        if !blocked {
            e.rt.board.record_cooldown(e.seat, NOW + HOUR_MS, "model unavailable").unwrap();
        }
        assert_eq!(e.rt.stuck_tasks(&e.member()).unwrap().len(), 2, "{case}");
        e.call(change(harness, "m-3", &[])).unwrap();
        assert_eq!(staged(), [None, None], "{case}");
        for key in keys {
            e.queue(key, "Go on.");
        }
        if blocked && harness == "stand" {
            e.call(retry_call(ledger, e.seat)).unwrap();
        }
        e.passes();
        // A blocked member has one attempt, whose success lets its other task start.
        let running = if blocked { &keys[..1] } else { &keys[..] };
        for &key in running {
            assert_eq!(started_on(&e, key), on(harness, "m-3", None, &[]), "{case}");
            e.started(key).assert_runs();
        }
        let launches = if harness == "plain" { plain.launch_count() } else { e.launches().len() };
        assert_eq!(launches, running.len(), "{case}");
        assert_eq!(earlier(&e).len(), if harness == "plain" { 2 } else { 0 }, "{case}");
        e.stop();
    }
}

/// What a terminal that is gone left running is ended before its task begins on the new harness.
#[tokio::test]
async fn what_a_dead_terminal_left_running_does_not_outlive_its_tasks_move() {
    use cf_process::tree::{self, Ending};
    let (e, plain) = worker();
    let (pane, child) = e.tree(e.key).await;
    e.slot(e.key, |slot| {
        slot.live = None;
        slot.start_error = Some("it is not installed".to_owned());
    });
    e.call(change("plain", "m-2", &[])).unwrap();
    pane.assert_ended();
    assert!(matches!(tree::end(&child), Ending::Nothing));
    assert_eq!((earlier(&e).len(), plain.launch_count()), (1, 1));
    e.started(e.key).assert_runs();
    e.stop();
}

/// A blocked task this host has no terminal's place for, as after the host was started again, is
/// moved as one it has: what its block holds is read from the ledger.
#[tokio::test]
async fn a_blocked_task_with_no_place_for_a_terminal_is_moved() {
    let (e, plain) = worker();
    held(&e, e.key);
    e.rt.slots().remove(&e.key);
    assert_eq!(e.rt.stuck_tasks(&e.member()).unwrap(), [e.key.task.unwrap()]);
    e.call(change("plain", "m-2", &[])).unwrap();
    assert_eq!((earlier(&e).len(), plain.launch_count()), (1, 1));
    assert_eq!(started_on(&e, e.key), on("plain", "m-2", None, &[]));
    e.started(e.key).assert_runs();
    e.stop();
}

/// Moved, a task whose terminal, running or already gone, could not be seen to end with all it
/// started is started nowhere beside it, by the change, a pass or Try again. Once that end is
/// confirmed it starts on the new harness, once.
#[tokio::test]
async fn a_moved_task_never_runs_beside_a_terminal_that_may_still_run() {
    for (blocked, runs) in [(true, true), (true, false), (false, true), (false, false)] {
        let (e, plain) = worker();
        let ledger = e.rt.board.ledger();
        let left = if !runs {
            held_up(&e, blocked);
            None
        } else {
            if blocked {
                held(&e, e.key);
                e.call(retry_call(ledger, e.seat)).unwrap();
            } else {
                e.pane(e.key);
                e.rt.board.record_cooldown(e.seat, NOW + HOUR_MS, "model unavailable").unwrap();
            }
            reports(&e, e.key, ProgramState::Idle);
            Some(e.started(e.key))
        };
        e.rt.programs().unknown.push((e.seat, "unnamed-leftover".to_owned()));
        let launched = e.launches().len();

        let BoardReply::MemberChanged { member } = e.call(change("plain", "m-2", &[])).unwrap() else { panic!() };
        if let Some(left) = left {
            left.assert_ended();
        }
        assert!(!member.running, "{blocked} {runs}");
        let not_confirmed = |slot: &mut TerminalSlot| {
            assert!(slot.ends_unconfirmed && slot.live.is_none(), "{blocked} {runs}");
            assert_eq!(slot.start_error.as_deref(), Some(lifecycle::STOP_NOT_CONFIRMED), "{blocked} {runs}");
        };
        e.slot(e.key, not_confirmed);
        assert_eq!(earlier(&e).len(), 1, "{blocked} {runs}");
        e.queue(e.key, "Go on.");
        e.passes();
        if blocked {
            e.call(retry_call(ledger, e.seat)).unwrap_err();
        }
        e.slot(e.key, not_confirmed);
        assert_eq!((e.launches().len(), plain.launch_count()), (launched, 0), "{blocked} {runs}");

        e.rt.forget_program("unnamed-leftover");
        let _ = e.start();
        if blocked {
            e.call(retry_call(ledger, e.seat)).unwrap();
        }
        e.passes();
        assert_eq!((e.launches().len(), plain.launch_count()), (launched, 1), "{blocked} {runs}");
        assert_eq!(started_on(&e, e.key), on("plain", "m-2", None, &[]), "{blocked} {runs}");
        e.started(e.key).assert_runs();
        e.stop();
    }
}

/// A terminal that is idle only to look at is left alone as one in its turn is: it has read what no
/// turn has begun for yet, or its harness's command is bringing it something.
#[tokio::test]
async fn a_held_up_task_with_something_in_flight_goes_on() {
    let (e, plain) = worker();
    let pane = e.pane(e.key);
    let before = begun_on(&e, e.key);
    reports(&e, e.key, ProgramState::Idle);
    e.rt.board.record_cooldown(e.seat, NOW + HOUR_MS, "model unavailable").unwrap();
    let stuck = || e.rt.stuck_tasks(&e.member()).unwrap();
    let task = e.key.task.unwrap();
    assert_eq!(stuck(), [task]);

    let read = EarlyRead { message_id: 1, began: EpochMs::from_raw(1), deliver_at: UptimeMs(0), next_line: false };
    type Set = fn(&mut LivePane, Option<EarlyRead>);
    let in_flight: [(&str, Set); 5] = [
        ("early read", |live, read| live.early_read = read),
        ("command", |live, read| live.set_command_running(read.is_some())),
        ("submitted", |live, read| live.submitted_after = read.map(|read| read.message_id)),
        ("turn's end looked at", |live, read| live.refusal_check = read.is_some()),
        ("error looked at", |live, read| live.error_check = read.is_some()),
    ];
    for (what, set) in in_flight {
        e.live(e.key, |live| set(live, Some(read)));
        assert_eq!(stuck(), [0; 0], "{what}");
        e.live(e.key, |live| set(live, None));
        assert_eq!(stuck(), [task], "{what}");
    }
    e.live(e.key, |live| live.early_read = Some(read));
    e.call(change("plain", "m-2", &[])).unwrap();
    pane.assert_runs();
    assert_eq!((begun_on(&e, e.key), plain.launch_count()), (before, 0));
    e.stop();
}

/// Arguments that name a conversation, given to a member since, take no task begun out of its own:
/// it is started without them. The member's next task has them.
#[tokio::test]
async fn arguments_naming_another_conversation_take_no_begun_task_there() {
    let (e, _) = worker();
    let ledger = e.rt.board.ledger();
    e.pane(e.key);
    let kept = conversation(&e, e.key).unwrap();
    let naming = ["pick-up", "elsewhere"];
    let own: Vec<String> = naming.iter().map(|&arg| arg.to_owned()).collect();
    ledger.member_change(e.seat, "stand", Some("m-1"), Some("high"), None, &own).unwrap();
    // As it was last started, and where that is not known any more.
    for forgotten in [false, true] {
        assert!(e.stop());
        if forgotten {
            ledger.conversation_launch_forget(e.seat, e.key.task.unwrap()).unwrap();
        }
        assert_eq!(e.start().unwrap(), None);
        assert_eq!(e.launches().last().unwrap().takes_up.as_ref(), Some(&kept.1), "{forgotten}");
        assert_eq!(started_on(&e, e.key), on("stand", "m-1", Some("high"), &[]), "{forgotten}");
        assert_eq!(conversation(&e, e.key).as_ref(), Some(&kept), "{forgotten}");
        e.started(e.key).assert_runs();
    }
    assert!(e.stop());
    let next = e.task();
    assert_eq!(e.start().unwrap(), None);
    assert_eq!(started_on(&e, next), on("stand", "m-1", Some("high"), &naming));
    e.started(next).assert_runs();
    e.stop();
}

/// The reply to a change that moved a task shows the member once that task was started again, and so
/// does the same call sent again.
#[tokio::test]
async fn the_reply_to_a_change_shows_the_terminal_it_started() {
    let (e, plain) = worker();
    held(&e, e.key);
    let send = || {
        let reply = e.rt.handle(None, Some("p"), None, Some("change-1"), change("plain", "m-2", &[])).unwrap();
        let BoardReply::MemberChanged { member } = reply else { panic!("{reply:?}") };
        member
    };
    let shown = send();
    e.started(e.key).assert_runs();
    assert!(shown.running && shown.pane_id.is_some() && shown.started_on.is_none(), "{shown:?}");
    assert!(matches!(shown.availability, Availability::Blocked { retrying: true, .. }), "{:?}", shown.availability);
    assert_eq!((send(), plain.launch_count()), (shown, 1));
    e.stop();
}
