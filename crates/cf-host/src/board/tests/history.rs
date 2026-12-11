//! A worker's history over its archived and active tasks, and tasks continued with `--after`.

use super::*;

#[tokio::test]
async fn a2_16_worker_history_reads_archived_and_active_tasks_with_cursor_pagination() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let project_dir = tmp.path().join("hist-proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd { dir: project_dir.to_string_lossy().into_owned(), name: Some("p".into()) },
    )
    .unwrap();
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::MemberAdd {
            name: "w1".into(),
            role: MemberRole::Worker,
            tier: Some(Tier::Standard),
            harness: "mock".into(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            own_hands: None,
        },
    )
    .unwrap();
    let w1 = rt.board.ledger().member_by_name(1, "w1").unwrap().unwrap();
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::TaskNew {
            title: "First task".into(),
            brief: "Do first.".into(),
            assignee: Some("w1".into()),
            tier: None,
            role: None,
            needs: None,
            after: None,
            for_feature: None,
        },
    )
    .unwrap();
    let t1 = rt.board.ledger().task(1).unwrap().unwrap();
    rt.board.ledger().conversation_set(w1.id, Some(t1.id), "mock", "sess-w1-t1", 100).unwrap();
    let lines = [
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Person,
            text: "Check api_key=sk-live-secret1234567890".into(),
            at_ms: Some(110),
        },
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Tool,
            text: "Read file_path: src/app.rs".into(),
            at_ms: Some(120),
        },
        cf_ledger::SaidLine { id: 0, who: cf_ledger::Sayer::Agent, text: "Done inspecting.".into(), at_ms: Some(130) },
    ];
    rt.board
        .ledger()
        .said_copy(
            &cf_ledger::SaidCopy {
                member_id: w1.id,
                harness: "mock",
                conversation: "sess-w1-t1",
                lines: Some(&lines),
                from_start: true,
                missing: None,
            },
            140,
        )
        .unwrap();
    rt.board.task_finish(&Caller::Member(w1.clone()), Some(t1.id), "all good").unwrap();
    rt.board.accepted(t1.id).unwrap();

    // Person reads Worker history with tools enabled and cursor limit = 2.
    let BoardReply::History { items, earlier, text, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::History {
                message_id: None,
                of: Some("w1".into()),
                page: None,
                find: None,
                tools: true,
                before: None,
                limit: Some(2),
            },
        )
        .unwrap()
    else {
        panic!("expected History reply");
    };
    assert!(text.contains("(T-1)"), "{text}");
    assert_eq!(items.len(), 2);
    assert!(earlier.is_some());

    // Fetch older cursor window using `before = earlier`: strictly older items, zero overlap, text as kept.
    let BoardReply::History { items: older, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::History {
                message_id: None,
                of: Some("w1".into()),
                page: None,
                find: None,
                tools: true,
                before: earlier.clone(),
                limit: Some(20),
            },
        )
        .unwrap()
    else {
        panic!("expected History reply");
    };
    assert!(!older.is_empty());
    let newer_ids: std::collections::HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert!(older.iter().all(|i| !newer_ids.contains(i.id.as_str())), "zero duplicates across cursor pages");
    let combined: Vec<_> = older.into_iter().chain(items).collect();
    assert!(combined.iter().any(|i| i.kind == cf_proto::HistoryItemKind::Tool
        && i.meta.as_ref().and_then(|m| m.tool.as_deref()) == Some("Read")));
    assert!(combined.iter().any(|i| i.text == "Check api_key=sk-live-secret1234567890"), "kept verbatim (BFR-09)");
}

/// Regression test: two archived worker tasks sharing one harness session via `--after` must place
/// each task's replies ONCE under its own task heading in BOTH plain CLI text and structured
/// desktop History items (including cursor pagination and whole-second timestamps).
#[tokio::test]
async fn a2_worker_history_continued_tasks_via_after_never_duplicate_replies() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(1_700_000_001_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let project_dir = tmp.path().join("after-hist-proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    rt.handle(
        None,
        None,
        None,
        None,
        BoardCall::ProjectAdd { dir: project_dir.to_string_lossy().into_owned(), name: Some("p".into()) },
    )
    .unwrap();
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::MemberAdd {
            name: "w1".into(),
            role: MemberRole::Worker,
            tier: Some(Tier::Standard),
            harness: "mock".into(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            own_hands: None,
        },
    )
    .unwrap();
    let w1 = rt.board.ledger().member_by_name(1, "w1").unwrap().unwrap();

    // T-1 runs from 1_700_000_001_000 to 1_700_000_002_800 on `sess-shared`.
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::TaskNew {
            title: "First task".into(),
            brief: "Produce alpha".into(),
            assignee: Some("w1".into()),
            tier: None,
            role: None,
            needs: None,
            after: None,
            for_feature: None,
        },
    )
    .unwrap();
    rt.board.ledger().conversation_set(w1.id, Some(1), "mock", "sess-shared", 1_700_000_001_100).unwrap();
    let t1_lines = [
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Person,
            text: "Prompt for task one".into(),
            at_ms: Some(1_700_000_001_500),
        },
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Agent,
            text: "Unique reply from T-1".into(),
            at_ms: Some(1_700_000_002_000),
        },
    ];
    rt.board
        .ledger()
        .said_copy(
            &cf_ledger::SaidCopy {
                member_id: w1.id,
                harness: "mock",
                conversation: "sess-shared",
                lines: Some(&t1_lines),
                from_start: true,
                missing: None,
            },
            1_700_000_002_100,
        )
        .unwrap();
    clock.advance(1_800); // now = 1_700_000_002_800
    rt.board.task_finish(&Caller::Member(w1.clone()), Some(1), "done one").unwrap();
    rt.board.accepted(1).unwrap();

    // T-2 continues T-1 via `--after T-1` from 1_700_000_003_400 to 1_700_000_005_000 on `sess-shared`.
    // Include a whole-second rounded timestamp (`1_700_000_003_000`, like Devin) to verify it stays in T-2!
    clock.advance(600); // now = 1_700_000_003_400
    rt.handle(
        None,
        Some("p"),
        None,
        None,
        BoardCall::TaskNew {
            title: "Second task".into(),
            brief: "Produce beta".into(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: Some("T-1".into()),
            for_feature: None,
        },
    )
    .unwrap();
    rt.board.ledger().conversation_set(w1.id, Some(2), "mock", "sess-shared", 1_700_000_003_400).unwrap();
    let combined_lines = [
        t1_lines[0].clone(),
        t1_lines[1].clone(),
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Person,
            text: "Prompt for task two (whole-second ts)".into(),
            at_ms: Some(1_700_000_003_000),
        },
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Agent,
            text: "Unique reply from T-2".into(),
            at_ms: Some(1_700_000_004_200),
        },
    ];
    rt.board
        .ledger()
        .said_copy(
            &cf_ledger::SaidCopy {
                member_id: w1.id,
                harness: "mock",
                conversation: "sess-shared",
                lines: Some(&combined_lines),
                from_start: true,
                missing: None,
            },
            1_700_000_004_500,
        )
        .unwrap();
    clock.advance(1_600); // now = 1_700_000_005_000
    rt.board.task_finish(&Caller::Member(w1.clone()), Some(2), "done two").unwrap();
    rt.board.accepted(2).unwrap();

    // Read full History (CLI text + desktop structured items).
    let BoardReply::History { text, items, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::History {
                message_id: None,
                of: Some("w1".into()),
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

    // CLI plain text: each reply appears ONCE and strictly under its own task heading.
    let (t1_block, t2_block) = text.split_once("── w1 (T-2)").unwrap_or_else(|| panic!("missing T-2 heading:\n{text}"));
    assert!(t1_block.contains("── w1 (T-1)"), "missing T-1 heading:\n{text}");
    assert_eq!(t1_block.matches("Unique reply from T-1").count(), 1, "{text}");
    assert_eq!(t1_block.matches("Unique reply from T-2").count(), 0, "T-2 reply leaked into T-1:\n{text}");
    assert_eq!(t1_block.matches("Prompt for task two").count(), 0, "T-2 whole-sec prompt leaked into T-1:\n{text}");
    assert_eq!(t2_block.matches("Unique reply from T-2").count(), 1, "{text}");
    assert_eq!(t2_block.matches("Prompt for task two").count(), 1, "{text}");
    assert_eq!(t2_block.matches("Unique reply from T-1").count(), 0, "T-1 reply leaked into T-2:\n{text}");

    // Desktop structured History: each reply appears ONCE with its owning taskId and unique item id.
    let ids: std::collections::HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids.len(), items.len(), "every structured history item must have a unique id: {items:#?}");
    let r1: Vec<_> = items.iter().filter(|i| i.text.contains("Unique reply from T-1")).collect();
    let r2: Vec<_> = items.iter().filter(|i| i.text.contains("Unique reply from T-2")).collect();
    assert_eq!(r1.len(), 1, "T-1 reply duplicated in structured items: {items:#?}");
    assert_eq!(r2.len(), 1, "T-2 reply duplicated in structured items: {items:#?}");
    assert_eq!(r1[0].meta.as_ref().and_then(|m| m.task_id.as_deref()), Some("T-1"));
    assert_eq!(r2[0].meta.as_ref().and_then(|m| m.task_id.as_deref()), Some("T-2"));

    // Cursor pagination across the two continued tasks visits every item ONCE without duplicates.
    let mut walked: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..20 {
        let BoardReply::History { items: page_items, earlier, .. } = rt
            .handle(
                None,
                Some("p"),
                None,
                None,
                BoardCall::History {
                    message_id: None,
                    of: Some("w1".into()),
                    page: None,
                    find: None,
                    tools: false,
                    before: cursor,
                    limit: Some(2),
                },
            )
            .unwrap()
        else {
            panic!("expected History reply");
        };
        walked.extend(page_items.into_iter().rev().map(|i| i.id));
        if earlier.is_none() {
            break;
        }
        cursor = earlier;
    }
    walked.reverse();
    let expected: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
    assert_eq!(walked, expected, "cursor pagination across continued tasks must match full stream exactly");
}

/// `cf4 history --find` (and the window's search) reads no compaction: a harness's summary
/// repeats what was said. The paged history, unsearched, keeps it (`BFR-06`).
#[tokio::test]
async fn history_find_skips_compactions_in_text_and_items() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let task = rt.board.ledger().task_add(p.id, "Fix", "Fix the parser.", 1).unwrap();
    rt.board.ledger().task_set_assignee(task.id, Some(w1.id), 1).unwrap();
    rt.board.ledger().task_set_state(task.id, cf_proto::TaskState::Working, 1).unwrap();
    rt.board.ledger().conversation_set(w1.id, Some(task.id), "mock", "sess-w1", 100).unwrap();
    let lines = [
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Summary,
            text: "Summary: the parser was fixed.".into(),
            at_ms: Some(110),
        },
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Agent,
            text: "The parser is fixed.".into(),
            at_ms: Some(120),
        },
    ];
    let copy = cf_ledger::SaidCopy {
        member_id: w1.id,
        harness: "mock",
        conversation: "sess-w1",
        lines: Some(&lines),
        from_start: true,
        missing: None,
    };
    rt.board.ledger().said_copy(&copy, 130).unwrap();
    let history = |find: Option<&str>| {
        let call = BoardCall::History {
            message_id: None,
            of: Some("w1".into()),
            page: None,
            find: find.map(str::to_owned),
            tools: false,
            before: None,
            limit: Some(50),
        };
        let BoardReply::History { text, items, .. } = rt.handle(None, Some("p"), None, None, call).unwrap() else {
            panic!("expected History reply");
        };
        (text, items)
    };
    let compaction = |items: &[cf_proto::HistoryItemView]| {
        items.iter().any(|item| item.kind == cf_proto::HistoryItemKind::Compaction)
    };

    let (text, items) = history(None);
    assert!(text.contains("Summary: the parser was fixed."), "{text}");
    assert!(compaction(&items));

    let (text, items) = history(Some("parser"));
    assert!(text.contains("The parser is fixed.") && !text.contains("Summary:"), "{text}");
    assert!(!compaction(&items) && items.iter().any(|item| item.text.contains("The parser is fixed.")));
}

fn by_message(id: i64, of: Option<&str>) -> BoardCall {
    BoardCall::History {
        message_id: Some(format!("m-{id}")),
        of: of.map(str::to_owned),
        page: None,
        find: None,
        tools: false,
        before: None,
        limit: None,
    }
}

#[tokio::test]
async fn history_recovers_a_whole_question_even_after_task_deletion() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, NOW).unwrap();
    let chief = Caller::Member(chief);
    let task = rt.board.task_new_given(&chief, &p, "First", "Brief", "w1").unwrap();
    let worker = Caller::Member(worker);
    rt.board.inbox(&worker, &p).unwrap();
    let body = format!("T-{} {}\nlast line", task.id, "λ".repeat(650));
    let msg = rt.board.ask(&worker, Some(task.id), &body).unwrap();
    rt.board.inbox(&chief, &p).unwrap();
    let check = |pass, of| {
        let reply = rt.handle(pass, Some("p"), None, None, by_message(msg.id, of)).unwrap();
        let BoardReply::History { text, items, page: 1, pages: 1, earlier: None } = reply else {
            panic!("expected one message");
        };
        assert!(text.contains(&format!("m-{} from @w1", msg.id)), "{text}");
        assert!(text.ends_with(&body));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, format!("m-{}", msg.id));
        assert_eq!(items[0].text, body);
    };
    check(Some("rg-chief"), None);
    rt.board.task_cancel(&chief, &p, task.id, None).unwrap();
    rt.board.task_delete(&Caller::Person, &p, task.id).unwrap();
    check(Some("rg-chief"), None);
    check(None, Some("chief"));
    check(None, None);
    let id = format!("T-{}", task.id);
    let error = rt.handle(None, Some("p"), None, None, BoardCall::TaskShow { task_id: Some(id.clone()) }).unwrap_err();
    assert!(matches!(error, BoardError::NotFound(_)));
    assert_eq!(
        error.to_string(),
        format!("{id} is not on this board (if deleted, search history for \"{id}\" and read by message_id)")
    );
}

#[tokio::test]
async fn history_by_id_keeps_unread_private_withheld_and_sibling_messages_hidden() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None, None);
    let advisor = member_on(&rt, &p, "advisor", MemberRole::Counsel, "mock", None, None);
    let sibling = member_on(&rt, &p, "sibling", MemberRole::Counsel, "mock", None, None);
    let ledger = rt.board.ledger();
    ledger.run_grant_issue("rg-chief", chief.id, None, 1, NOW).unwrap();
    ledger.run_grant_issue("rg-sibling", sibling.id, None, 1, NOW).unwrap();
    let hidden = |id, pass, of| {
        let error = rt.handle(pass, Some("p"), None, None, by_message(id, of)).unwrap_err();
        assert!(matches!(error, BoardError::NotFound(_)));
        assert_eq!(error.to_string(), format!("m-{id} is not in the Chief's history"));
    };
    hidden(999, Some("rg-chief"), None);
    let private = rt.board.say(&Caller::Person, &p, "advisor", "private").unwrap();
    ledger.mark_read(&[private.id], NOW).unwrap();
    hidden(private.id, Some("rg-chief"), None);
    let incoming = rt.board.say(&Caller::Person, &p, "chief", "incoming").unwrap();
    hidden(incoming.id, Some("rg-chief"), None);
    assert!(ledger.message(incoming.id).unwrap().unwrap().read_at_ms.is_none());
    rt.board.inbox(&Caller::Member(chief), &p).unwrap();
    rt.handle(Some("rg-chief"), Some("p"), None, None, by_message(incoming.id, None)).unwrap();
    ledger.message_set_withheld(incoming.id, Some(cf_proto::Withheld::Replaced)).unwrap();
    hidden(incoming.id, Some("rg-chief"), None);

    let advisor = Caller::Member(advisor);
    let draft = rt.board.say(&advisor, &p, "chief", "private draft").unwrap();
    hidden(draft.id, Some("rg-chief"), None);
    hidden(draft.id, None, Some("chief"));
    rt.board.message_decline(&Caller::Person, &p, draft.id, None).unwrap();
    hidden(draft.id, Some("rg-chief"), None);
    hidden(draft.id, None, Some("chief"));
    let sent = rt.board.say(&advisor, &p, "chief", "approved").unwrap();
    rt.board.message_approve(&Caller::Person, &p, sent.id, None).unwrap();
    ledger.mark_read(&[sent.id], NOW).unwrap();
    hidden(sent.id, Some("rg-sibling"), Some("chief"));

    let other = project_of(&rt, tmp.path(), "other");
    let error = rt.handle(None, Some(&other.slug), None, None, by_message(sent.id, None)).unwrap_err();
    assert!(matches!(error, BoardError::NotFound(_)));
    assert_eq!(error.to_string(), format!("m-{} is not in the project's history", sent.id));
}

#[tokio::test]
async fn history_by_message_excludes_search_tools_and_paging() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    project_of(&rt, tmp.path(), "p");
    for i in 0..5 {
        let call = BoardCall::History {
            message_id: Some("m-1".into()),
            of: None,
            find: (i == 0).then(|| "words".into()),
            page: (i == 1).then_some(1),
            tools: i == 2,
            before: (i == 3).then(|| "m-9".into()),
            limit: (i == 4).then_some(1),
        };
        let error = rt.handle(None, Some("p"), None, None, call).unwrap_err();
        assert!(matches!(error, BoardError::Refused(_)));
        assert!(error.to_string().contains("message_id cannot be combined"));
    }
}
