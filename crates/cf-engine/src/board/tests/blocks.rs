//! Member blocks (`QM-02`, `QM-03`): the board's notices of a confirmed usage or credit refusal,
//! timed rests, the person's Switch with a block standing, and the explicit, protected
//! reassignment of held work with its provenance, its instructions and its questions (`QM-14`,
//! `TEAM-7`). Only unread initial assignments are eligible for automatic redistribution.

use super::*;

/// `run`'s member's confirmed usage refusal on `run`'s task, as the host records it: its block.
fn blocked(board: &Board, run: &cf_ledger::StopRun) -> cf_ledger::MemberBlock {
    let evidence = cf_ledger::BlockEvidence {
        kind: cf_ledger::RefusalKind::Usage,
        heading: "Usage limit reached",
        at_ms: 1_000,
        provider_reset_ms: None,
    };
    board.ledger().member_block_record(run.member_id, run.task_id, &evidence).unwrap().0
}

/// The run of `member`'s terminal of `task`, as the host names it.
pub(super) fn run_of(board: &Board, member: i64, task: i64, pane: &str) -> cf_ledger::StopRun {
    cf_ledger::StopRun {
        member_id: member,
        task_id: Some(task),
        pane_id: pane.into(),
        run_gen: 1,
        host_open: board.ledger().host_open(),
    }
}

/// `run`'s member blocked on `run`'s task, its stop proven, and the task's move to `to` staged by
/// `by`, joined to that stop: what the host has done when it commits the move.
pub(super) fn held_and_staged(board: &Board, run: &cf_ledger::StopRun, to: i64, by: Party) -> i64 {
    held_and_staged_as(board, run, to, by, None)
}

/// As [`held_and_staged`], the stage's reply reserved under `op` when one came with it.
fn held_and_staged_as(board: &Board, run: &cf_ledger::StopRun, to: i64, by: Party, op: Option<&str>) -> i64 {
    let ledger = board.ledger();
    blocked(board, run);
    ledger.protect_stop(run).unwrap();
    assert!(ledger.record_stop_proof(run, 1_000).unwrap());
    staged(board, run, to, by, op)
}

/// The move of `run`'s task to `to`, asked by `by`, joined to `run`'s stop.
fn staged(board: &Board, run: &cf_ledger::StopRun, to: i64, by: Party, op: Option<&str>) -> i64 {
    let request = cf_ledger::HandoffRequest {
        task_id: run.task_id.unwrap(),
        from_member: run.member_id,
        to_member: to,
        why: "usage limit",
        asked_by: by,
        run: cf_ledger::HandoffRun::Join(run),
        reservation: op.map(|op| cf_ledger::Reservation {
            caller_scope: "caller",
            op_id: op,
            request_digest: op,
            interrupted_json: "interrupted",
        }),
    };
    board.ledger().pending_handoff_stage(request, None, None, 1_000).unwrap()
}

/// Every task message about `task` written to `to`: each time it was given.
fn briefs(board: &Board, project: &Project, task: i64, to: i64) -> Vec<String> {
    let all = board.ledger().messages_of(project.id).unwrap();
    all.into_iter()
        .filter(|m| m.task_id == Some(task) && m.kind == MessageKind::Task && m.to == Party::Member(to))
        .map(|m| m.body)
        .collect()
}

/// A Switch of `member` to `harness` and `model`, by the person.
fn switched(board: &Board, member: i64, harness: &str, model: Option<&str>) -> Member {
    board
        .member_switch(
            member,
            &Switching {
                to: Runs { harness, model, effort: None, model_name: model, args: &[] },
                from_words: "Pi",
                to_words: harness,
                from_model: None,
                from_effort: None,
                cut: false,
                cut_began_ms: None,
                read_in_cut_turn: None,
                cut_by: text::CutBy::Host,
                skip_history: false,
                active_specs: None,
                had_outgoing_session: false,
            },
        )
        .unwrap()
}

fn usage(detail: &str) -> Cause<'_> {
    Cause::ProviderRefusal { kind: RefusalCause::Usage, detail, said: Some("ZIRCON 429 usage") }
}

/// `QM-03`, `QM-15`: a worker's usage refusal, its block holding the task, is told once to whoever
/// owns the task as a hold no note retries, with no provider words, and once to the person with
/// them; the incident is marked told. A second refusal in the same round tells nobody again.
#[test]
fn a_blocked_workers_held_task_is_told_once_to_its_owner_and_once_with_details_to_the_person() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let ledger = board.ledger();
    let w1 = ledger.member_by_name(project.id, "w1").unwrap().unwrap();
    let task = board.task_new_routed(&lead, &project, "Build", "", MemberRole::Worker, Tier::Standard).unwrap();
    board.inbox(&board.caller(Some("p-w1")).unwrap(), &project).unwrap();
    let block = blocked(&board, &run_of(&board, w1.id, task.id, "p1"));
    assert!(!block.told);

    assert!(board.tell_of(w1.id, Some(task.id), &Trouble::Refused(usage("Fable limit reached"))).unwrap());
    let label = task_label(task.id);
    let to_lead = ledger.unread_for_member(member_of(&lead).id).unwrap();
    assert_eq!(to_lead.len(), 1, "{to_lead:?}");
    let body = &to_lead[0].body;
    assert!(body.starts_with(&format!("{label} is on hold with @w1: @w1 cannot run now and is blocked")), "{body}");
    assert!(body.contains("A note does not retry it.") && body.contains("report it to @chief"), "{body}");
    for leak in ["Fable", "ZIRCON", "429", "cf4 ", "backup"] {
        assert!(!body.contains(leak), "{leak}: {body}");
    }
    let to_person = ledger.unread_for_person(project.id).unwrap();
    assert_eq!(to_person.len(), 1, "{to_person:?}");
    let person = &to_person[0].body;
    assert!(person.contains("(Fable limit reached)") && person.contains("ZIRCON 429 usage"), "{person}");
    assert!(person.contains("cf4 team retry w1"), "{person}");
    assert!(ledger.member_block(w1.id).unwrap().unwrap().told);

    assert!(!board.tell_of(w1.id, Some(task.id), &Trouble::Refused(usage("again"))).unwrap());
    // An explicit retry starts a new task round, not a new block incident.
    board.started_again(w1.id, Some(task.id)).unwrap();
    assert!(!ledger.task(task.id).unwrap().unwrap().told);
    assert!(!board.tell_of(w1.id, Some(task.id), &Trouble::Refused(usage("on retry"))).unwrap());
    assert!(ledger.task(task.id).unwrap().unwrap().told);
    assert_eq!(ledger.unread_for_member(member_of(&lead).id).unwrap().len(), 1, "told once");
    assert_eq!(ledger.unread_for_person(project.id).unwrap().len(), 1, "told once");
}

/// A usage refusal of a task no block holds (a stale callback, or a block the host never
/// recorded) is not taken for a hold: it is the ordinary trouble note, and its words to the person
/// never say a message resumes it.
#[test]
fn a_usage_refusal_no_block_holds_is_the_ordinary_trouble_note_with_no_retry_by_message() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let ledger = board.ledger();
    let w1 = ledger.member_by_name(project.id, "w1").unwrap().unwrap();
    let task = board.task_new_routed(&lead, &project, "Build", "", MemberRole::Worker, Tier::Standard).unwrap();
    board.inbox(&board.caller(Some("p-w1")).unwrap(), &project).unwrap();
    assert!(board.tell_of(w1.id, Some(task.id), &Trouble::Refused(usage("Fable limit reached"))).unwrap());
    let to_lead = ledger.unread_for_member(member_of(&lead).id).unwrap();
    assert_eq!(to_lead.len(), 1);
    assert!(!to_lead[0].body.contains("on hold"), "{}", to_lead[0].body);
    let person = ledger.unread_for_person(project.id).unwrap();
    assert_eq!(person.len(), 1);
    assert!(person[0].body.contains("A message does not retry it"), "{}", person[0].body);
}

/// `ARCH-21`, `QM-02`: a Lead's usage refusal alerts the Chief once for its incident, as a block
/// no message retries, and the person once with the details; a later refusal of the same
/// incident alerts nobody. A rate limit, which is no block, still says a message tries it again.
#[test]
fn a_blocked_leads_alert_is_written_once_for_its_incident() {
    let (board, project, lead) = tiered(&[]);
    let ledger = board.ledger();
    let lead_id = member_of(&lead).id;
    let chief = ledger.chief(project.id).unwrap().unwrap();
    let alert = |cause| board.alert_coordinator(lead_id, Attention::Blocked(cause)).unwrap();
    let evidence = cf_ledger::BlockEvidence {
        kind: cf_ledger::RefusalKind::Usage,
        heading: "Usage limit reached",
        at_ms: 1_000,
        provider_reset_ms: None,
    };
    ledger.member_block_record(lead_id, None, &evidence).unwrap();

    let first = alert(usage("Fable limit reached")).expect("the first alert of the incident");
    let to_chief = ledger.unread_for_member(chief.id).unwrap();
    assert_eq!(to_chief.iter().map(|m| m.id).collect::<Vec<_>>(), [first]);
    assert!(
        to_chief[0].body.starts_with("Lead on hold: @lead1 is blocked and cannot continue."),
        "{}",
        to_chief[0].body
    );
    assert!(!to_chief[0].body.contains("Fable") && !to_chief[0].body.contains("backup"));
    let person = ledger.unread_for_person(project.id).unwrap();
    assert_eq!(person.len(), 1);
    assert!(person[0].body.contains("(Fable limit reached)") && person[0].body.contains("cf4 team retry lead1"));

    assert_eq!(alert(usage("again")), None, "the same incident is told once");
    assert_eq!(ledger.unread_for_member(chief.id).unwrap().len(), 1);
    assert_eq!(ledger.unread_for_person(project.id).unwrap().len(), 1);

    let rate = Cause::ProviderRefusal { kind: RefusalCause::Rate, detail: "temporary rate limit", said: None };
    assert!(alert(rate).is_some(), "a rate limit is no block's incident");
    let to_chief = ledger.unread_for_member(chief.id).unwrap();
    assert!(to_chief[1].body.contains("a new message to @lead1 tries it again once."), "{}", to_chief[1].body);
    assert_eq!(ledger.unread_for_person(project.id).unwrap().len(), 1, "a rate limit has no copy for the person");
}

/// `QM-09`, `TEAM-8`: the person's Switch of a blocked standing seat keeps its block (only an
/// authorized attempt that succeeds ends it) and withdraws its scheduled retry; it still writes
/// the hand-over. A timed rest was for what it ran on: the same runs rest on, other runs do not,
/// and what waited in line for the member goes to it then (`A11-06`).
#[test]
fn the_persons_switch_keeps_a_block_ends_a_rest_and_gives_what_waited() {
    let (board, project, _lead) = tiered(&[]);
    let ledger = board.ledger();
    let chief = Caller::Member(ledger.chief(project.id).unwrap().unwrap());
    let lead2 =
        board.member_add(&Caller::Person, &project, "lead2", MemberRole::Lead, "pi", None, &[], "p-l2").unwrap();
    board.record_cooldown(lead2.id, 99_000, "its model is unavailable or has been moved").unwrap();
    let feature =
        board.task_new_routed_with_needs(&chief, &project, "F1", "", MemberRole::Lead, None, &[], None).unwrap();
    assert_eq!(feature.state, TaskState::Lined, "lead1 is busy and lead2 rests");
    switched(&board, lead2.id, "pi", None);
    assert!(board.active_cooldown(lead2.id).unwrap().is_some(), "the same runs rest on");
    assert_eq!(board.reread(feature.id).unwrap().state, TaskState::Lined);
    switched(&board, lead2.id, "pi", Some("other-model"));
    assert!(board.active_cooldown(lead2.id).unwrap().is_none());
    assert_eq!(holder(&board, &board.reread(feature.id).unwrap()).as_deref(), Some("lead2"));

    let evidence = cf_ledger::BlockEvidence {
        kind: cf_ledger::RefusalKind::Credit,
        heading: "Out of credit",
        at_ms: 1_000,
        provider_reset_ms: Some(50_000),
    };
    let (block, _) = ledger.member_block_record(lead2.id, None, &evidence).unwrap();
    ledger.member_retry_schedule(block.key(), cf_ledger::RetryWhen::ProviderReset).unwrap();
    assert!(ledger.member_block(lead2.id).unwrap().unwrap().scheduled.is_some());
    let after = switched(&board, lead2.id, "codex", Some("gpt-5"));
    assert_eq!((after.harness.as_str(), after.model.as_deref()), ("codex", Some("gpt-5")));
    let kept = ledger.member_block(lead2.id).unwrap().expect("the block stays through a Switch");
    assert_eq!((kept.incident, kept.scheduled), (block.incident, None), "its schedule is withdrawn");
    assert_ne!(kept.version, block.version, "keys read before are stale");
    let handover = ledger.unread_for_member(lead2.id).unwrap();
    let handover = handover.iter().rev().find(|m| m.kind == MessageKind::Handover).expect("a hand-over");
    assert!(handover.body.contains("The user switched lead @lead2 from Pi to you, codex."), "{}", handover.body);
    assert!(!handover.body.contains("backup"), "{}", handover.body);
}

/// `wake_retried_seat` wakes a standing seat only while its block's authorized attempt is under
/// way, once, and never beside unread work: neither a block alone nor no block wakes it.
#[test]
fn a_retried_seat_is_woken_only_by_its_blocks_attempt() {
    let (board, project, _) = tiered(&[]);
    let ledger = board.ledger();
    let chief = ledger.chief(project.id).unwrap().unwrap();
    board.inbox(&Caller::Member(chief.clone()), &project).unwrap();
    assert!(!board.wake_retried_seat(&chief).unwrap(), "no block");
    let evidence = cf_ledger::BlockEvidence {
        kind: cf_ledger::RefusalKind::Usage,
        heading: "Usage limit reached",
        at_ms: 1_000,
        provider_reset_ms: None,
    };
    let (block, _) = ledger.member_block_record(chief.id, None, &evidence).unwrap();
    assert!(!board.wake_retried_seat(&chief).unwrap(), "a block with no attempt");
    ledger.member_retry_claim(block.key(), cf_ledger::RetryTrigger::Manual, 2_000).unwrap();
    assert!(board.wake_retried_seat(&chief).unwrap());
    let woken = ledger.unread_for_member(chief.id).unwrap();
    assert_eq!(woken.len(), 1);
    assert_eq!(woken[0].kind, MessageKind::Nudge);
    assert!(!board.wake_retried_seat(&chief).unwrap(), "not beside unread work");
}

#[test]
fn a_retried_lead_gets_one_nudge_for_an_open_feature_unless_paused() {
    for state in [TaskState::Queued, TaskState::Waiting, TaskState::Working] {
        let (board, project, lead) = tiered(&[]);
        let member = member_of(&lead);
        let ledger = board.ledger();
        let task = board.held_task(member).unwrap().unwrap().id;
        ledger.task_set_state(task, state, 1_000).unwrap();
        let block = blocked(&board, &run_of(&board, member.id, task, "lead"));
        ledger.member_retry_claim(block.key(), cf_ledger::RetryTrigger::Manual, 2_000).unwrap();
        let spec = pause_task(ledger, project.id, task);
        assert!(!board.wake_retried_seat(member).unwrap());
        assert!(ledger.unread_for_member(member.id).unwrap().is_empty());

        ledger.spec_set_status(project.id, spec, cf_proto::NativeSpecStatus::Active, 3_000).unwrap();
        assert!(board.wake_retried_seat(member).unwrap(), "{state:?}");
        assert!(!board.wake_retried_seat(member).unwrap());
        let messages = board.inbox(&lead, &project).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!((messages[0].kind, messages[0].task_id), (MessageKind::Nudge, Some(task)));
        assert_eq!(ledger.task(task).unwrap().unwrap().state, state);
    }
}

/// `QM-14`, `TEAM-7`: a blocked worker's held task, moved by its owner to a free worker once the
/// hold's stop is proven: given at once with the move's re-brief (every note, the note that sent
/// it back and each question with its answer, once each); what the held member had not read is
/// read; its record kept in the task's history; the provenance written once in the same change;
/// the held member stays blocked with nothing given to it. A question it asked and that waits is
/// answered to the member that holds the task now.
#[test]
fn a_held_task_moved_by_its_owner_carries_its_history_and_leaves_its_member_blocked() {
    let (board, project, lead) =
        tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi"), ("w2", MemberRole::Worker, Tier::Complex, "pi")]);
    let ledger = board.ledger();
    let id = |name: &str| ledger.member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, w2) = (id("w1"), id("w2"));
    let in_w1 = board.caller(Some("p-w1")).unwrap();
    let task =
        board.task_new_routed(&lead, &project, "Build", "Write it.", MemberRole::Worker, Tier::Standard).unwrap();
    board.inbox(&in_w1, &project).unwrap();
    let asked = board.ask(&in_w1, Some(task.id), "Which file?").unwrap();
    board.answer(&lead, &project, asked.id, "a.txt").unwrap();
    board.inbox(&in_w1, &project).unwrap();
    board.task_finish(&in_w1, Some(task.id), "wrote it").unwrap();
    board.rework(&lead, &project, task.id, "Lowercase.").unwrap();
    board.inbox(&in_w1, &project).unwrap();
    let waits = board.ask(&in_w1, Some(task.id), "Tabs?").unwrap();
    board.say_about(&lead, &project, "w1", "Use tabs.", Some(task.id)).unwrap();
    let by = Party::Member(member_of(&lead).id);
    let run = run_of(&board, w1, task.id, "p1");
    let stage = held_and_staged(&board, &run, w2, by);

    let (moved, said) = board.move_held_task(&lead, &project, &run, w2, stage, None).unwrap();
    assert_eq!((moved.state, moved.assignee, moved.route), (TaskState::Queued, Some(w2), None));
    assert_eq!(said, None);
    let label = task_label(task.id);
    let mut brief = format!("Moved to you from @w1 — same task, same coordinator.\n\n{label}: Build\n\nWrite it.");
    brief.push_str("\n\nSince it was given to @w1, it was told, the latest last:");
    brief.push_str(&format!("\n- {label} needs more work: Lowercase.\n- @lead1 wrote: Use tabs."));
    brief.push_str("\n\n@w1 began this task and could not go on: look in the project's folder for changes it made, keep what is right, and go on from there.");
    brief.push_str(&format!("\n\n@w1 asked {}: \"Which file?\"; it was answered: a.txt", message_label(asked.id)));
    brief.push_str(&format!(
        "\n\n@w1 asked {}, which waits for its answer: \"Tabs?\". Its answer comes to you.",
        message_label(waits.id)
    ));
    assert_eq!(briefs(&board, &project, task.id, w2), vec![brief]);
    assert!(ledger.unread_for_member(w1).unwrap().is_empty(), "nothing of it is w1's to read");
    let record = ledger.task_messages(task.id).unwrap();
    let record = record.iter().rev().find(|m| m.from == Party::Board && m.to == Party::Member(w1)).unwrap();
    assert_eq!(
        record.body,
        format!("{label} is moved from @w1 to @w2, as @lead1 asked: it was on hold on @w1. It finishes there.")
    );
    assert!(record.read_at_ms.is_some());
    let provenance = ledger.refusal_provenance_of_task(task.id).unwrap();
    assert_eq!(provenance.len(), 1, "{provenance:?}");
    assert_eq!((provenance[0].member_id, provenance[0].to_member_id, provenance[0].by), (w1, Some(w2), by));
    let still = ledger.member_block(w1).unwrap().expect("w1 stays blocked");
    assert!(still.tasks.is_empty() && still.task_id.is_none(), "{still:?}");
    assert!(ledger.pending_handoff_get(task.id).unwrap().is_none());
    let lined = board.task_new_routed(&lead, &project, "Next", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_ne!(lined.assignee, Some(w1), "a blocked member is given nothing");

    let answer = board.answer(&lead, &project, waits.id, "Yes").unwrap();
    assert_eq!((answer.to, answer.read_at_ms), (Party::Member(w2), None));
    assert!(answer.body.contains(&format!("which @w1 asked on {label} before it moved to you")), "{}", answer.body);
}

/// `QM-14`: the named member busy (or unavailable), the held task waits in its line, for it alone,
/// and the reply reserved with the stage is the task as recorded. The owner's line is written to a
/// member coordinator that did not ask; the person, asking, is written nothing.
#[test]
fn a_held_task_moved_to_a_busy_worker_waits_in_its_line_and_tells_its_owner() {
    let (board, project, lead) =
        tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi"), ("w2", MemberRole::Worker, Tier::Complex, "pi")]);
    let ledger = board.ledger();
    let id = |name: &str| ledger.member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, w2) = (id("w1"), id("w2"));
    let task = board.task_new_given(&lead, &project, "Build", "", "w1").unwrap();
    board.inbox(&board.caller(Some("p-w1")).unwrap(), &project).unwrap();
    let busy = board.task_new_given(&lead, &project, "Busy", "", "w2").unwrap();
    assert_eq!(busy.state, TaskState::Queued);
    let run = run_of(&board, w1, task.id, "p1");
    let stage = held_and_staged_as(&board, &run, w2, Party::Person, Some("op-1"));
    let reply = |task: &Task| Ok(format!("{:?} on {:?}", task.state, task.assignee));
    let (moved, said) = board.move_held_task(&Caller::Person, &project, &run, w2, stage, Some(&reply)).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(w2)));
    assert_eq!(said, Some(format!("Lined on Some({w2})")));
    assert!(briefs(&board, &project, task.id, w2).is_empty());
    let label = task_label(task.id);
    let told = ledger.unread_for_member(member_of(&lead).id).unwrap();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(
        told[0].body,
        format!(
            "{label} is moved from @w1 to @w2, as the user asked: it was on hold on @w1. It waits in @w2's line, and \
             finishes there."
        )
    );
    assert!(ledger.unread_for_person(project.id).unwrap().is_empty());

    // Once w2's slot frees, its line gives it to w2, with the same re-brief.
    let in_w2 = board.caller(Some("p-w2")).unwrap();
    board.inbox(&in_w2, &project).unwrap();
    board.task_finish(&in_w2, Some(busy.id), "done").unwrap();
    board.accepted(board.may_accept(&lead, &project, busy.id).unwrap().id).unwrap();
    let now = board.reread(task.id).unwrap();
    assert_eq!((now.state, now.assignee), (TaskState::Queued, Some(w2)));
    let given = briefs(&board, &project, task.id, w2);
    assert_eq!(given.len(), 1);
    assert!(given[0].starts_with("Moved to you from @w1 — same task, same coordinator."), "{}", given[0]);
}

/// `QM-A33`, `QM-11`: nothing moves on a stop that is not proven: the move is refused and
/// recorded as blocked, the stage frozen and the task still held by its member. A stale or
/// superseded request, the wrong run, or a target the stage did not name is refused with nothing
/// written.
#[test]
fn a_held_move_without_a_proven_stop_or_as_it_no_longer_stands_writes_nothing() {
    let (board, project, lead) = tiered(&[
        ("w1", MemberRole::Worker, Tier::Standard, "pi"),
        ("w2", MemberRole::Worker, Tier::Complex, "pi"),
        ("w3", MemberRole::Worker, Tier::Light, "pi"),
    ]);
    let ledger = board.ledger();
    let id = |name: &str| ledger.member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, w2, w3) = (id("w1"), id("w2"), id("w3"));
    let task = board.task_new_given(&lead, &project, "Build", "", "w1").unwrap();
    board.inbox(&board.caller(Some("p-w1")).unwrap(), &project).unwrap();
    let by = Party::Member(member_of(&lead).id);
    let run = run_of(&board, w1, task.id, "p1");
    blocked(&board, &run);
    ledger.protect_stop(&run).unwrap();
    let stage = staged(&board, &run, w2, by, None);
    let written = || ledger.messages_of(project.id).unwrap().len();
    let before = written();

    let Err(BoardError::Refused(why)) = board.move_held_task(&lead, &project, &run, w2, stage, None) else {
        panic!("moved on an unproven stop")
    };
    assert!(why.contains("did not confirm its stop"), "{why}");
    for (to, stage, run) in
        [(w3, stage, &run), (w2, stage + 1, &run), (w2, stage, &run_of(&board, w1, task.id, "other"))]
    {
        let Err(BoardError::Refused(why)) = board.move_held_task(&lead, &project, run, to, stage, None) else {
            panic!("a request that no longer stands was taken")
        };
        assert!(why.contains("no longer the one asked for"), "{why}");
    }
    assert_eq!(written(), before);

    board.block_held_move(&lead, &project, &run, w2, stage, None).unwrap();
    let frozen = ledger.pending_handoff_get(task.id).unwrap().unwrap();
    assert!(frozen.blocked && frozen.stage_id == stage);
    let now = board.reread(task.id).unwrap();
    assert_eq!(now.assignee, Some(w1));
    assert!(ledger.member_block(w1).unwrap().unwrap().tasks.iter().any(|held| held.task_id == task.id));
    assert!(ledger.refusal_provenance_of_task(task.id).unwrap().is_empty());
    assert_eq!(written(), before, "no note, no delivery");
}

/// `QM-05`, `QM-14`: across moves, each re-brief is made from the task's own history: a member
/// given its task back from another's line is told it is given back, and of its own changes as its
/// own; a later move carries every decision once, and no earlier brief within it. The line gives
/// the same brief, and the task's history is kept as it was written.
#[test]
fn a_task_given_back_from_the_line_to_the_member_it_was_moved_from_is_told_it_is_given_back() {
    let (board, project, lead) = tiered(&[
        ("w1", MemberRole::Worker, Tier::Standard, "pi"),
        ("w2", MemberRole::Worker, Tier::Complex, "pi"),
        ("w3", MemberRole::Worker, Tier::Light, "pi"),
    ]);
    let ledger = board.ledger();
    let id = |name: &str| ledger.member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, w2, w3) = (id("w1"), id("w2"), id("w3"));
    let by = Party::Member(member_of(&lead).id);
    let in_w1 = board.caller(Some("p-w1")).unwrap();
    let task = board.task_new_given(&lead, &project, "Build", "Write it.", "w1").unwrap();
    board.inbox(&in_w1, &project).unwrap();
    let asked = board.ask(&in_w1, Some(task.id), "Which file?").unwrap();
    board.answer(&lead, &project, asked.id, "a.txt").unwrap();
    board.inbox(&in_w1, &project).unwrap();
    board.say_about(&lead, &project, "w1", "Use tabs.", Some(task.id)).unwrap();
    board.inbox(&in_w1, &project).unwrap();
    board.task_finish(&in_w1, Some(task.id), "wrote it").unwrap();
    board.rework(&lead, &project, task.id, "Lowercase.").unwrap();
    board.inbox(&in_w1, &project).unwrap();
    let busy = board.task_new_given(&lead, &project, "Busy", "", "w2").unwrap();
    assert_eq!(busy.state, TaskState::Queued);
    let first = run_of(&board, w1, task.id, "p1");
    let stage = held_and_staged(&board, &first, w2, by);
    let (moved, _) = board.move_held_task(&lead, &project, &first, w2, stage, None).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(w2)));
    let written = || -> Vec<(i64, Party, Party, MessageKind, String)> {
        let all = ledger.messages_of(project.id).unwrap();
        all.into_iter().map(|m| (m.id, m.from, m.to, m.kind, m.body)).collect()
    };
    let history = written();

    // w1 recovers (its block's attempt succeeds) and is given the task back from w2's line.
    let block = ledger.member_block(w1).unwrap().unwrap();
    let attempt = ledger.member_retry_claim(block.key(), cf_ledger::RetryTrigger::VerifyAccess, 2_000).unwrap();
    ledger.member_block_recovered(&attempt).unwrap();
    let (lined, member) = board.may_assign(&lead, &project, task.id, "w1").unwrap();
    let back = board.assigned(&lead, &lined, &member).unwrap();
    assert_eq!((back.state, back.assignee), (TaskState::Queued, Some(w1)));
    let label = task_label(task.id);
    let mut brief = format!("Given back to you — same task, same coordinator.\n\n{label}: Build\n\nWrite it.");
    brief.push_str("\n\nSince it was given to @w1, it was told, the latest last:\n- @lead1 wrote: Use tabs.");
    brief.push_str(&format!("\n- {label} needs more work: Lowercase."));
    brief.push_str("\n\nYou began this task and could not go on: look in the project's folder for changes you made, keep what is right, and go on from there.");
    brief.push_str(&format!("\n\n@w1 asked {}: \"Which file?\"; it was answered: a.txt", message_label(asked.id)));
    let given = briefs(&board, &project, task.id, w1);
    assert_eq!(given.len(), 3, "its brief, the note that sent it back, and the move's re-brief: {given:?}");
    assert_eq!(given[2], brief);
    assert_eq!(board.given_body(&back).unwrap(), brief, "the line gives the same brief");
    assert!(briefs(&board, &project, task.id, w2).is_empty());
    assert_eq!(written()[..history.len()], history[..], "the task's history is kept as it was written");

    // Blocked on it again and moved to w3, free: the task once, each decision once.
    board.inbox(&in_w1, &project).unwrap();
    let second = run_of(&board, w1, task.id, "p2");
    let stage = held_and_staged(&board, &second, w3, by);
    let (moved, _) = board.move_held_task(&lead, &project, &second, w3, stage, None).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Queued, Some(w3)));
    let brief = &briefs(&board, &project, task.id, w3)[0];
    assert!(brief.starts_with(&format!("Moved to you from @w1 — same task, same coordinator.\n\n{label}: Build")));
    for once in [format!("{label}: Build"), "Moved to you from".into(), "Use tabs.".into(), "Lowercase.".into()] {
        assert_eq!(brief.matches(&once).count(), 1, "{once}: {brief}");
    }
    assert_eq!(ledger.refusal_provenance_of_task(task.id).unwrap().len(), 2, "one provenance for each move");
}

fn pause_task(ledger: &Ledger, project_id: i64, task: i64) -> i64 {
    let spec = ledger
        .spec_create(&cf_ledger::NewProjectSpec {
            project_id,
            slug: "s",
            title: "S",
            status: cf_proto::NativeSpecStatus::Active,
            priority: cf_proto::NativeSpecPriority::High,
            objective: "",
            body_md: "",
            milestones_json: "[]",
            criteria: &[],
            now_ms: 1_000,
        })
        .unwrap();
    ledger.spec_link_task(project_id, spec.id, task).unwrap();
    ledger.spec_set_status(project_id, spec.id, cf_proto::NativeSpecStatus::Paused, 1_000).unwrap();
    spec.id
}

/// A paused spec holds a moved task in its new member's line: it is given only once the spec is
/// resumed, never by the move itself.
#[test]
fn a_held_task_of_a_paused_spec_is_moved_into_its_new_members_line_and_not_given() {
    let (board, project, lead) =
        tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi"), ("w2", MemberRole::Worker, Tier::Complex, "pi")]);
    let ledger = board.ledger();
    let id = |name: &str| ledger.member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, w2) = (id("w1"), id("w2"));
    let task = board.task_new_given(&lead, &project, "Build", "", "w1").unwrap();
    board.inbox(&board.caller(Some("p-w1")).unwrap(), &project).unwrap();
    pause_task(ledger, project.id, task.id);
    let run = run_of(&board, w1, task.id, "p1");
    let stage = held_and_staged(&board, &run, w2, Party::Member(member_of(&lead).id));
    let (moved, _) = board.move_held_task(&lead, &project, &run, w2, stage, None).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(w2)));
    assert!(briefs(&board, &project, task.id, w2).is_empty());
}

#[test]
fn quota_follows_same_role_through_light_and_hiring_another_harness_restores_the_original_tier() {
    use MemberRole::{Reviewer, Worker};
    use Tier::{Complex, Critical, Light, Standard};
    let (board, project, lead) = tiered(&[
        ("a", Worker, Critical, "codex"),
        ("b", Worker, Critical, "codex"),
        ("c", Worker, Critical, "codex"),
        ("complex", Worker, Complex, "pi"),
        ("std", Worker, Standard, "pi"),
        ("light", Worker, Light, "pi"),
        ("review", Reviewer, Critical, "claude"),
    ]);
    let l = board.ledger();
    let give = |title| board.task_new_routed(&lead, &project, title, "", Worker, Critical).unwrap();
    let refuse = |name| {
        let id = l.member_by_name(project.id, name).unwrap().unwrap().id;
        l.member_block_record(
            id,
            None,
            &cf_ledger::BlockEvidence {
                kind: cf_ledger::RefusalKind::Usage,
                heading: "Usage limit reached",
                at_ms: 1000,
                provider_reset_ms: None,
            },
        )
        .unwrap();
    };
    refuse("a");
    refuse("b");
    let started = give("Existing work");
    assert_eq!(holder(&board, &started).as_deref(), Some("c"));
    board.inbox(&board.caller(Some("p-c")).unwrap(), &project).unwrap();
    let waiting = give("Waiting");
    assert_eq!(waiting.state, TaskState::Lined);
    let run = run_of(&board, started.assignee.unwrap(), started.id, "p");
    l.protect_stop(&run).unwrap();
    blocked(&board, &run);
    l.record_stop_proof(&run, 1100).unwrap();
    board.give_project_in_line(project.id).unwrap();
    let read = |id| l.task(id).unwrap().unwrap();
    assert_eq!(holder(&board, &read(started.id)).as_deref(), Some("c"));
    assert_eq!(holder(&board, &read(waiting.id)).as_deref(), Some("complex"));
    let standard = give("Next job");
    assert_eq!(holder(&board, &standard).as_deref(), Some("std"));
    let light = give("Smaller job");
    assert_eq!(holder(&board, &light).as_deref(), Some("light"));
    assert_eq!(light.route.unwrap().asked, Some(Critical));
    let last = give("Wait until someone joins");
    assert_eq!(last.state, TaskState::Lined);
    board
        .member_add_tiered(&Caller::Person, &project, "new", Worker, Some(Critical), "claude", None, &[], "p-new")
        .unwrap();
    assert_eq!(holder(&board, &read(last.id)).as_deref(), Some("new"));
    assert_eq!(read(last.id).route.unwrap().tier, Some(Critical));
    assert_eq!(holder(&board, &read(started.id)).as_deref(), Some("c"));
}

#[test]
fn an_unread_worker_or_lead_moves_only_after_the_original_stop_is_proven() {
    for role in [MemberRole::Worker, MemberRole::Lead] {
        let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1000)));
        let p = started(&board, "/work/auto", None, "p-chief");
        for name in ["one", "two"] {
            board.member_add(&Caller::Person, &p, name, role, "pi", None, &[], &format!("p-{name}")).unwrap();
        }
        let chief = board.caller(Some("p-chief")).unwrap();
        let task = board.task_new_routed_with_needs(&chief, &p, "Build", "Read this", role, None, &[], None).unwrap();
        let l = board.ledger();
        let id = task.assignee.unwrap();
        let mut run = run_of(&board, id, task.id, "original");
        if role == MemberRole::Lead {
            run.task_id = None;
        }
        l.protect_stop(&run).unwrap();
        l.member_block_record(
            id,
            Some(task.id),
            &cf_ledger::BlockEvidence {
                kind: cf_ledger::RefusalKind::Usage,
                heading: "Usage limit reached",
                at_ms: 1000,
                provider_reset_ms: None,
            },
        )
        .unwrap();
        board.give_project_in_line(p.id).unwrap();
        assert_eq!(l.task(task.id).unwrap().unwrap().assignee, Some(id));
        l.record_stop_proof(&run, 1100).unwrap();
        board.give_project_in_line(p.id).unwrap();
        let next = l.task(task.id).unwrap().unwrap();
        assert_eq!(holder(&board, &next).as_deref(), Some("two"));
        assert!(l.member_block(id).unwrap().unwrap().task_id.is_none());
        assert!(l.unread_for_member(id).unwrap().is_empty());
        assert_eq!(l.task_instructions(task.id).unwrap().len(), 1);
        assert!(l.unread_for_member(next.assignee.unwrap()).unwrap().iter().any(|m| m.body.contains("Read this")));
    }
}

#[test]
fn automatic_recovery_is_an_owner_policy_and_can_disable_downgrades() {
    let (board, p, lead) =
        tiered(&[("a", MemberRole::Worker, Tier::Standard, "pi"), ("b", MemberRole::Worker, Tier::Light, "pi")]);
    let l = board.ledger();
    assert!(board.project_auto_quota_recovery(&lead, &p, false).is_err());
    board.project_auto_quota_recovery(&Caller::Person, &p, false).unwrap();
    let a = l.member_by_name(p.id, "a").unwrap().unwrap();
    l.member_block_record(
        a.id,
        None,
        &cf_ledger::BlockEvidence {
            kind: cf_ledger::RefusalKind::Usage,
            heading: "Usage limit reached",
            at_ms: 1000,
            provider_reset_ms: None,
        },
    )
    .unwrap();
    let task = board.task_new_routed(&lead, &p, "Build", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!(task.state, TaskState::Lined);
    board.project_auto_quota_recovery(&Caller::Person, &p, true).unwrap();
    assert_eq!(holder(&board, &l.task(task.id).unwrap().unwrap()).as_deref(), Some("b"));
}
