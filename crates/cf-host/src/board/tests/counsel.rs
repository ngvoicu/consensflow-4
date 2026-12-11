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
    let approved = rt.board.message_approve(&Caller::Person, &p, draft.id, None).unwrap();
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
