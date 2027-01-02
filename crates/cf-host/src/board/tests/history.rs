//! A worker's history over its archived and active tasks, and tasks continued with `--after`.

use cf_ledger::Sayer;

use super::threads::{copied_said, forked};
use super::*;

#[tokio::test]
async fn a2_16_worker_history_reads_archived_and_active_tasks_with_cursor_pagination() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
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
            checks: None,
            specs: None,
            blind: false,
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
                participant: None,
                dialogue: false,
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
                participant: None,
                dialogue: false,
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
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);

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
            checks: None,
            specs: None,
            blind: false,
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
            checks: None,
            specs: None,
            blind: false,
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
                participant: None,
                dialogue: false,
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
                    participant: None,
                    dialogue: false,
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
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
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
            participant: None,
            dialogue: false,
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
        participant: None,
        dialogue: false,
    }
}

#[tokio::test]
async fn history_recovers_a_whole_question_even_after_task_deletion() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, NOW).unwrap();
    let chief = Caller::Member(chief);
    let task = rt.board.task_new_given(&Caller::Person, &p, "First", "Brief", "w1").unwrap();
    let worker = Caller::Member(worker);
    rt.board.inbox(&worker, &p).unwrap();
    let body = format!("T-{} {}\nlast line", task.id, "λ".repeat(650));
    let msg = rt.board.ask(&worker, Some(task.id), &body).unwrap();
    rt.board.inbox(&chief, &p).unwrap();
    let id = format!("T-{}", task.id);
    // Read by its id, it is about its task, deleted since or not (`m-3480`).
    let check = |pass, of| {
        let reply = rt.handle(pass, Some("p"), None, None, by_message(msg.id, of)).unwrap();
        let BoardReply::History { text, items, page: 1, pages: 1, earlier: None } = reply else {
            panic!("expected one message");
        };
        assert!(text.contains(&format!("m-{} from @w1", msg.id)), "{text}");
        assert!(text.contains(&format!(" on {id} (read): ")), "{text}");
        assert!(text.ends_with(&body));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, format!("m-{}", msg.id));
        assert_eq!(items[0].text, body);
        assert_eq!(items[0].meta.as_ref().and_then(|meta| meta.task_id.clone()), Some(id.clone()));
    };
    check(Some("rg-chief"), None);
    // The worker's conversation of the task, ended with it, is of the task in its history.
    let worker_id = rt.board.ledger().member_by_name(p.id, "w1").unwrap().unwrap().id;
    rt.board.ledger().conversation_set(worker_id, Some(task.id), "mock", "sess-w1-first", NOW).unwrap();
    rt.board.task_cancel(&chief, &p, task.id, None).unwrap();
    rt.board.task_delete(&Caller::Person, &p, task.id).unwrap();
    check(Some("rg-chief"), None);
    check(None, Some("chief"));
    check(None, None);
    let worker_history = BoardCall::History {
        message_id: None,
        of: Some("w1".to_owned()),
        page: None,
        find: None,
        tools: false,
        before: None,
        limit: None,
        participant: None,
        dialogue: false,
    };
    let BoardReply::History { text, .. } = rt.handle(None, Some("p"), None, None, worker_history).unwrap() else {
        panic!("expected w1's history");
    };
    assert!(text.contains(&format!("── w1 ({id}) on mock, ")), "{text}");
    // Not on the board: the person, who reads the log, is pointed at it by the task's id.
    let show = || BoardCall::TaskShow { task_id: Some(id.clone()) };
    let error = rt.handle(None, Some("p"), None, None, show()).unwrap_err();
    assert!(matches!(error, BoardError::NotFound(_)));
    assert_eq!(
        error.to_string(),
        format!("{id} is not on this board (if deleted, its messages are still in the project's message log: read it by task {id})")
    );
    let error = rt.handle(Some("rg-chief"), Some("p"), None, None, show()).unwrap_err();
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
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let advisor = member_on(&rt, &p, "advisor", MemberRole::Counsel, "mock", None);
    let sibling = member_on(&rt, &p, "sibling", MemberRole::Counsel, "mock", None);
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
    rt.board.message_approve(&Caller::Person, &p, sent.id, None, None).unwrap();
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
    project_with_chief(&rt, tmp.path(), "p");
    for i in 0..5 {
        let call = BoardCall::History {
            message_id: Some("m-1".into()),
            of: None,
            find: (i == 0).then(|| "words".into()),
            page: (i == 1).then_some(1),
            tools: i == 2,
            before: (i == 3).then(|| "m-9".into()),
            limit: (i == 4).then_some(1),
            participant: None,
            dialogue: false,
        };
        let error = rt.handle(None, Some("p"), None, None, call).unwrap_err();
        assert!(matches!(error, BoardError::Refused(_)));
        assert!(error.to_string().contains("message_id cannot be combined"));
    }
}

mod delayed_export {
    use super::*;
    use cf_harness::record::{Entry, RecordAt, RecordPlace, Who};
    use std::sync::mpsc;
    use tokio::sync::mpsc as signals;

    const LIMIT: Duration = Duration::from_secs(10);
    const WORDS: [&str; 2] = ["Keep the blue label.", "Blue label retained."];

    struct Export(signals::UnboundedSender<(String, mpsc::Sender<()>)>);

    impl Harness for Export {
        fn id(&self) -> &'static str {
            "export"
        }

        fn flags(&self) -> &'static [Flag] {
            &[]
        }

        fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
            LaunchSpec { conversation: Named::FromItsRecord, ..MockHarness("export").launch(member) }
        }

        fn record_at(&self, place: &RecordPlace<'_>, _: &str) -> Result<RecordAt, String> {
            Ok(RecordAt::File(place.launch_dir.unwrap().with_extension("export")))
        }

        fn record_names(&self, text: &str) -> Result<Option<String>, String> {
            Ok(text.lines().next().map(str::to_owned))
        }

        fn record_entries(&self, text: &str) -> Vec<Entry> {
            text.lines()
                .skip(1)
                .zip([(Who::Person, 110), (Who::Agent, 120)])
                .map(|(line, (who, at))| Entry { who, text: line.into(), at_ms: Some(at) })
                .collect()
        }

        fn session_log(&self, launch_dir: &Path) -> Option<PathBuf> {
            Some(launch_dir.join("wire"))
        }

        fn session_in_log(&self, end: &str) -> Option<String> {
            let name = end.lines().find_map(|line| line.strip_prefix("session ")).map(str::to_owned);
            if !matches!(end, "session X\nfinished" | "session Y\nfinished" | "starting") {
                return name;
            }
            let (release, wait) = mpsc::channel();
            self.0.send((end.into(), release)).unwrap();
            wait.recv_timeout(LIMIT).unwrap();
            name
        }
    }

    #[test]
    fn failed_resume_cannot_be_undone_by_a_delayed_export() {
        // Queue a fence behind each production spawn_blocking lookup on the sole blocking
        // thread. Observe its writes before History can refresh them or the retry can run.
        let runtime =
            tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
        runtime.block_on(async {
            let tmp = tempfile::tempdir().unwrap();
            let clock = Arc::new(ManualClock::at(100));
            let (signal, mut ready) = signals::unbounded_channel();
            let harness = Arc::new(Export(signal));
            let rt = make_runtime_with(tmp.path(), clock.clone(), vec![harness.clone()]);
            let p = project_of(&rt, tmp.path(), "p");
            let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "export", None);
            let key = PaneKey::own(chief.id);
            let launch = rt.launch_dir(&p, &chief, key);
            let wire = launch.join("wire");
            let export = launch.with_extension("export");
            let ledger = rt.board.ledger();
            let current = || ledger.conversation_of(chief.id, None).unwrap();
            let finish = |release: mpsc::Sender<()>| {
                let (done, fence) = mpsc::channel();
                runtime.spawn_blocking(move || done.send(()).unwrap());
                release.send(()).unwrap();
                fence.recv_timeout(LIMIT).unwrap();
                (current(), ledger.conversation_began(chief.id, None).unwrap())
            };

            // Original standing seat after the turn-start log callback, before any copy.
            std::fs::create_dir_all(&launch).unwrap();
            std::fs::write(&wire, "session X").unwrap();
            let name = crate::history::name_in_log(harness.as_ref(), &launch).unwrap();
            std::fs::write(&wire, "session X\nfinished").unwrap();
            std::fs::write(&export, format!("X\n{}", WORDS.join("\n"))).unwrap();
            ledger.run_grant_issue("rg-X", chief.id, None, 1, 100).unwrap();
            let mut live = dummy_live_pane("old", "rg-X", Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
            live.has_read = true;
            live.session_used = true;
            live.started_on.0 = "export".into();
            live.launch_dir = launch.clone();
            live.named_by_its_record = Some((None, "export".into()));
            rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
            ledger.conversation_set(chief.id, None, "export", &name, 100).unwrap();
            ledger.conversation_launched(chief.id, None, Some("original"), Some("high"), 100).unwrap();
            rt.name_from_its_record_soon(
                key,
                None,
                "export".into(),
                (Some("original".into()), Some("high".into())),
                NamedIn::Record,
            );
            let (log, first) = tokio::time::timeout(LIMIT, ready.recv()).await.unwrap().unwrap();
            assert_eq!(log, "session X\nfinished");
            rt.pane_ended(key, "old");
            clock.advance(900);
            rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
            let pane = {
                let slots = rt.slots();
                let live = slots[&key].live.as_ref().unwrap();
                assert_eq!(live.took_up.as_ref().unwrap().name, "X");
                assert!(!live.telling.idle_seen());
                live.pane_id.clone()
            };
            clock.advance(60_000);
            rt.pane_ended(key, &pane);
            rt.start_as_new(key);
            {
                // Keep the new seat live through the retry despite the mock program's exit.
                let mut slots = rt.slots();
                let live = slots.get_mut(&key).unwrap().live.as_mut().unwrap();
                assert!(live.took_up.is_none());
                assert_eq!(live.named_by_its_record, Some((None, "export".into())));
                live.pane_id = "fresh".into();
            }
            assert!(export.is_file() && !wire.exists());
            assert_eq!(current(), None);
            assert!(ledger.said_of(chief.id).unwrap().is_empty());
            clock.advance(60_000);
            let after_first = finish(first);
            std::fs::write(&wire, "starting").unwrap();
            let (log, retry) = tokio::time::timeout(LIMIT, ready.recv()).await.unwrap().unwrap();
            assert_eq!(log, "starting");
            // A newer turn names Y after the delayed pass checked the wire.
            clock.advance(60_000);
            std::fs::write(&wire, "session Y").unwrap();
            let newer = crate::history::name_in_log(harness.as_ref(), &launch).unwrap();
            rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap().session_used = true;
            ledger.conversation_set(chief.id, None, "export", &newer, 181_000).unwrap();
            ledger.conversation_launched(chief.id, None, Some("fresh"), None, 181_000).unwrap();
            clock.advance(60_000);
            let after_retry = finish(retry);
            let earlier = ledger.earlier_conversations(chief.id).unwrap();
            let saved = ledger.said_of(chief.id).unwrap();
            let call = BoardCall::History {
                message_id: None,
                of: Some("chief".into()),
                page: None,
                find: None,
                tools: false,
                before: None,
                limit: Some(50),
                participant: None,
                dialogue: false,
            };
            let BoardReply::History { text, items, .. } = rt.handle(None, Some("p"), None, None, call).unwrap() else {
                panic!("expected History")
            };
            assert_eq!(
                (after_first, after_retry),
                ((None, None), (Some(("export".into(), "Y".into())), Some(181_000))),
                "earlier {earlier:?}, saved {saved:?}, History {text}"
            );
            assert_eq!(earlier.len(), 1);
            let old = &earlier[0];
            assert_eq!((old.harness.as_str(), old.name.as_deref()), ("export", Some("X")));
            assert_eq!((old.model.as_deref(), old.effort.as_deref()), (Some("original"), Some("high")));
            assert_eq!((old.began_at_ms, old.ended_at_ms), (Some(100), 61_000));
            let headings: Vec<_> = items.iter().enumerate().filter(|(_, i)| i.text.starts_with("── ")).collect();
            let [(a, before), (b, now)] = headings[..] else { panic!("expected earlier and current headings: {text}") };
            assert_eq!(text.lines().filter(|line| line.starts_with("── ")).count(), 2);
            assert!(before.text.contains(&format!(
                "{} to {}",
                cf_engine::history::utc(100),
                cf_engine::history::utc(61_000)
            )));
            assert!(before.text.contains("original · high") && now.text.contains(", now"));
            let section = text.split_once(&before.text).unwrap().1.split_once(&now.text).unwrap().0;
            for word in WORDS {
                assert_eq!(text.matches(word).count(), 1);
                assert!(section.contains(word));
                assert_eq!(items.iter().filter(|i| i.text == word).count(), 1);
                assert!(items[a + 1..b].iter().any(|i| i.text == word));
            }
        });
    }

    #[test]
    fn live_log_and_export_keep_captured_words_and_only_the_authorized_turn_can_rename() {
        let runtime =
            tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
        runtime.block_on(async {
            let tmp = tempfile::tempdir().unwrap();
            let clock = Arc::new(ManualClock::at(100));
            let (signal, mut ready) = signals::unbounded_channel();
            let rt = make_runtime_with(tmp.path(), clock.clone(), vec![Arc::new(Export(signal))]);
            let p = project_of(&rt, tmp.path(), "p");
            let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "export", None);
            let key = PaneKey::own(chief.id);
            let launch = rt.launch_dir(&p, &chief, key);
            let wire = launch.join("wire");
            let export = launch.with_extension("export");
            std::fs::create_dir_all(&launch).unwrap();
            let ledger = rt.board.ledger();
            ledger.run_grant_issue("rg-live", chief.id, None, 1, 100).unwrap();
            let mut live = dummy_live_pane("live", "rg-live", Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
            live.session_used = true;
            live.started_on.0 = "export".into();
            live.launch_dir = launch;
            live.named_by_its_record = Some((None, "export".into()));
            rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
            let schedule = |source| {
                rt.name_from_its_record_soon(key, None, "export".into(), (Some("original".into()), None), source)
            };
            let finish = |release: mpsc::Sender<()>| {
                let (done, fence) = mpsc::channel();
                runtime.spawn_blocking(move || done.send(()).unwrap());
                release.send(()).unwrap();
                fence.recv_timeout(LIMIT).unwrap();
                ledger.conversation_of(chief.id, None).unwrap().unwrap().1
            };
            let saved = |name: &str| {
                ledger
                    .said_of(chief.id)
                    .unwrap()
                    .into_iter()
                    .find(|c| c.conversation == name)
                    .unwrap()
                    .lines
                    .into_iter()
                    .map(|l| l.text)
                    .collect::<Vec<_>>()
            };

            std::fs::write(&wire, "session X\nfinished").unwrap();
            schedule(NamedIn::Log);
            let (_, gate) = tokio::time::timeout(LIMIT, ready.recv()).await.unwrap().unwrap();
            // The turn can end and queue its export before the log has committed X.
            std::fs::write(&export, format!("X\n{}", WORDS.join("\n"))).unwrap();
            schedule(NamedIn::Record);
            assert_eq!(finish(gate), "X");
            let (_, gate) = tokio::time::timeout(LIMIT, ready.recv()).await.unwrap().unwrap();
            std::fs::write(&export, "Y\nNew words").unwrap();
            assert_eq!(finish(gate), "X");
            assert_eq!(saved("X"), WORDS);

            // A real /new on the same live launch. The log does not yet name it.
            clock.advance(100);
            std::fs::write(&wire, "starting").unwrap();
            schedule(NamedIn::Record);
            let (_, gate) = tokio::time::timeout(LIMIT, ready.recv()).await.unwrap().unwrap();
            std::fs::write(&export, "Z\nOther words").unwrap();
            assert_eq!(finish(gate), "Y");
            assert_eq!(saved("Y"), ["New words"]);

            // Neither the previous turn's delayed log nor an export from a revoked
            // grant can change the name or archive this session.
            std::fs::write(&wire, "session X\nfinished").unwrap();
            schedule(NamedIn::Log);
            let (_, gate) = tokio::time::timeout(LIMIT, ready.recv()).await.unwrap().unwrap();
            rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap().refusal_seq += 1;
            assert_eq!(finish(gate), "Y");
            std::fs::write(&wire, "starting").unwrap();
            schedule(NamedIn::Record);
            let (_, gate) = tokio::time::timeout(LIMIT, ready.recv()).await.unwrap().unwrap();
            ledger.run_grant_revoke_token("rg-live", 300).unwrap();
            assert_eq!(finish(gate), "Y");
            assert_eq!(ledger.conversation_began(chief.id, None).unwrap(), Some(200));
            let earlier = ledger.earlier_conversations(chief.id).unwrap();
            assert_eq!(earlier.len(), 1);
            assert_eq!(earlier[0].name.as_deref(), Some("X"));
            assert_eq!(ledger.said_of(chief.id).unwrap().len(), 2);
        });
    }

    #[test]
    fn a_log_that_finishes_during_an_export_publishes_the_original_snapshot() {
        let runtime =
            tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(2).build().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let (rt, member) = runtime.block_on(async {
            let (signal, mut ready) = signals::unbounded_channel();
            let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(100)), vec![Arc::new(Export(signal))]);
            let p = project_of(&rt, tmp.path(), "p");
            let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "export", None);
            let key = PaneKey::own(chief.id);
            let launch = rt.launch_dir(&p, &chief, key);
            let wire = launch.join("wire");
            let export = launch.with_extension("export");
            std::fs::create_dir_all(&launch).unwrap();
            std::fs::write(&wire, "session X\nfinished").unwrap();
            std::fs::write(&export, format!("X\n{}", WORDS.join("\n"))).unwrap();
            let ledger = rt.board.ledger();
            ledger.run_grant_issue("rg-both", chief.id, None, 1, 100).unwrap();
            let mut live = dummy_live_pane("live", "rg-both", Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
            live.started_on.0 = "export".into();
            live.launch_dir = launch;
            live.named_by_its_record = Some((None, "export".into()));
            rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
            let schedule = |source| rt.name_from_its_record_soon(key, None, "export".into(), (None, None), source);
            schedule(NamedIn::Log);
            let (_, log) = tokio::time::timeout(LIMIT, ready.recv()).await.unwrap().unwrap();
            schedule(NamedIn::Record);
            let (_, record) = tokio::time::timeout(LIMIT, ready.recv()).await.unwrap().unwrap();
            std::fs::write(&export, "Y\nUnrelated").unwrap();
            let (done, fence) = mpsc::channel();
            runtime.spawn_blocking(move || done.send(()).unwrap());
            log.send(()).unwrap();
            fence.recv_timeout(LIMIT).unwrap();
            assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), Some(("export".into(), "X".into())));
            record.send(()).unwrap();
            (rt, chief.id)
        });
        // Both readers have finished before checking the store. No History refresh.
        drop(runtime);
        let saved = rt.board.ledger().said_of(member).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].conversation, "X");
        assert_eq!(saved[0].lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), WORDS);
    }

    #[test]
    fn next_turn_naming_the_same_session_keeps_the_first_captured_export() {
        next_turn_after_capture("X", false);
    }

    #[test]
    fn next_turn_naming_another_session_cannot_claim_the_first_captured_export() {
        next_turn_after_capture("Y", false);
    }

    #[test]
    fn next_turn_naming_with_two_outstanding_exports_preserves_capture_order() {
        next_turn_after_capture("X", true);
    }

    fn next_turn_after_capture(next: &str, rewrite: bool) {
        let runtime =
            tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(2).build().unwrap();
        runtime.block_on(async {
            let tmp = tempfile::tempdir().unwrap();
            let clock = Arc::new(ManualClock::at(100));
            let (signal, mut ready) = signals::unbounded_channel();
            let rt = make_runtime_with(tmp.path(), clock.clone(), vec![Arc::new(Export(signal))]);
            let p = project_of(&rt, tmp.path(), "p");
            let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "export", None);
            let key = PaneKey::own(chief.id);
            let launch = rt.launch_dir(&p, &chief, key);
            let wire = launch.join("wire");
            let export = launch.with_extension("export");
            std::fs::create_dir_all(&launch).unwrap();
            let ledger = rt.board.ledger();
            ledger.run_grant_issue("rg-live", chief.id, None, 1, 100).unwrap();
            let mut live = dummy_live_pane("live", "rg-live", Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
            live.started_on.0 = "export".into();
            live.started_on.1.model = Some("original".into());
            live.started_on.1.effort = Some("high".into());
            live.launch_dir = launch;
            live.named_by_its_record = Some((None, "export".into()));
            rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
            let report = |state| rt.reported(key, "live", Some((state, None)));
            let current = || ledger.conversation_of(chief.id, None).unwrap();

            // Occupy one blocking thread so a fence on the other proves callback completion.
            let park = || {
                let (release, wait) = mpsc::channel();
                let (started, fence) = mpsc::channel();
                runtime.spawn_blocking(move || {
                    started.send(()).unwrap();
                    wait.recv_timeout(LIMIT).unwrap();
                });
                fence.recv_timeout(LIMIT).unwrap();
                release
            };
            let finish = |gate: mpsc::Sender<()>| {
                let (done, fence) = mpsc::channel();
                runtime.spawn_blocking(move || done.send(()).unwrap());
                gate.send(()).unwrap();
                fence.recv_timeout(LIMIT).unwrap();
            };
            let spare = park();
            std::fs::write(&wire, "starting").unwrap();
            report(ProgramState::Working);
            let (end, log) = tokio::time::timeout(LIMIT, ready.recv()).await.unwrap().unwrap();
            assert_eq!(end, "starting");
            finish(log);
            assert_eq!(current(), None);

            std::fs::write(&export, format!("X\n{}", WORDS.join("\n"))).unwrap();
            report(ProgramState::Idle);
            // Record reaches session_in_log only after reading and naming the snapshot.
            let (end, record) = tokio::time::timeout(LIMIT, ready.recv()).await.unwrap().unwrap();
            assert_eq!(end, "starting");
            spare.send(()).unwrap();
            clock.advance(60_000);
            let named = format!("session {next}\nfinished");
            std::fs::write(&wire, &named).unwrap();
            report(ProgramState::Working);
            let (end, log) = tokio::time::timeout(LIMIT, ready.recv()).await.unwrap().unwrap();
            assert_eq!(end, named);
            if rewrite {
                // The first export finishes while the next log is still reading.
                // That turn also exports X before the log registers it.
                finish(record);
                assert_eq!(current(), None);
                assert!(ledger.said_of(chief.id).unwrap().is_empty());
                std::fs::write(&export, format!("X\n{}\nUpdated.", WORDS[0])).unwrap();
                report(ProgramState::Idle);
                let (end, second) = tokio::time::timeout(LIMIT, ready.recv()).await.unwrap().unwrap();
                assert_eq!(end, named);
                std::fs::remove_file(&export).unwrap();
                std::fs::remove_file(&wire).unwrap();
                finish(log);
                let spare = park();
                finish(second);
                spare.send(()).unwrap();
                assert_eq!(current(), Some(("export".into(), "X".into())));
                let saved = ledger.said_of(chief.id).unwrap();
                assert_eq!(saved.len(), 1);
                assert_eq!(saved[0].conversation, "X");
                assert_eq!(
                    saved[0].lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
                    [WORDS[0], WORDS[1], "Updated."]
                );
                return;
            }
            finish(log);
            let check_launch = || {
                assert_eq!(current(), Some(("export".into(), next.into())));
                assert_eq!(ledger.conversation_began(chief.id, None).unwrap(), Some(60_100));
                let runs = ledger.conversation_launched_on(chief.id, None).unwrap().unwrap();
                assert_eq!(
                    (runs.model.as_deref(), runs.effort.as_deref(), runs.at_ms),
                    (Some("original"), Some("high"), 60_100)
                );
                assert!(ledger.earlier_conversations(chief.id).unwrap().is_empty());
            };
            check_launch();
            let spare = park();
            clock.advance(60_000);
            finish(record);
            spare.send(()).unwrap();
            check_launch();

            let saved = ledger.said_of(chief.id).unwrap();
            let raw: Vec<_> = saved
                .iter()
                .filter(|c| c.conversation == next)
                .flat_map(|c| c.lines.iter().map(|l| l.text.as_str()))
                .collect();
            std::fs::remove_file(&export).unwrap();
            std::fs::remove_file(&wire).unwrap();
            let call = BoardCall::History {
                message_id: None,
                of: Some("chief".into()),
                page: None,
                find: None,
                tools: false,
                before: None,
                limit: Some(50),
                participant: None,
                dialogue: false,
            };
            let BoardReply::History { text, items, .. } = rt.handle(None, Some("p"), None, None, call).unwrap() else {
                panic!("expected History")
            };
            let headings: Vec<_> = text.lines().filter(|l| l.starts_with("── ")).collect();
            assert_eq!(headings.len(), 1);
            assert!(headings[0].ends_with(&format!(", now, since {} ──", cf_engine::history::utc(60_100))));
            let titles: Vec<_> = items.iter().filter(|i| i.text.starts_with("── ")).map(|i| i.text.as_str()).collect();
            assert_eq!(titles, headings);
            let counts =
                WORDS.map(|word| (text.matches(word).count(), items.iter().filter(|i| i.text == word).count()));
            if next != "X" {
                assert!(raw.is_empty(), "X credited to {next}: {raw:?}");
                assert_eq!(counts, [(0, 0); 2]);
                return;
            }
            assert_eq!((raw, counts), (WORDS.to_vec(), [(1, 1); 2]), "History {text}");
            assert_eq!(saved.len(), 1);

            // Stop halfway through turn two. Neither a record nor a matching
            // wire can rescue the session when the new launch tries to resume.
            rt.pane_ended(key, "live");
            assert!(!export.exists() && !wire.exists());
            rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
            assert_eq!(current(), None);
            let earlier = ledger.earlier_conversations(chief.id).unwrap();
            let [old] = earlier.as_slice() else { panic!("expected X once: {earlier:?}") };
            assert_eq!((old.harness.as_str(), old.name.as_deref()), ("export", Some("X")));
            assert_eq!((old.model.as_deref(), old.effort.as_deref()), (Some("original"), Some("high")));
            assert_eq!((old.began_at_ms, old.ended_at_ms), (Some(60_100), 120_100));
            assert!(!old.cut && old.task_id.is_none());
            clock.advance(60_000);
            ledger.conversation_set(chief.id, None, "export", "Y", 180_100).unwrap();
            ledger.conversation_launched(chief.id, None, Some("fresh"), None, 180_100).unwrap();

            // Both old logs and the original export retry. On the one available
            // thread a fence after the third callback covers all three.
            let before = ledger.said_of(chief.id).unwrap();
            let spare = park();
            std::fs::write(&wire, "starting").unwrap();
            std::fs::write(&export, "X\nStale rewrite").unwrap();
            for i in 0..3 {
                let (end, retry) = tokio::time::timeout(LIMIT, ready.recv()).await.unwrap().unwrap();
                assert_eq!(end, "starting");
                if i == 2 {
                    finish(retry);
                } else {
                    retry.send(()).unwrap();
                }
            }
            spare.send(()).unwrap();
            std::fs::remove_file(&export).unwrap();
            std::fs::remove_file(&wire).unwrap();
            assert_eq!(current(), Some(("export".into(), "Y".into())));
            assert_eq!(ledger.conversation_began(chief.id, None).unwrap(), Some(180_100));
            assert_eq!(ledger.earlier_conversations(chief.id).unwrap(), earlier);
            assert_eq!(ledger.said_of(chief.id).unwrap(), before);
            let call = BoardCall::History {
                message_id: None,
                of: Some("chief".into()),
                page: None,
                find: None,
                tools: false,
                before: None,
                limit: Some(50),
                participant: None,
                dialogue: false,
            };
            let BoardReply::History { text, items, .. } = rt.handle(None, Some("p"), None, None, call).unwrap() else {
                panic!("expected History")
            };
            let headings: Vec<_> = items.iter().enumerate().filter(|(_, i)| i.text.starts_with("── ")).collect();
            let [(a, old), (b, now)] = headings[..] else { panic!("expected earlier and current headings: {text}") };
            assert_eq!(text.lines().filter(|l| l.starts_with("── ")).count(), 2);
            assert!(old.text.contains("original · high") && now.text.contains(", now"));
            assert!(old.text.contains(&format!(
                "{} to {}",
                cf_engine::history::utc(60_100),
                cf_engine::history::utc(120_100)
            )));
            let section = text.split_once(&old.text).unwrap().1.split_once(&now.text).unwrap().0;
            for word in WORDS {
                assert_eq!(text.matches(word).count(), 1);
                assert!(section.contains(word));
                assert_eq!(items.iter().filter(|i| i.text == word).count(), 1);
                assert!(items[a + 1..b].iter().any(|i| i.text == word));
            }
        });
    }
}

/// The Chief of a fork reads what was said in the source first, under a heading that names it, and then its own
/// conversation, with the hand-over in it. The Chief's words to the Coordinator are found by the Chief's name.
#[tokio::test]
async fn a_forks_history_begins_with_what_was_said_in_its_source() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let source = project_of(&rt, tmp.path(), "site");
    let ledger = rt.board.ledger();
    let boss = member_on(&rt, &source, "boss", MemberRole::Chief, "mock", None);
    let lead = member_on(&rt, &source, "lead", MemberRole::Counsel, "mock", None);
    ledger.member_set_consensus(lead.id, true, false).unwrap();
    ledger.conversation_set(boss.id, None, "mock", "of-boss", 60_000).unwrap();
    ledger.conversation_launched(boss.id, None, Some("Opus"), Some("high"), 60_000).unwrap();
    copied_said(&rt, &boss, ("mock", "of-boss"), &[(Sayer::Person, "Add refunds.")], 120_000, None);
    for (from, body) in [(Party::Member(boss.id), "Ask about refunds."), (Party::Person, "And keep it short.")] {
        let message = cf_ledger::NewMessage {
            project_id: source.id,
            to: Party::Member(lead.id),
            from,
            task_id: None,
            kind: cf_proto::MessageKind::Note,
            body,
            reply_to: None,
            subject_member_id: None,
        };
        let message = ledger.message_add(&message, NOW).unwrap();
        ledger.mark_read(&[message.id], NOW).unwrap();
    }

    let fork = forked(&rt, &source, "Billing");
    let keeper = ledger.member_by_name(fork.id, "boss").unwrap().unwrap();
    ledger.run_grant_issue("rg-boss", keeper.id, None, 1, NOW).unwrap();
    ledger.conversation_set(keeper.id, None, "mock", "of-the-fork", NOW).unwrap();
    let reads = |pass: Option<&str>, of: Option<&str>, participant: Option<&str>| {
        let call = BoardCall::History {
            message_id: None,
            of: of.map(str::to_owned),
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: None,
            participant: participant.map(str::to_owned),
            dialogue: false,
        };
        let BoardReply::History { text, items, .. } = rt.handle(pass, Some(&fork.slug), None, None, call).unwrap()
        else {
            panic!("expected History");
        };
        (text, items)
    };

    // Its hand-over shows in its own history once it is read.
    rt.board.inbox(&Caller::Member(keeper), &fork).unwrap();
    let (text, items) = reads(Some("rg-boss"), None, None);
    let heading =
        format!("── the Chief on mock (Opus · high), 1970-01-01 00:01 UTC to {}", cf_engine::history::utc(NOW));
    let kept = format!(
        "{heading}, in \"site\" before this thread was forked ──\n(kept as it was then: T-<n> and m-<n> in it are that thread's and cannot be opened here)\n\n\
         The person: Add refunds.\n\n── the Chief on mock, now, since "
    );
    assert!(text.contains(&kept), "{text}");
    let origin = |item: &cf_proto::HistoryItemView| item.meta.as_ref().and_then(|meta| meta.origin_thread.clone());
    let [first, asked, now, handed] = &items[..] else { panic!("{items:?}") };
    // The window is given the thread apart from the heading.
    assert_eq!((first.text.as_str(), origin(first).as_deref()), (&*format!("{heading} ──"), Some("site")));
    assert_eq!((asked.text.as_str(), origin(now)), ("Add refunds.", None));
    assert!(handed.text.starts_with("You are the Chief of a new thread, forked from \"site\""), "{handed:?}");

    for (participant, theirs, others) in
        [("boss", "The Chief: Ask about refunds.", "keep it short"), ("user", "keep it short", "Ask about refunds.")]
    {
        let (text, _) = reads(None, Some("lead"), Some(participant));
        assert!(text.contains(theirs) && !text.contains(others), "{participant}: {text}");
    }
}
