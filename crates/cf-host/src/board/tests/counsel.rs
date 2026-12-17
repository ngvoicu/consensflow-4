//! Counsel observability: sibling Counsel hidden on the board view, `Screen` for the
//! person alone with an ended pane kept readable, and no sibling quote in History.

use super::*;

fn names(view: &cf_proto::board::BoardView) -> Vec<String> {
    view.members.iter().map(|m| m.name.clone()).collect()
}

#[tokio::test]
async fn board_view_for_counsel_hides_sibling_counsel_but_not_itself_or_chief() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let counsel1 = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None, None);
    let _counsel2 = member_on(&rt, &p, "counsel2", MemberRole::Counsel, "mock", None, None);

    let for_c1 = names(&rt.view(&p, &Caller::Member(counsel1.clone())).unwrap());
    assert!(for_c1.contains(&"counsel1".to_owned()), "{for_c1:?}");
    assert!(for_c1.contains(&"chief".to_owned()), "{for_c1:?}");
    assert!(!for_c1.contains(&"counsel2".to_owned()), "{for_c1:?}");

    let for_chief = names(&rt.view(&p, &Caller::Member(chief.clone())).unwrap());
    assert!(for_chief.contains(&"counsel1".to_owned()) && for_chief.contains(&"counsel2".to_owned()), "{for_chief:?}");

    let for_person = names(&rt.view(&p, &Caller::Person).unwrap());
    assert!(
        for_person.contains(&"counsel1".to_owned()) && for_person.contains(&"counsel2".to_owned()),
        "{for_person:?}"
    );
}

#[cfg(unix)]
fn ended_pane_with(rt: &BoardRuntime, tmp: &Path, secret: &str) -> String {
    let mut cfg = PaneConfig::new("/bin/sh", tmp.to_string_lossy().into_owned());
    cfg.args = vec!["-c".to_owned(), format!("printf 'hello-screen\\npassword: {secret}\\n'; sleep 30")];
    cfg.inherit = Some(Vec::new());
    let pane_id = rt.panes.spawn(cfg).unwrap();
    for _ in 0..100 {
        let ready = rt
            .panes
            .get(&pane_id)
            .is_some_and(|pane| String::from_utf8_lossy(&pane.replay_since(None).bytes).contains(secret));
        if ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    pane_id
}

#[cfg(unix)]
#[tokio::test]
async fn screen_is_person_only_and_reads_ended_panes_unmasked() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let counsel1 = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None, None);
    let _counsel2 = member_on(&rt, &p, "counsel2", MemberRole::Counsel, "mock", None, None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    rt.board.ledger().run_grant_issue("rg-counsel1", counsel1.id, None, 1, NOW).unwrap();
    rt.board.ledger().run_grant_issue("rg-w1", w1.id, None, 1, NOW).unwrap();

    // Counsel (on the Chief and on a sibling Counsel) and a regular member are refused.
    for (pass, target) in [("rg-counsel1", "chief"), ("rg-counsel1", "counsel2"), ("rg-w1", "chief")] {
        let err = rt
            .handle(Some(pass), Some("p"), None, None, BoardCall::Screen { member: target.into(), task_id: None })
            .unwrap_err();
        let BoardError::NotAllowed(why) = &err else {
            panic!("expected NotAllowed for {pass} on {target}, got {err:?}");
        };
        assert!(why.contains("only the user"), "{why}");
        assert!(why.contains("from inside a team member's terminal"), "{why}");
        assert!(!why.contains("Counsel"), "{why}");
    }

    // The person reads an ended pane of a standing member, unmasked.
    let chief_pane = ended_pane_with(&rt, tmp.path(), "hunter2-chief");
    rt.slots().insert(
        PaneKey::own(chief.id),
        TerminalSlot { live: None, ended_pane: Some(chief_pane), ..Default::default() },
    );
    let BoardReply::Screen { text, .. } =
        rt.handle(None, Some("p"), None, None, BoardCall::Screen { member: "chief".into(), task_id: None }).unwrap()
    else {
        panic!("expected Screen reply");
    };
    assert!(text.contains("hello-screen"), "{text:?}");
    assert!(text.contains("hunter2-chief"), "unmasked text must be preserved: {text:?}");
    assert!(text.ends_with('\n'), "{text:?}");

    // And of a task-taking worker with no task named: its task terminal's ended pane.
    let worker_key = routed_task_on(&rt, &p, &w1);
    let worker_pane = ended_pane_with(&rt, tmp.path(), "hunter2-worker");
    rt.slots().insert(worker_key, TerminalSlot { live: None, ended_pane: Some(worker_pane), ..Default::default() });
    let BoardReply::Screen { text, .. } =
        rt.handle(None, Some("p"), None, None, BoardCall::Screen { member: "w1".into(), task_id: None }).unwrap()
    else {
        panic!("expected Screen reply");
    };
    assert!(text.contains("hunter2-worker"), "unmasked text must be preserved: {text:?}");
    rt.panes.kill_all();
}

#[cfg(unix)]
#[tokio::test]
async fn screen_skips_a_removed_worker_pane_only_when_no_task_is_named() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    // An upgraded board can still have two open tasks on one worker (A2-01).
    let first = routed_task_on(&rt, &p, &worker);
    let second = routed_task_on(&rt, &p, &worker);

    // Keep each last screen through the normal exit path. Give the shell its line only
    // after subscribing, so even a fast exit is observed.
    for (key, marker) in [(first, "first-task"), (second, "second-task")] {
        let mut cfg = PaneConfig::new("/bin/sh", p.dir.clone()).with_env(rt.env());
        cfg.args = vec!["-c".into(), format!("read -r line; echo {marker}")];
        cfg.inherit = Some(Vec::new());
        let id = rt.panes.spawn(cfg).unwrap();
        let pane = rt.panes.get(&id).unwrap();
        let live = dummy_live_pane(&id, "rg-test", Telling::new(Way::File, 0, 0));
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        let mut events = pane.subscribe_lifecycle();
        pane.write_input(b"\n").unwrap();
        let exited = async { while !matches!(events.recv().await.unwrap(), PaneLifecycleEvent::Exited { .. }) {} };
        tokio::time::timeout(Duration::from_secs(30), exited).await.unwrap();
        rt.pane_ended(key, &id);
    }

    // Neither retained pane belongs to the other worker.
    member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None, None);
    let other = BoardCall::Screen { member: "w2".into(), task_id: None };
    assert!(matches!(
        rt.handle(None, Some("p"), None, None, other),
        Err(BoardError::Refused(why)) if why == "w2 has no terminal running"
    ));

    let screen = |task: Option<i64>| {
        let task_id = task.map(cf_proto::board::task_label);
        let call = BoardCall::Screen { member: "w1".into(), task_id: task_id.clone() };
        rt.handle(None, Some("p"), None, None, call).map(|reply| {
            let BoardReply::Screen { member, task, text } = reply else { panic!("expected Screen") };
            assert_eq!(member, "w1");
            assert_eq!(task, task_id);
            text
        })
    };
    let close = |key| {
        let id = rt.slots()[&key].ended_pane.clone().unwrap();
        assert!(rt.panes.kill(&id)); // PaneKill removes the handle but leaves the slot.
        assert_eq!(rt.slots()[&key].ended_pane.as_ref(), Some(&id));
    };
    let refused = |task| {
        assert!(matches!(screen(task), Err(BoardError::Refused(why)) if why == "w1's terminal is no longer running"));
    };

    assert!(screen(None).unwrap().contains("first-task"));
    assert!(screen(second.task).unwrap().contains("second-task"));
    close(first);
    refused(first.task);
    assert!(screen(None).unwrap().contains("second-task"));

    // With no open tasks the same rule applies to the remaining slots.
    for key in [first, second] {
        rt.board.ledger().task_set_state(key.task.unwrap(), cf_proto::TaskState::Finished, NOW).unwrap();
    }
    assert!(screen(None).unwrap().contains("second-task"));
    close(second);
    refused(None);
}

#[tokio::test]
async fn counsel_history_of_chief_holds_no_sibling_quote_after_a_chief_switch() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let counsel1 = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None, None);
    let counsel2 = member_on(&rt, &p, "counsel2", MemberRole::Counsel, "mock", None, None);
    rt.board.ledger().run_grant_issue("rg-counsel2", counsel2.id, None, 1, NOW).unwrap();

    let secret = "Secret counsel idea for chief history";
    let draft = rt.board.say(&Caller::Member(counsel1.clone()), &p, "chief", secret).unwrap();
    let approved = rt.board.message_approve(&Caller::Person, &p, draft.id, None, None).unwrap();
    let read = rt.board.inbox(&Caller::Member(chief.clone()), &p).unwrap();
    assert!(read.iter().any(|m| m.id == approved.id), "{read:?}");
    rt.board
        .member_switch(
            chief.id,
            &cf_engine::Switching {
                to: cf_engine::Runs { harness: "mock", model: None, effort: None, model_name: None, args: &[] },
                from_words: "mock",
                to_words: "mock",
                from_model: None,
                from_effort: None,
                cut: true,
                cut_began_ms: Some(NOW),
                read_in_cut_turn: Some(approved.id),
                cut_by: text::CutBy::Switch,
                cause: &cf_engine::SwitchCause::Person,
                exchange_with: None,
                skip_history: false,
                active_specs: None,
                had_outgoing_session: false,
            },
        )
        .unwrap();

    let BoardReply::History { text, items, .. } = rt
        .handle(
            Some("rg-counsel2"),
            Some("p"),
            None,
            None,
            BoardCall::History {
                message_id: None,
                of: Some("chief".into()),
                page: None,
                find: None,
                tools: false,
                before: None,
                limit: Some(100),
                participant: None,
                dialogue: false,
            },
        )
        .unwrap()
    else {
        panic!("expected History reply");
    };
    let items_text = items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>().join("\n");
    for haystack in [&text, &items_text] {
        assert!(!haystack.contains("counsel1"), "{haystack}");
        assert!(!haystack.contains(secret), "{haystack}");
        assert!(!haystack.contains("Secret counsel idea"), "{haystack}");
    }
}

/// `T-606`, through the host: a Counsel revises its own draft from its live terminal; the
/// change is announced only once committed with its receipt (a failed receipt rolls the text
/// back and announces nothing), a retry with the same `op_id` replays it, also after the host is
/// started again, and nothing is brought, read or rearmed: the Chief has nothing new and the
/// terminals' failed starts are as they were. The person approves the revision reviewed, once;
/// one of before sends nothing. Nobody else revises, and an unknown draft is told alike.
#[tokio::test]
async fn counsel_revises_its_draft_through_the_host_and_the_person_approves_only_what_was_reviewed() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None, None);
    let sibling = member_on(&rt, &p, "counsel2", MemberRole::Counsel, "mock", None, None);
    let ledger = rt.board.ledger();
    let telling = || Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
    for (member, grant) in [(&counsel, "rg-counsel1"), (&sibling, "rg-counsel2"), (&chief, "rg-chief")] {
        ledger.run_grant_issue(grant, member.id, None, 1, NOW).unwrap();
        let slot = &mut *rt.slots();
        let slot = slot.entry(PaneKey::own(member.id)).or_default();
        slot.live = Some(dummy_live_pane(&format!("pane-{}", member.name), grant, telling()));
        slot.failed_starts = START_TRIES - 1;
    }
    let draft = rt.board.say(&Caller::Member(counsel.clone()), &p, "chief", "First words.").unwrap();
    let label = cf_proto::board::message_label(draft.id);
    let revise = |body: &str| BoardCall::MessageRevise { message_id: label.clone(), body: body.to_owned() };
    let approve = |reviewed: Option<u32>| BoardCall::MessageApprove { message_id: label.clone(), body: None, reviewed };
    let announced = |rx: &mut tokio::sync::broadcast::Receiver<(String, u64, bool)>| -> Vec<bool> {
        std::iter::from_fn(|| rx.try_recv().ok()).filter(|(of, _, _)| of == "p").map(|(_, _, listed)| listed).collect()
    };
    let before = rt.view(&p, &Caller::Person).unwrap();
    assert_eq!(before.project.inbox_for_you, Some(1));
    let shown = before.pending_approvals.clone().unwrap();
    assert_eq!((shown.len(), shown[0].revision), (1, Some(0)));
    let mut rx = rt.subscribe();
    let op = Some("revise-1");

    // A failed receipt rolls the revision back and announces nothing.
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch(
        "CREATE TRIGGER no_receipt BEFORE INSERT ON operation_receipts BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    )
    .unwrap();
    assert!(rt.handle(Some("rg-counsel1"), Some("p"), None, op, revise("Second words.")).is_err());
    assert_eq!(ledger.message(draft.id).unwrap().unwrap(), draft);
    assert!(announced(&mut rx).is_empty());
    sql.execute_batch("DROP TRIGGER no_receipt;").unwrap();
    drop(sql);

    let reply = rt.handle(Some("rg-counsel1"), Some("p"), None, op, revise("Second words.")).unwrap();
    let BoardReply::Message { message, .. } = &reply else { panic!("expected the revised draft") };
    assert_eq!(
        (message.id.as_str(), message.body.as_str(), message.revision, message.withheld),
        (label.as_str(), "Second words.", Some(1), Some(cf_proto::Withheld::Pending))
    );
    assert_eq!(announced(&mut rx), [false], "the board is announced once; what waits for the person is as many");
    let after = rt.view(&p, &Caller::Person).unwrap();
    assert_eq!(after.project.inbox_for_you, Some(1));
    let shown = after.pending_approvals.unwrap();
    assert_eq!((shown.len(), shown[0].body.as_str(), shown[0].revision), (1, "Second words.", Some(1)));
    // Nothing brought, read, or rearmed.
    assert!(ledger.unread_for_member(chief.id).unwrap().is_empty());
    assert!(ledger.unread_for_member(counsel.id).unwrap().is_empty());
    for member in [&chief, &counsel, &sibling] {
        assert_eq!(rt.slots()[&PaneKey::own(member.id)].failed_starts, START_TRIES - 1, "{}", member.name);
    }
    // The same op_id replays; nothing more is written.
    assert_eq!(rt.handle(Some("rg-counsel1"), Some("p"), None, op, revise("Second words.")).unwrap(), reply);
    assert_eq!(ledger.message(draft.id).unwrap().unwrap().revision, 1);

    // Nobody else revises it; another's draft and none at all are told alike.
    let mine_only = rt.handle(None, Some("p"), None, Some("person-revise"), revise("x")).unwrap_err();
    assert!(matches!(mine_only, BoardError::NotAllowed(_)), "{mine_only}");
    let chiefs = rt.handle(Some("rg-chief"), Some("p"), None, Some("chief-revise"), revise("x")).unwrap_err();
    assert!(matches!(chiefs, BoardError::NotAllowed(_)), "{chiefs}");
    let siblings = rt.handle(Some("rg-counsel2"), Some("p"), None, Some("sibling-revise"), revise("x")).unwrap_err();
    let nothing = BoardCall::MessageRevise { message_id: "m-9999".to_owned(), body: "x".to_owned() };
    let unknown = rt.handle(Some("rg-counsel2"), Some("p"), None, Some("unknown-revise"), nothing).unwrap_err();
    assert_eq!(siblings.to_string().replace(&label, "m-9999"), unknown.to_string());
    assert!(!siblings.to_string().contains("Second words"), "{siblings}");
    for (scope, id) in [("person", "person-revise"), (&*format!("m:{}", sibling.id), "sibling-revise")] {
        assert!(ledger.operation_receipt_get(scope, id).unwrap().is_none());
    }
    assert!(announced(&mut rx).is_empty());
    drop(rt);

    // Started again, the Counsel in a new terminal: the receipt replays; an approval of what was
    // there before sends nothing.
    let (rt, _) = file_runtime(tmp.path());
    let ledger = rt.board.ledger();
    ledger.run_grant_issue("rg-counsel1-again", counsel.id, None, 2, NOW).unwrap();
    {
        let slot = &mut *rt.slots();
        let slot = slot.entry(PaneKey::own(counsel.id)).or_default();
        slot.live = Some(dummy_live_pane("pane-counsel1", "rg-counsel1-again", telling()));
    }
    assert_eq!(rt.handle(Some("rg-counsel1-again"), Some("p"), None, op, revise("Second words.")).unwrap(), reply);
    // Whether the host's wake was rung since last asked; never waits.
    let woken = || async {
        tokio::select! {
            biased;
            () = rt.wake.notified() => true,
            () = std::future::ready(()) => false,
        }
    };
    let _ = woken().await;
    let mut rx = rt.subscribe();
    // Stale: no revision named (as of the first), with and without the person's own text; the
    // first revision, likewise; one not yet written. Each sends nothing, keeps no receipt, wakes
    // no one, tells the board nothing, and leaves the draft as the Counsel revised it.
    for (op, reviewed, body) in [
        ("stale-bare", None, None),
        ("stale-bare-edited", None, Some("Mine.")),
        ("stale-0", Some(0), None),
        ("stale-0-edited", Some(0), Some("Mine.")),
        ("stale-2", Some(2), None),
    ] {
        let call = BoardCall::MessageApprove { message_id: label.clone(), body: body.map(str::to_owned), reviewed };
        let err = rt.handle(None, Some("p"), None, Some(op), call).unwrap_err();
        assert!(matches!(&err, BoardError::Refused(why) if why.contains("nothing was sent")), "{op}: {err}");
        assert!(ledger.operation_receipt_get("person", op).unwrap().is_none(), "{op}");
    }
    assert!(!woken().await, "a stale approval wakes no one");
    assert!(announced(&mut rx).is_empty());
    assert!(ledger.unread_for_member(chief.id).unwrap().is_empty());
    let still = ledger.message(draft.id).unwrap().unwrap();
    assert_eq!(
        (still.body.as_str(), still.revision, still.withheld),
        ("Second words.", 1, Some(cf_proto::Withheld::Pending))
    );
    // Read by its id, the waiting draft is told whole: to the person, with the revision of the
    // text read and how that one is approved; to its Counsel, without. It is not in the Chief's
    // history while it waits.
    let read = |member: Option<&str>, of: Option<&str>| {
        let call = BoardCall::History {
            message_id: Some(label.clone()),
            of: of.map(str::to_owned),
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: None,
            participant: None,
            dialogue: false,
        };
        match rt.handle(member, Some("p"), None, None, call).unwrap() {
            BoardReply::History { text, .. } => text,
            other => panic!("{other:?}"),
        }
    };
    let told =
        format!("This is revision 1 of {label}. To send exactly this text: cf4 message approve {label} --reviewed 1;");
    for (member, of) in [(None, None), (None, Some("counsel1"))] {
        let text = read(member, of);
        assert!(text.contains(": Second words.") && text.contains(&told), "{of:?}: {text}");
    }
    let text = read(Some("rg-counsel1-again"), None);
    assert!(text.contains("Second words.") && !text.contains("cf4 message approve"), "{text}");
    let call = BoardCall::History {
        message_id: Some(label.clone()),
        of: Some("chief".to_owned()),
        page: None,
        find: None,
        tools: false,
        before: None,
        limit: None,
        participant: None,
        dialogue: false,
    };
    assert!(matches!(rt.handle(None, Some("p"), None, None, call), Err(BoardError::NotFound(_))));

    let sent = rt.handle(None, Some("p"), None, Some("approve-1"), approve(Some(1))).unwrap();
    assert!(woken().await, "the approval brings the draft to the Chief");
    assert_eq!(rt.handle(None, Some("p"), None, Some("approve-1"), approve(Some(1))).unwrap(), sent);
    assert!(rt.handle(None, Some("p"), None, Some("approve-again"), approve(Some(1))).is_err());
    let brought = ledger.unread_for_member(chief.id).unwrap();
    assert_eq!(brought.iter().map(|m| (m.id, m.body.as_str())).collect::<Vec<_>>(), [(draft.id, "Second words.")]);
    let late =
        rt.handle(Some("rg-counsel1-again"), Some("p"), None, Some("revise-late"), revise("Too late.")).unwrap_err();
    assert!(matches!(&late, BoardError::Refused(why) if why.contains("already delivered")), "{late}");
    assert_eq!(ledger.messages_of(p.id).unwrap().len(), 1);
}

/// `T-669`: the Chief's terminal has given up starting and the Counsel has revised its draft.
/// An approval of what was there before sends nothing, so it rearms no failed start either; nor
/// does one of a draft already sent. The approval of the revision reviewed rearms this project's
/// terminals once it is saved, and another project's terminals are as they were.
#[tokio::test]
async fn a_refused_approval_keeps_failed_starts_and_a_sent_one_rearms_only_its_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None, None);
    let q = project_of(&rt, tmp.path(), "q");
    let elsewhere = member_on(&rt, &q, "chief", MemberRole::Chief, "mock", None, None);
    let keys = [PaneKey::own(chief.id), PaneKey::own(counsel.id), PaneKey::own(elsewhere.id)];
    let given_up = || {
        for key in keys {
            rt.slots().entry(key).or_default().failed_starts = START_TRIES;
        }
    };
    let failed_starts = || keys.map(|key| rt.slots()[&key].failed_starts);
    let by = Caller::Member(counsel.clone());
    let draft = rt.board.say(&by, &p, "chief", "First words.").unwrap();
    rt.board.message_revise(&by, &p, draft.id, "Second words.").unwrap();
    let label = cf_proto::board::message_label(draft.id);
    let approve = |reviewed: Option<u32>| BoardCall::MessageApprove { message_id: label.clone(), body: None, reviewed };
    given_up();

    for (op, reviewed) in [("stale-bare", None), ("stale-0", Some(0)), ("stale-2", Some(2))] {
        let err = rt.handle(None, Some("p"), None, Some(op), approve(reviewed)).unwrap_err();
        assert!(matches!(&err, BoardError::Refused(why) if why.contains("nothing was sent")), "{op}: {err}");
        assert_eq!(failed_starts(), [START_TRIES; 3], "{op}");
    }
    assert!(rt.board.ledger().unread_for_member(chief.id).unwrap().is_empty());

    // The approval of the revision reviewed, its receipt not saved, is rolled back: the draft
    // still waits and nothing is rearmed.
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch(
        "CREATE TRIGGER no_receipt BEFORE INSERT ON operation_receipts BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    )
    .unwrap();
    assert!(rt.handle(None, Some("p"), None, Some("approve-1"), approve(Some(1))).is_err());
    let waiting = rt.board.ledger().message(draft.id).unwrap().unwrap();
    assert_eq!(waiting.withheld, Some(cf_proto::Withheld::Pending));
    assert_eq!(failed_starts(), [START_TRIES; 3], "a rolled-back approval rearms nothing");
    sql.execute_batch("DROP TRIGGER no_receipt;").unwrap();
    drop(sql);

    rt.handle(None, Some("p"), None, Some("approve-1"), approve(Some(1))).unwrap();
    assert_eq!(failed_starts(), [0, 0, START_TRIES], "only this project's terminals are rearmed");
    let brought = rt.board.ledger().unread_for_member(chief.id).unwrap();
    assert_eq!(brought.iter().map(|m| m.id).collect::<Vec<_>>(), [draft.id]);

    given_up();
    assert!(rt.handle(None, Some("p"), None, Some("approve-again"), approve(Some(1))).is_err());
    assert_eq!(failed_starts(), [START_TRIES; 3], "an approval of a draft already sent rearms nothing");
}

#[tokio::test]
async fn notice_recipient_matrix() {
    use text::BoardLinkNotice::{Lost, Unverified};
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch");
    std::fs::create_dir_all(&root).unwrap();
    let tmp = tempfile::tempdir_in(root).unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let project = project_of(&rt, tmp.path(), "matrix");
    let seat = |name, role| member_on(&rt, &project, name, role, "mock", None, None);
    let chief = seat("chief", MemberRole::Chief);
    let worker = seat("worker", MemberRole::Worker);
    let ledger = rt.board.ledger();
    let task = routed_task_on(&rt, &project, &worker).task.unwrap();
    let check = |member: &Member, key: Option<i64>, to: Party| {
        let inbox = || match to {
            Party::Member(id) => ledger.unread_for_member(id).unwrap(),
            Party::Person => ledger.unread_for_person(project.id).unwrap(),
            Party::Board => unreachable!(),
        };
        let before = inbox().len();
        let name = &member.name;
        let label = key.map(cf_proto::board::task_label);
        let on = label.as_ref().map_or_else(String::new, |id| format!(" on {id}"));
        for kind in [Lost, Unverified] {
            assert!(rt.board.tell_of_board_link(member.id, key, kind, None).unwrap());
            let note = inbox().pop().unwrap();
            assert_eq!(note.to, to);
            assert_eq!(note.from, Party::Board);
            assert_eq!(note.task_id, key);
            assert_eq!(note.kind, cf_proto::MessageKind::Note);
            let body = note.body;
            assert!(body.contains("Messages stay queued. Resending does not help."));
            match kind {
                Lost => {
                    assert!(body.starts_with(&format!("@{name} lost its board connection{on}.")));
                    assert!(body.contains("once, only when nothing is in flight"));
                    assert_eq!(body.contains("on the same task"), key.is_some());
                    assert!(body.ends_with("The Board shows when the user is needed."));
                }
                Unverified => {
                    assert!(body.starts_with(&format!(
                        "@{name}'s board tools have not connected since its first message{on} (not proof of failure)."
                    )));
                    assert!(body.contains("will not restart it on its own"));
                    if to == Party::Person {
                        let arg = label.as_ref().map_or_else(String::new, |id| format!(" {id}"));
                        assert!(body.ends_with(&format!("See `cf4 screen {name}{arg}`, or stop it and start it.")));
                    } else {
                        assert!(body.ends_with("Only the user can inspect it."));
                        assert!(!body.contains("cf4 screen"));
                    }
                }
            }
        }
        assert_eq!(inbox().len(), before + 2);
    };
    check(&worker, Some(task), Party::Member(chief.id));
    let lead = seat("lead", MemberRole::Lead);
    ledger.task_set_given_by(task, Some(lead.id)).unwrap();
    check(&worker, Some(task), Party::Member(lead.id));
    check(&chief, None, Party::Person);
    check(&lead, None, Party::Member(chief.id));
    check(&seat("counsel", MemberRole::Counsel), None, Party::Person);
}

/// A Counsel hire, as the person asks it.
fn hire_counsel(name: &str) -> BoardCall {
    BoardCall::MemberAdd {
        name: name.to_owned(),
        role: MemberRole::Counsel,
        tier: None,
        harness: "mock".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
    }
}

/// `member`'s terminal at rest, its calls carried out under `grant`.
fn at_rest(rt: &BoardRuntime, member: &cf_ledger::Member, grant: &str) {
    rt.board.ledger().run_grant_issue(grant, member.id, None, 1, NOW).unwrap();
    let telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
    let slot = &mut *rt.slots();
    let slot = slot.entry(PaneKey::own(member.id)).or_default();
    slot.live = Some(dummy_live_pane(&format!("pane-{}", member.name), grant, telling));
    slot.failed_starts = START_TRIES - 1;
}

/// `T-1479`: a project starts with none to three Counsel and is hired up to three; a fourth, at
/// the start or by a hire, is refused with nothing made, and a place freed is taken again.
#[tokio::test]
async fn three_counsels_at_most_start_or_are_hired_and_a_fourth_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let ledger = rt.board.ledger();
    for counsels in 0..=4 {
        let slug = format!("c{counsels}");
        let dir = tmp.path().join(&slug);
        std::fs::create_dir_all(&dir).unwrap();
        let mut members = vec![spec("chief", MemberRole::Chief, "mock")];
        members.extend((1..=counsels).map(|n| spec(&format!("counsel{n}"), MemberRole::Counsel, "mock")));
        let call = BoardCall::ProjectStart {
            dir: dir.to_string_lossy().into_owned(),
            name: Some(slug.clone()),
            members,
            specs: None,
        };
        let started = rt.handle(None, None, None, Some(&format!("op-start-{counsels}")), call);
        let project = ledger.project_by_slug(&slug).unwrap();
        if counsels <= 3 {
            assert!(matches!(started, Ok(BoardReply::ProjectStarted { .. })), "{counsels}: {started:?}");
            assert_eq!(ledger.members(project.unwrap().id).unwrap().len(), 1 + counsels, "{counsels}");
        } else {
            let refused = started.unwrap_err();
            assert_eq!(refused.code(), "slot-taken", "{refused}");
            assert!(refused.to_string().starts_with("a project has at most 3 Counsel"), "{refused}");
            assert!(project.is_none(), "a refused start makes no project");
        }
    }

    let p = project_with_chief(&rt, tmp.path(), "p");
    for n in 1..=3 {
        rt.handle(None, Some("p"), None, Some(&format!("op-hire-{n}")), hire_counsel(&format!("counsel{n}"))).unwrap();
    }
    let team = || ledger.members(p.id).unwrap().into_iter().map(|m| m.name).collect::<Vec<_>>();
    let three = team();
    let fourth = rt.handle(None, Some("p"), None, Some("op-hire-4"), hire_counsel("counsel4")).unwrap_err();
    assert_eq!(fourth.to_string(), "a project has at most 3 Counsel: @counsel1, @counsel2, @counsel3");
    assert_eq!(team(), three);
    let counsel2 = ledger.member_by_name(p.id, "counsel2").unwrap().unwrap();
    ledger.member_leave(counsel2.id, NOW).unwrap();
    rt.handle(None, Some("p"), None, Some("op-hire-again"), hire_counsel("counsel4")).unwrap();
    assert_eq!(ledger.members(p.id).unwrap().iter().filter(|m| m.role == MemberRole::Counsel).count(), 3);
}

/// `T-1479`: three Counsel, each of the six ordered pairs held apart on every surface a Counsel
/// reads: the board, History of a member and by message, the log and by message, its inbox and
/// what it may say. A copy the person shares reaches its one Counsel. Renamed, removed, and
/// re-added under its old name (the same member again), a sibling stays apart.
#[tokio::test]
async fn three_counsels_each_ordered_pair_is_isolated_on_every_surface() {
    use cf_proto::board::message_label;

    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let ledger = rt.board.ledger();
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    at_rest(&rt, &chief, "rg-chief");
    let mut counsels = Vec::new();
    for n in 1..=3 {
        let counsel = member_on(&rt, &p, &format!("counsel{n}"), MemberRole::Counsel, "mock", None, None);
        at_rest(&rt, &counsel, &format!("rg-c{n}"));
        counsels.push(counsel);
    }
    let grants = std::cell::RefCell::new(["rg-c1", "rg-c2", "rg-c3"].map(str::to_owned));
    let grant = |n: usize| grants.borrow()[n].clone();
    let ask = |n: usize, call: BoardCall| rt.handle(Some(&grant(n)), Some("p"), None, None, call);
    let history = |of: Option<&str>, message_id: Option<String>| BoardCall::History {
        message_id,
        of: of.map(str::to_owned),
        page: None,
        find: None,
        tools: false,
        before: None,
        limit: None,
        participant: None,
        dialogue: false,
    };
    let log = |message_id: Option<String>| BoardCall::LogPage {
        task_id: None,
        before_id: None,
        limit: None,
        find: None,
        compact: false,
        message_id,
    };

    // Each Counsel's own words: a note from the person, a copy the person shares, its draft.
    let mut own: Vec<Vec<String>> = Vec::new();
    for (n, counsel) in counsels.iter().enumerate() {
        let note = rt.board.say(&Caller::Person, &p, &counsel.name, &format!("NOTE-FOR-C{}", n + 1)).unwrap();
        let copy = BoardCall::CounselCopy {
            to: counsel.name.clone(),
            body: format!("COPY-FOR-C{}", n + 1),
            source: Some("the person's own".to_owned()),
        };
        let BoardReply::Message { message: copy, .. } =
            rt.handle(None, Some("p"), None, Some(&format!("op-copy-{n}")), copy).unwrap()
        else {
            panic!("expected the copy");
        };
        assert_eq!(copy.to, counsel.name);
        let draft =
            rt.board.say(&Caller::Member(counsel.clone()), &p, "chief", &format!("DRAFT-OF-C{}", n + 1)).unwrap();
        own.push(vec![message_label(note.id), copy.id, message_label(draft.id)]);
    }
    let markers =
        |n: usize| [format!("NOTE-FOR-C{}", n + 1), format!("COPY-FOR-C{}", n + 1), format!("DRAFT-OF-C{}", n + 1)];

    // A Counsel's inbox brings its note (one a turn) and keeps its copy for the next; nothing of
    // another's is brought or waits for it. The Chief's holds no draft.
    for (n, counsel) in counsels.iter().enumerate() {
        let BoardReply::Inbox { messages, .. } = ask(n, BoardCall::Inbox).unwrap() else {
            panic!("expected the inbox")
        };
        let brought: Vec<_> = messages.into_iter().map(|m| m.body).collect();
        let waiting: Vec<_> = ledger.unread_for_member(counsel.id).unwrap().into_iter().map(|m| m.body).collect();
        assert_eq!(brought, [markers(n)[0].clone()], "{n}");
        assert_eq!(waiting.len(), 1, "{n}: {waiting:?}");
        assert!(waiting[0].ends_with(&markers(n)[1]), "{n}: {waiting:?}");
    }
    assert!(ledger.unread_for_member(chief.id).unwrap().is_empty(), "drafts wait for the person");

    // A refusal, its message's number left out: a sibling's reads as one that is not there.
    let not_found = |n: usize, call: BoardCall, id: &str| ask(n, call).unwrap_err().to_string().replace(id, "m-#");
    let pairs_apart = |names: &[&str], stage: &str| {
        for viewer in 0..3 {
            if names[viewer].is_empty() {
                continue;
            }
            // The board and the log: its own are there, a sibling's not at all.
            let board = ask(viewer, BoardCall::Show { tasks: None }).unwrap();
            let BoardReply::Board { board: shown } = &board else { panic!("expected the board") };
            let log_page = ask(viewer, log(None)).unwrap();
            let said =
                format!("{}{}", serde_json::to_string(&board).unwrap(), serde_json::to_string(&log_page).unwrap());
            assert!(said.contains(&markers(viewer)[0]), "{stage}: {viewer} reads its own note");
            for other in (0..3).filter(|&o| o != viewer) {
                let what = format!("{stage}: {} of {}", names[viewer], other + 1);
                assert!(!markers(other).iter().any(|m| said.contains(m.as_str())), "{what}");
                assert!(shown.members.iter().all(|m| m.name != names[other] || names[other].is_empty()), "{what}");
                // History of the sibling, by name, is refused alike whether it is here or gone.
                if !names[other].is_empty() {
                    let refused = ask(viewer, history(Some(names[other]), None)).unwrap_err();
                    assert_eq!(refused.to_string(), "Counsel does not read another Counsel", "{what}");
                }
                // By message, each of the sibling's reads as one that is not there.
                let none = "m-999999";
                let absent = (not_found(viewer, log(Some(none.into())), none), {
                    not_found(viewer, history(None, Some(none.into())), none)
                });
                for id in &own[other] {
                    assert_eq!(not_found(viewer, log(Some(id.clone())), id), absent.0, "{what}: log {id}");
                    assert_eq!(
                        not_found(viewer, history(None, Some(id.clone())), id),
                        absent.1,
                        "{what}: history {id}"
                    );
                }
            }
            for id in &own[viewer] {
                ask(viewer, log(Some(id.clone()))).unwrap();
                ask(viewer, history(None, Some(id.clone()))).unwrap();
            }
        }
    };
    pairs_apart(&["counsel1", "counsel2", "counsel3"], "three");

    // A Counsel writes to the Chief alone: never to a sibling, nor a lead; nothing is sent.
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "mock", None, None);
    let sent = ledger.messages_of(p.id).unwrap().len();
    for (from, to) in [(0, "counsel2"), (1, "counsel3"), (2, "counsel1"), (0, "lead1")] {
        let say = BoardCall::Say { to: to.to_owned(), body: "Between us.".to_owned(), task_id: None };
        let refused =
            rt.handle(Some(&grant(from)), Some("p"), None, Some(&format!("op-say-{from}-{to}")), say).unwrap_err();
        assert!(matches!(refused, BoardError::Refused(_)), "{from} to {to}: {refused}");
    }
    assert_eq!(ledger.messages_of(p.id).unwrap().len(), sent);
    assert!(ledger.unread_for_member(lead.id).unwrap().is_empty());

    // Renamed, removed, and back under its old name: still apart.
    let rename = BoardCall::MemberChange {
        name: "counsel3".to_owned(),
        new_name: Some("counsel3b".to_owned()),
        harness: "mock".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
    };
    rt.handle(None, Some("p"), None, Some("op-rename"), rename).unwrap();
    pairs_apart(&["counsel1", "counsel2", "counsel3b"], "renamed");
    ledger.member_leave(counsels[1].id, NOW + 1).unwrap();
    pairs_apart(&["counsel1", "", "counsel3b"], "removed");
    // Gone, it is no member to read the history of; as a participant it is still a sibling.
    for viewer in [0, 2] {
        let gone = ask(viewer, history(Some("counsel2"), None)).unwrap_err();
        assert_eq!(gone.to_string(), "no team member is named counsel2", "removed, of {viewer}");
        let mut with = history(Some("chief"), None);
        if let BoardCall::History { participant, .. } = &mut with {
            *participant = Some("counsel2".to_owned());
        }
        let refused = ask(viewer, with).unwrap_err();
        assert_eq!(refused.to_string(), "Counsel does not read another Counsel", "removed, with {viewer}");
    }
    rt.handle(None, Some("p"), None, Some("op-back"), hire_counsel("counsel2")).unwrap();
    let back = ledger.member_by_name(p.id, "counsel2").unwrap().unwrap();
    assert_eq!(back.id, counsels[1].id, "the same member again");
    at_rest(&rt, &back, "rg-c2-again");
    grants.borrow_mut()[1] = "rg-c2-again".to_owned();
    pairs_apart(&["counsel1", "counsel2", "counsel3b"], "back");
}

/// `T-1479`: three Counsel drafts to the Chief, each decided by the person on its own: one
/// approved as revised, one declined, one approved as the person edited it. No Counsel decides
/// or revises another's, and only what was approved reaches the Chief.
#[tokio::test]
async fn three_counsels_drafts_are_approved_declined_and_edited_each_on_its_own() {
    use cf_proto::board::message_label;
    use cf_proto::Withheld;

    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let ledger = rt.board.ledger();
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let mut drafts = Vec::new();
    for n in 1..=3 {
        let counsel = member_on(&rt, &p, &format!("counsel{n}"), MemberRole::Counsel, "mock", None, None);
        at_rest(&rt, &counsel, &format!("rg-c{n}"));
        let draft = rt.board.say(&Caller::Member(counsel.clone()), &p, "chief", &format!("Draft {n}.")).unwrap();
        drafts.push(message_label(draft.id));
    }
    let before = rt.view(&p, &Caller::Person).unwrap().pending_approvals.unwrap();
    assert_eq!(before.iter().map(|m| m.from.as_str()).collect::<Vec<_>>(), ["counsel1", "counsel2", "counsel3"]);
    let approve = |n: usize, body: Option<&str>, reviewed| BoardCall::MessageApprove {
        message_id: drafts[n].clone(),
        body: body.map(str::to_owned),
        reviewed,
    };
    let decline =
        |n: usize| BoardCall::MessageDecline { message_id: drafts[n].clone(), reason: Some("Not now.".to_owned()) };
    let revise =
        |n: usize| BoardCall::MessageRevise { message_id: drafts[n].clone(), body: "Draft 1, revised.".to_owned() };

    // No Counsel revises, approves or declines a sibling's draft, nor approves its own.
    for (by, of) in [(1, 0), (2, 0), (0, 1), (2, 1), (0, 2), (1, 2)] {
        let grant = format!("rg-c{}", by + 1);
        for (verb, call) in [("revise", revise(of)), ("approve", approve(of, None, None)), ("decline", decline(of))] {
            let op = format!("op-{verb}-{by}-{of}");
            assert!(rt.handle(Some(&grant), Some("p"), None, Some(&op), call).is_err(), "{by} {verb}s {of}");
        }
    }
    assert!(rt.handle(Some("rg-c1"), Some("p"), None, Some("op-own"), approve(0, None, Some(0))).is_err());
    for (n, label) in drafts.iter().enumerate() {
        let draft = ledger.message(cf_proto::board::parse_label('m', label).unwrap()).unwrap().unwrap();
        assert_eq!(
            (draft.body, draft.withheld, draft.revision),
            (format!("Draft {}.", n + 1), Some(Withheld::Pending), 0)
        );
    }

    // counsel1 revises its own; the person approves that revision, declines counsel2's, and
    // sends counsel3's as edited.
    rt.handle(Some("rg-c1"), Some("p"), None, Some("op-revise"), revise(0)).unwrap();
    rt.handle(None, Some("p"), None, Some("op-approve-1"), approve(0, None, Some(1))).unwrap();
    rt.handle(None, Some("p"), None, Some("op-decline-2"), decline(1)).unwrap();
    rt.handle(None, Some("p"), None, Some("op-edit-3"), approve(2, Some("Draft 3, as the person put it."), Some(0)))
        .unwrap();
    let after: Vec<_> = drafts
        .iter()
        .map(|l| ledger.message(cf_proto::board::parse_label('m', l).unwrap()).unwrap().unwrap())
        .collect();
    assert_eq!(after.iter().map(|m| m.withheld).collect::<Vec<_>>(), [None, Some(Withheld::Declined), None]);
    let brought: Vec<_> = ledger.unread_for_member(chief.id).unwrap().into_iter().map(|m| m.body).collect();
    assert_eq!(brought, ["Draft 1, revised.", "Draft 3, as the person put it."]);
    assert!(rt.view(&p, &Caller::Person).unwrap().pending_approvals.unwrap_or_default().is_empty());
}

/// `T-1488` Blocker #1: removing a Counsel and attempting to rehire that name as a non-Counsel
/// primary (`Worker`) or as a backup (`w1` backup) is refused so the departed Counsel's row is
/// never revived with a non-Counsel role, preserving sibling Counsel privacy across `Show`,
/// `History`, `Log`, and by-ID message lookup. Rehiring the departed Counsel back as `Counsel`
/// remains allowed and preserves isolation.
#[tokio::test]
async fn departed_counsel_cannot_be_rehired_as_non_counsel_primary_or_backup_preserving_isolation() {
    use cf_proto::board::message_label;

    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let ledger = rt.board.ledger();
    let _chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let _w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let c1 = member_on(&rt, &p, "c1", MemberRole::Counsel, "mock", None, None);
    let c2 = member_on(&rt, &p, "c2", MemberRole::Counsel, "mock", None, None);
    at_rest(&rt, &c1, "rg-c1");
    at_rest(&rt, &c2, "rg-c2");

    // Seed private Counsel history on `c2` (person <-> c2 and an approved c2 -> chief message).
    let secret_direct = "PRIVATE_C2_DIRECT_SECRET_991";
    let secret_approved = "PRIVATE_C2_APPROVED_SECRET_992";
    let direct_msg = rt.board.say(&Caller::Person, &p, "c2", secret_direct).unwrap();
    let draft_msg = rt.board.say(&Caller::Member(c2.clone()), &p, "chief", secret_approved).unwrap();
    rt.board.message_approve(&Caller::Person, &p, draft_msg.id, None, None).unwrap();
    let _team_msg = rt.board.say(&Caller::Person, &p, "chief", "Public team update.").unwrap();

    // Remove `c2` through the board call.
    rt.handle(
        None,
        Some("p"),
        None,
        Some("op-rm-c2"),
        BoardCall::MemberRemove { name: "c2".into(), handover_to: None },
    )
    .unwrap();
    assert!(ledger.member_by_name(p.id, "c2").unwrap().is_none());

    // Rehire `c2` as non-Counsel primary (Worker) -> REFUSED!
    let primary_err = rt
        .handle(
            None,
            Some("p"),
            None,
            Some("op-rehire-worker"),
            BoardCall::MemberAdd {
                name: "c2".into(),
                role: MemberRole::Worker,
                tier: Some(cf_proto::Tier::Standard),
                harness: "mock".into(),
                model: None,
                effort: None,
                read: None,
                args: Vec::new(),
            },
        )
        .unwrap_err();
    assert!(matches!(&primary_err, BoardError::Refused(why) if why.contains("Counsel")), "{primary_err:?}");

    // Rehire `c2` as a backup for `w1` -> REFUSED!
    let backup_err = rt
        .handle(
            None,
            Some("p"),
            None,
            Some("op-rehire-backup"),
            BoardCall::MemberBackup {
                of: "w1".into(),
                name: Some("c2".into()),
                harness: "mock".into(),
                model: None,
                effort: None,
                read: None,
                args: Vec::new(),
            },
        )
        .unwrap_err();
    assert!(matches!(&backup_err, BoardError::Refused(why) if why.contains("Counsel")), "{backup_err:?}");

    // Stored row for `c2` remained departed and Counsel.
    let departed = ledger.member(c2.id).unwrap().unwrap();
    assert!(departed.left && departed.role == MemberRole::Counsel);

    // Helper verifying `c1` sees ZERO trace of `c2`'s private messages across Show, History, Log, and by-ID.
    let assert_c1_isolated = |stage: &str| {
        let BoardReply::Board { board } =
            rt.handle(Some("rg-c1"), Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap()
        else {
            panic!("expected Board");
        };
        let board_json = serde_json::to_string(&board).unwrap();
        assert!(!board_json.contains(secret_direct) && !board_json.contains(secret_approved), "{stage}: {board_json}");

        let BoardReply::History { text, items, .. } = rt
            .handle(
                Some("rg-c1"),
                Some("p"),
                None,
                None,
                BoardCall::History {
                    of: None,
                    page: None,
                    find: None,
                    tools: false,
                    message_id: None,
                    before: None,
                    limit: None,
                    participant: None,
                    dialogue: false,
                },
            )
            .unwrap()
        else {
            panic!("expected History");
        };
        let items_joined = items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>().join("\n");
        for haystack in [&text, &items_joined] {
            assert!(!haystack.contains(secret_direct), "{stage} history leaked direct: {haystack}");
            assert!(!haystack.contains(secret_approved), "{stage} history leaked approved: {haystack}");
        }

        let log_reply = rt
            .handle(
                Some("rg-c1"),
                Some("p"),
                None,
                None,
                BoardCall::LogPage {
                    task_id: None,
                    before_id: None,
                    limit: Some(50),
                    find: None,
                    compact: false,
                    message_id: None,
                },
            )
            .unwrap();
        let log_json = serde_json::to_string(&log_reply).unwrap();
        assert!(!log_json.contains(secret_direct) && !log_json.contains(secret_approved), "{stage} log: {log_json}");

        for id in [direct_msg.id, draft_msg.id] {
            let label = message_label(id);
            let hist_err = rt
                .handle(
                    Some("rg-c1"),
                    Some("p"),
                    None,
                    None,
                    BoardCall::History {
                        of: None,
                        page: None,
                        find: None,
                        tools: false,
                        message_id: Some(label.clone()),
                        before: None,
                        limit: None,
                        participant: None,
                        dialogue: false,
                    },
                )
                .unwrap_err();
            assert!(matches!(hist_err, BoardError::NotFound(_)), "{stage} history by-id {id}: {hist_err:?}");
            assert!(!hist_err.to_string().contains(secret_direct) && !hist_err.to_string().contains(secret_approved));

            let log_err = rt
                .handle(
                    Some("rg-c1"),
                    Some("p"),
                    None,
                    None,
                    BoardCall::LogPage {
                        task_id: None,
                        before_id: None,
                        limit: None,
                        find: None,
                        compact: false,
                        message_id: Some(label),
                    },
                )
                .unwrap_err();
            assert!(matches!(log_err, BoardError::NotFound(_)), "{stage} log by-id {id}: {log_err:?}");
            assert!(!log_err.to_string().contains(secret_direct) && !log_err.to_string().contains(secret_approved));
        }
    };

    assert_c1_isolated("after-refused-cross-role-rehires");

    // Rehiring `c2` back as Counsel remains allowed and preserves `c1`'s isolation.
    rt.handle(
        None,
        Some("p"),
        None,
        Some("op-rehire-counsel"),
        BoardCall::MemberAdd {
            name: "c2".into(),
            role: MemberRole::Counsel,
            tier: None,
            harness: "mock".into(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
        },
    )
    .unwrap();
    assert_eq!(ledger.member_by_name(p.id, "c2").unwrap().unwrap().id, c2.id);
    assert_c1_isolated("after-same-role-counsel-rehire");
}
