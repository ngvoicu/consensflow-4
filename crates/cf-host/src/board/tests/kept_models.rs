//! What a new model or effort means on a harness whose conversations keep the ones they began with
//! (Grok Build): another conversation. A Chief's or a Counsel's is handed over to by a Switch; a task
//! begun goes on as it is, and one that continues another's begins anew. And what a change does to a
//! Switch that waits already, on any harness. Each terminal here is a real child of the test's
//! ([`Ends`]), but for the last test's, which starts none.

use super::begun_tasks::{conversation, earlier, on, started_on, worker};
use super::teardown::{ControlledPane, Ends};
use super::*;
use cf_proto::{MessageKind, TaskState};

/// A Chief or a Counsel on model `m-1` at effort `high`, whose conversations keep those.
fn standing(role: MemberRole) -> Ends {
    let e = Ends::new(role);
    e.stand.keeps_first_model();
    e.rt.board.ledger().member_change(e.seat, "stand", Some("m-1"), Some("high"), None, &[]).unwrap();
    e
}

fn change(new_name: Option<&str>, model: &str, effort: &str, args: &[&str]) -> BoardCall {
    BoardCall::MemberChange {
        name: "seat".into(),
        new_name: new_name.map(str::to_owned),
        harness: "stand".into(),
        model: Some(model.into()),
        effort: Some(effort.into()),
        read: None,
        args: owned(args),
    }
}

fn switch(harness: &str, model: &str, skip_history: bool) -> BoardCall {
    BoardCall::MemberSwitch {
        name: "seat".into(),
        harness: harness.into(),
        model: Some(model.into()),
        effort: Some("high".into()),
        read: None,
        now: false,
        skip_history,
    }
}

fn owned(args: &[&str]) -> Vec<String> {
    args.iter().map(|&arg| arg.to_owned()).collect()
}

fn runs(member: &cf_ledger::Member) -> (Option<&str>, Option<&str>) {
    (member.model.as_deref(), member.effort.as_deref())
}

/// The name and the arguments are saved at once; the model or effort waits for the end of the turn
/// under way, and then begins a new conversation, handed over to as by any Switch.
#[tokio::test]
async fn a_standing_seats_new_model_or_effort_is_handed_over_to_by_a_switch() {
    for role in [MemberRole::Chief, MemberRole::Counsel] {
        for (model, effort) in [("m-2", "high"), ("m-1", "low")] {
            let e = standing(role);
            let pane = e.pane(e.key);
            let left = conversation(&e, e.key);
            e.rt.record_report(e.key, &pane.id, Some((ProgramState::Working, None)));

            let BoardReply::MemberChanged { member } =
                e.call(change(Some("renamed"), model, effort, &["--own"])).unwrap()
            else {
                panic!("expected MemberChanged");
            };
            assert_eq!(member.switching_to, Some(format!("stand ({model} · {effort})")));
            let now = e.member();
            assert_eq!((now.name.as_str(), now.args.as_slice()), ("renamed", &["--own".to_owned()][..]));
            assert_eq!(runs(&now), (Some("m-1"), Some("high")), "{role:?}: not before its turn ends");
            e.passes();
            pane.assert_runs();
            assert_eq!(conversation(&e, e.key), left);

            e.rt.record_report(e.key, &pane.id, Some((ProgramState::Idle, None)));
            e.passes();
            pane.assert_ended();
            let now = e.member();
            assert_eq!(runs(&now), (Some(model), Some(effort)), "{role:?}");
            assert_eq!(now.args, ["--own"]);
            assert_eq!(taken_up(&e), [None]);
            assert_eq!(started_on(&e, e.key), on("stand", model, Some(effort), &["--own"]));
            let kept = e.rt.board.ledger().earlier_conversations(e.seat).unwrap();
            let [kept] = &kept[..] else { panic!("{kept:?}") };
            assert_eq!((kept.model.as_deref(), kept.effort.as_deref()), (Some("m-1"), Some("high")));
            assert_eq!(unread(&e), [MessageKind::Handover]);
        }
    }
}

/// The member as the reply to a change shows it.
fn changed(e: &Ends, change: BoardCall) -> cf_proto::MemberView {
    match e.call(change).unwrap() {
        BoardReply::MemberChanged { member } => member,
        other => panic!("{other:?}"),
    }
}

/// A Chief in the middle of a turn on `m-1`, with the Switch `ask` asked for waiting for the end of it.
/// Its conversations go on with the model they began with alone, or on any (`keeps_first`).
fn asked_to_switch(keeps_first: bool, ask: &BoardCall) -> (Ends, ControlledPane) {
    let mut e = standing(MemberRole::Chief);
    if !keeps_first {
        e.stand.takes_up_on_any_model();
    }
    e.add_plain();
    let pane = e.pane(e.key);
    e.rt.record_report(e.key, &pane.id, Some((ProgramState::Working, None)));
    e.call(ask.clone()).unwrap();
    assert!(e.rt.board.ledger().switch_of(e.seat).unwrap().is_some(), "{ask:?}");
    (e, pane)
}

fn rests(e: &Ends, pane: &ControlledPane) {
    e.rt.record_report(e.key, &pane.id, Some((ProgramState::Idle, None)));
    e.passes();
}

fn unread(e: &Ends) -> Vec<MessageKind> {
    e.rt.board.ledger().unread_for_member(e.seat).unwrap().iter().map(|one| one.kind).collect()
}

fn taken_up(e: &Ends) -> Vec<Option<String>> {
    e.launches().iter().map(|one| one.takes_up.clone()).collect()
}

/// Changed back to what it runs on now, it goes on there: in its terminal as it is, or with other
/// arguments in another on the same conversation.
#[tokio::test]
async fn a_change_back_to_the_model_it_runs_on_takes_the_waiting_switch_back() {
    let fresh = switch("stand", "m-2", true);
    for (keeps_first, ask) in [(true, change(None, "m-2", "high", &[])), (true, fresh.clone()), (false, fresh)] {
        for args in [&[][..], &["--own"]] {
            let case = format!("keeps its first: {keeps_first}, {ask:?}, then {args:?}");
            let (e, pane) = asked_to_switch(keeps_first, &ask);
            let (_, kept) = conversation(&e, e.key).unwrap();
            let member = changed(&e, change(None, "m-1", "high", args));
            assert_eq!((member.switching_to, member.pending_switch), (None, None), "{case}");
            assert_eq!(e.rt.board.ledger().switch_of(e.seat).unwrap(), None, "{case}");

            rests(&e, &pane);
            assert_eq!(runs(&e.member()), (Some("m-1"), Some("high")), "{case}");
            assert_eq!(conversation(&e, e.key).unwrap().1, kept, "{case}");
            assert_eq!(unread(&e), [], "{case}");
            if args.is_empty() {
                pane.assert_runs();
                assert_eq!(taken_up(&e), [], "{case}");
            } else {
                pane.assert_ended();
                assert_eq!(taken_up(&e), [Some(kept)], "{case}");
                assert_eq!(started_on(&e, e.key), on("stand", "m-1", Some("high"), args), "{case}");
            }
        }
    }
}

/// What the window sends with another name or other arguments is the model the Switch goes to: they
/// are saved at once, and the Switch goes on waiting as it was asked for, then runs with them.
#[tokio::test]
async fn another_name_or_other_arguments_leave_the_waiting_switch_as_it_is() {
    let fresh = switch("stand", "m-2", true);
    // Another conversation on just what it runs on now.
    let anew = switch("stand", "m-1", false);
    for (keeps_first, ask, model, handed_over) in [
        (true, change(None, "m-2", "high", &[]), "m-2", true),
        (true, fresh.clone(), "m-2", false),
        (true, anew.clone(), "m-1", true),
        (false, fresh, "m-2", false),
        (false, anew, "m-1", true),
    ] {
        for (new_name, args) in [(Some("renamed"), &[][..]), (None, &["--own"]), (None, &[])] {
            let case = format!("keeps its first: {keeps_first}, {ask:?}, then {new_name:?} {args:?}");
            let (e, pane) = asked_to_switch(keeps_first, &ask);
            let ledger = e.rt.board.ledger();
            let waits = ledger.switch_of(e.seat).unwrap();
            assert_eq!(waits.as_ref().unwrap().skip_history, !handed_over, "{case}");

            let member = changed(&e, change(new_name, model, "high", args));
            assert_eq!(member.switching_to, Some(format!("stand ({model} · high)")), "{case}");
            assert_eq!(ledger.switch_of(e.seat).unwrap(), waits, "{case}");
            let now = e.member();
            assert_eq!((now.name.as_str(), now.args.as_slice()), (new_name.unwrap_or("seat"), &owned(args)[..]));
            assert_eq!(runs(&now), (Some("m-1"), Some("high")), "{case}: not before its turn ends");
            e.passes();
            pane.assert_runs();

            rests(&e, &pane);
            pane.assert_ended();
            assert_eq!(ledger.switch_of(e.seat).unwrap(), None, "{case}");
            assert_eq!(runs(&e.member()), (Some(model), Some("high")), "{case}");
            assert_eq!(taken_up(&e), [None], "{case}");
            assert_eq!(started_on(&e, e.key), on("stand", model, Some("high"), args), "{case}");
            assert_eq!(unread(&e), if handed_over { vec![MessageKind::Handover] } else { Vec::new() }, "{case}");
        }
    }
}

/// The model a waiting Switch goes to was checked as it was asked for: another change is not refused
/// where the list of models cannot be read now, nor is that list asked for. Any other model is.
#[tokio::test]
async fn the_model_a_waiting_switch_goes_to_is_not_looked_up_again() {
    for keeps_first in [true, false] {
        // By its name in the list, as the window sends it, or by what its launch passes.
        for picked in ["Model 2", "m-2"] {
            let case = format!("keeps its first: {keeps_first}, {picked}");
            let (e, _pane) = asked_to_switch(keeps_first, &switch("stand", "m-2", true));
            let ledger = e.rt.board.ledger();
            let waits =
                cf_ledger::Switch { model_name: Some("Model 2".into()), ..ledger.switch_of(e.seat).unwrap().unwrap() };
            ledger.switch_set(e.seat, &waits).unwrap();
            e.stand.lists_unreadably();

            changed(&e, change(None, picked, "high", &["--own"]));
            assert_eq!(e.member().args, ["--own"], "{case}");
            assert_eq!(ledger.switch_of(e.seat).unwrap().as_ref(), Some(&waits), "{case}");
            assert_eq!(e.stand.unread_lists(), Some(0), "{case}");

            for (model, effort) in [("m-3", "high"), (picked, "low")] {
                let refused = e.call(change(None, model, effort, &[])).unwrap_err().to_string();
                assert!(refused.contains("models could not be read"), "{case}: {refused}");
            }
            assert!(e.stand.unread_lists() > Some(0), "{case}");
            assert_eq!(e.member().args, ["--own"], "{case}");
            assert_eq!(ledger.switch_of(e.seat).unwrap().as_ref(), Some(&waits), "{case}");
        }
    }
}

/// Where a conversation goes on with any model, a third one is its member's at once, as without a Switch:
/// its terminal starts again on its conversation once it is at rest.
#[tokio::test]
async fn a_change_to_a_third_model_takes_the_waiting_switch_back_where_a_conversation_goes_on_with_any() {
    let (e, pane) = asked_to_switch(false, &switch("stand", "m-2", true));
    let (_, kept) = conversation(&e, e.key).unwrap();
    let member = changed(&e, change(None, "m-3", "low", &[]));
    assert_eq!((member.switching_to, member.pending_switch), (None, None));
    assert!(member.restarts_at_rest);
    assert_eq!(e.rt.board.ledger().switch_of(e.seat).unwrap(), None);
    assert_eq!(runs(&e.member()), (Some("m-3"), Some("low")));
    e.passes();
    pane.assert_runs();

    rests(&e, &pane);
    pane.assert_ended();
    assert_eq!(taken_up(&e), [Some(kept)]);
    assert_eq!(started_on(&e, e.key), on("stand", "m-3", Some("low"), &[]));
}

/// The window shows a Switch to another harness beside what the member runs on now, which is what it
/// sends with another name. Any other change to that is the later act, and stands.
#[tokio::test]
async fn a_switch_to_another_harness_waits_on_through_a_change_of_name_alone() {
    let to_plain = switch("plain", "m-1", false);
    for keeps_first in [true, false] {
        for (new_name, model, args) in
            [(Some("renamed"), "m-1", &[][..]), (None, "m-1", &["--own"]), (None, "m-2", &[])]
        {
            let case = format!("keeps its first: {keeps_first}, then {new_name:?} {model} {args:?}");
            let (e, _pane) = asked_to_switch(keeps_first, &to_plain);
            let ledger = e.rt.board.ledger();
            let waits = ledger.switch_of(e.seat).unwrap();
            changed(&e, change(new_name, model, "high", args));
            let left = ledger.switch_of(e.seat).unwrap();
            if new_name.is_some() {
                assert_eq!(left, waits, "{case}");
            } else if keeps_first && model == "m-2" {
                assert_eq!(left.map(|switch| switch.harness).as_deref(), Some("stand"), "{case}: its own Switch");
            } else {
                assert_eq!(left, None, "{case}");
            }
        }
    }
}

#[tokio::test]
async fn a_change_to_a_third_model_takes_the_place_of_the_waiting_switch() {
    let (e, pane) = asked_to_switch(true, &change(None, "m-2", "high", &[]));
    let member = changed(&e, change(None, "m-3", "low", &["--own"]));
    let waits = member.pending_switch.unwrap();
    assert_eq!(waits.to, "stand (m-3 · low)");
    assert_eq!(
        (waits.harness.as_deref(), waits.model.as_deref(), waits.effort.as_deref()),
        (Some("stand"), Some("m-3"), Some("low"))
    );
    assert_eq!(runs(&e.member()), (Some("m-1"), Some("high")));

    rests(&e, &pane);
    pane.assert_ended();
    assert_eq!(runs(&e.member()), (Some("m-3"), Some("low")));
    assert_eq!(started_on(&e, e.key), on("stand", "m-3", Some("low"), &["--own"]));
    assert_eq!(unread(&e), [MessageKind::Handover]);
}

/// Nothing is handed over where nothing need be: with other arguments alone its terminal starts again
/// on its conversation, and a seat that never ran is changed at once.
#[tokio::test]
async fn a_change_that_leaves_no_conversation_is_no_switch() {
    let e = standing(MemberRole::Counsel);
    let ledger = e.rt.board.ledger();
    e.call(change(None, "m-2", "high", &[])).unwrap();
    assert_eq!((ledger.switch_of(e.seat).unwrap(), runs(&e.member())), (None, (Some("m-2"), Some("high"))));

    let pane = e.pane(e.key);
    let kept = conversation(&e, e.key).unwrap();
    e.call(change(None, "m-2", "high", &["--own"])).unwrap();
    assert_eq!(ledger.switch_of(e.seat).unwrap(), None);
    e.passes();
    pane.assert_ended();
    assert_eq!(e.launches().last().unwrap().takes_up, Some(kept.1));
}

/// Where the model was changed some other way, a start on the conversation would run the old one: a
/// new one is begun, and the old one is kept for its history. Unchanged, it is taken up.
#[tokio::test]
async fn a_start_on_another_model_than_its_conversation_began_on_begins_a_new_one() {
    for (model, effort, same) in [("m-1", "high", true), ("m-2", "high", false), ("m-1", "low", false)] {
        for keeps in [true, false] {
            let e = standing(MemberRole::Counsel);
            if !keeps {
                e.stand.takes_up_on_any_model();
            }
            let ledger = e.rt.board.ledger();
            e.pane(e.key);
            let (_, left) = conversation(&e, e.key).unwrap();
            let said = [cf_ledger::SaidLine { id: 0, who: cf_ledger::Sayer::Person, text: "Hi.".into(), at_ms: None }];
            let copy = cf_ledger::SaidCopy {
                member_id: e.seat,
                harness: "stand",
                conversation: &left,
                lines: Some(&said),
                from_start: true,
                missing: None,
            };
            ledger.said_copy(&copy, NOW).unwrap();
            assert!(e.stop());
            ledger.member_change(e.seat, "stand", Some(model), Some(effort), None, &[]).unwrap();
            assert_eq!(e.start().unwrap(), None);
            let case = format!("{model} at {effort}, keeps: {keeps}");
            let taken_up = (same || !keeps).then_some(left);
            assert_eq!(e.launches().last().unwrap().takes_up, taken_up, "{case}");
            assert_eq!(started_on(&e, e.key), on("stand", model, Some(effort), &[]), "{case}");
            let left_for_its_history = usize::from(taken_up.is_none());
            assert_eq!(earlier(&e).len(), left_for_its_history, "{case}");
            assert_eq!(conversation(&e, e.key).is_none(), taken_up.is_none(), "{case}");
            e.stop();
        }
    }
}

/// A task that continues a finished one takes its conversation up on the model and effort that ran on
/// alone: with others, it begins a new one.
#[tokio::test]
async fn a_continuing_task_begins_anew_on_another_model_than_the_finished_one() {
    let (e, _plain) = worker();
    e.stand.keeps_first_model();
    let ledger = e.rt.board.ledger();
    let done = e.key.task.unwrap();
    e.pane(e.key);
    let (_, kept) = conversation(&e, e.key).unwrap();
    assert!(e.stop());
    ledger.conversation_archive_for_task(done, NOW, false).unwrap();
    ledger.task_set_state(done, TaskState::Finished, NOW).unwrap();

    for (model, effort, takes_up) in [("m-2", "high", None), ("m-1", "low", None), ("m-1", "high", Some(kept.clone()))]
    {
        e.call(change(None, model, effort, &[])).unwrap();
        let next = e.task();
        ledger.task_set_continue_from(next.task.unwrap(), Some(done)).unwrap();
        assert_eq!(e.start().unwrap(), None);
        assert_eq!(e.launches().last().unwrap().takes_up, takes_up, "{model} at {effort}");
        assert_eq!(started_on(&e, next), on("stand", model, Some(effort), &[]));
        assert!(e.stop());
        ledger.task_set_state(next.task.unwrap(), TaskState::Finished, NOW).unwrap();
    }
    assert!(earlier(&e).contains(&("stand".to_owned(), Some(kept), Some(done))), "it stays the finished one's");
}

/// A task begun stays in its conversation, on the model that keeps.
#[tokio::test]
async fn a_task_begun_keeps_its_model_and_its_conversation() {
    let (e, _plain) = worker();
    e.stand.keeps_first_model();
    e.pane(e.key);
    let (_, kept) = conversation(&e, e.key).unwrap();
    e.call(change(None, "m-2", "low", &[])).unwrap();
    assert_eq!(e.rt.board.ledger().switch_of(e.seat).unwrap(), None);
    assert!(e.stop());
    assert_eq!(e.start().unwrap(), None);
    assert_eq!(e.launches().last().unwrap().takes_up, Some(kept));
    assert_eq!(started_on(&e, e.key), on("stand", "m-1", Some("high"), &[]));
    e.stop();
}

/// Grok Build's own model flags among a member's arguments pick its model too: they go with the
/// Switch, and the rest is saved at once.
#[tokio::test]
async fn a_model_picked_in_groks_own_arguments_is_switched_to_as_well() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(cf_harness::Grok)]);
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "grok", None);
    let ledger = rt.board.ledger();
    ledger.conversation_set(chief.id, None, "grok", "g-1", 5).unwrap();
    let call = BoardCall::MemberChange {
        name: "chief".into(),
        new_name: None,
        harness: "grok".into(),
        model: None,
        effort: None,
        read: None,
        args: ["--model", "grok-5", "--verbose"].map(str::to_owned).to_vec(),
    };
    rt.handle(None, Some("p"), None, None, call).unwrap();
    let now = ledger.member(chief.id).unwrap().unwrap();
    assert_eq!((runs(&now), now.args.as_slice()), ((None, None), &["--verbose".to_owned()][..]));
    let switch = ledger.switch_of(chief.id).unwrap().unwrap();
    assert_eq!((switch.model.as_deref(), switch.effort, switch.skip_history), (Some("grok-5"), None, false));
}
