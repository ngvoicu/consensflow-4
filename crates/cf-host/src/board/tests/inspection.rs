//! Host-level tests for `ITCS-02`: compact `LogPage`, direct by-ID lookup (`LogPage` & `History`),
//! `History` participant/dialogue filtering & explicit empty-result statements, `Show` task
//! filtering, mid-turn `Say` (`queued_while_working`), and user-only `CounselCopy`.

use cf_proto::{BoardTaskFilter, HistoryItemKind, MessageKind, TaskState};

use super::threads::{copied_said, forked};
use super::*;

#[derive(Default)]
struct LogReq {
    task_id: Option<&'static str>,
    before_id: Option<&'static str>,
    limit: Option<u32>,
    find: Option<&'static str>,
    compact: bool,
    message_id: Option<String>,
}

impl LogReq {
    fn build(self) -> BoardCall {
        BoardCall::LogPage {
            task_id: self.task_id.map(str::to_owned),
            before_id: self.before_id.map(str::to_owned),
            limit: self.limit,
            find: self.find.map(str::to_owned),
            compact: self.compact,
            message_id: self.message_id,
        }
    }
}

#[derive(Default)]
struct HistReq {
    message_id: Option<String>,
    of: Option<&'static str>,
    page: Option<u32>,
    find: Option<&'static str>,
    tools: bool,
    before: Option<String>,
    limit: Option<u32>,
    participant: Option<&'static str>,
    dialogue: bool,
}

impl HistReq {
    fn build(self) -> BoardCall {
        BoardCall::History {
            message_id: self.message_id,
            of: self.of.map(str::to_owned),
            page: self.page,
            find: self.find.map(str::to_owned),
            tools: self.tools,
            before: self.before,
            limit: self.limit,
            participant: self.participant.map(str::to_owned),
            dialogue: self.dialogue,
        }
    }
}

#[tokio::test]
async fn log_page_compact_truncates_after_full_body_search_and_keeps_short_bodies_untruncated() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let _chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let counsel1 = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
    let _counsel2 = member_on(&rt, &p, "counsel2", MemberRole::Counsel, "mock", None);
    rt.board.ledger().run_grant_issue("rg-counsel1", counsel1.id, None, 1, NOW).unwrap();

    let short = rt.board.say(&Caller::Person, &p, "chief", "Short line one.\nShort line two.").unwrap();
    let long_body = format!("Header line\n\n{}\nTAIL_NEEDLE_PAST_120_CHARS", "alpha beta gamma ".repeat(15));
    assert!(long_body.chars().count() > 200);
    let long = rt.board.say(&Caller::Person, &p, "chief", &long_body).unwrap();
    // Sibling Counsel message also containing the needle must stay hidden from counsel1.
    let _sibling =
        rt.board.say(&Caller::Person, &p, "counsel2", "Sibling private note with TAIL_NEEDLE_PAST_120_CHARS").unwrap();

    // Uncompacted default still returns full bodies with truncated = false.
    let BoardReply::LogPage { messages: full, .. } =
        rt.handle(Some("rg-counsel1"), Some("p"), None, None, LogReq::default().build()).unwrap()
    else {
        panic!("expected LogPage");
    };
    assert_eq!(full.len(), 2);
    assert_eq!(full[1].body, long_body);
    assert!(!full[1].truncated);

    // Compact mode shrinks long bodies to <= COMPACT_PREVIEW_CHARS single-line previews.
    let BoardReply::LogPage { messages: compact, has_more } = rt
        .handle(Some("rg-counsel1"), Some("p"), None, None, LogReq { compact: true, ..Default::default() }.build())
        .unwrap()
    else {
        panic!("expected LogPage");
    };
    assert!(!has_more);
    assert_eq!(compact.len(), 2);
    assert_eq!(compact[0].id, cf_proto::board::message_label(short.id));
    assert_eq!(compact[0].body, "Short line one. Short line two.");
    assert!(!compact[0].truncated);

    assert_eq!(compact[1].id, cf_proto::board::message_label(long.id));
    assert!(compact[1].truncated);
    assert!(!compact[1].body.contains('\n'), "compact preview must be single-line: {:?}", compact[1].body);
    assert!(compact[1].body.ends_with('…'), "compact preview must end with ellipsis: {:?}", compact[1].body);
    assert!(
        compact[1].body.chars().count() <= cf_engine::COMPACT_PREVIEW_CHARS,
        "preview len {}",
        compact[1].body.chars().count()
    );
    assert!(!compact[1].body.contains("TAIL_NEEDLE_PAST_120_CHARS"));

    // `find` matches against the full body past char 120 BEFORE compact preview truncation.
    let BoardReply::LogPage { messages: found, has_more } = rt
        .handle(
            Some("rg-counsel1"),
            Some("p"),
            None,
            None,
            LogReq { find: Some("tail_needle_past_120_chars"), compact: true, ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected LogPage");
    };
    assert!(!has_more);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, cf_proto::board::message_label(long.id));
    assert!(found[0].truncated);
    assert!(found[0].body.chars().count() <= cf_engine::COMPACT_PREVIEW_CHARS);
}

#[tokio::test]
async fn log_page_by_id_enforces_flag_conflicts_role_permissions_and_counsel_isolation() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let reviewer = member_on(&rt, &p, "reviewer1", MemberRole::Reviewer, "mock", None);
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let counsel1 = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
    let counsel2 = member_on(&rt, &p, "counsel2", MemberRole::Counsel, "mock", None);
    let ledger = rt.board.ledger();
    for (m, grant) in [
        (&chief, "rg-chief"),
        (&reviewer, "rg-reviewer"),
        (&worker, "rg-w1"),
        (&counsel1, "rg-c1"),
        (&counsel2, "rg-c2"),
    ] {
        ledger.run_grant_issue(grant, m.id, None, 1, NOW).unwrap();
    }

    let long_body = format!("Full body:\n{}", "detail ".repeat(40));
    let chief_msg = rt.board.say(&Caller::Person, &p, "chief", &long_body).unwrap();
    let chief_label = cf_proto::board::message_label(chief_msg.id);
    let c2_note = rt.board.say(&Caller::Person, &p, "counsel2", "Private to counsel2").unwrap();
    let c2_draft = rt.board.say(&Caller::Member(counsel2.clone()), &p, "chief", "Draft from counsel2").unwrap();

    // Combining `message_id` with any pagination/filter/compact option is refused.
    for bad in [
        LogReq { message_id: Some(chief_label.clone()), task_id: Some("T-1"), ..Default::default() },
        LogReq { message_id: Some(chief_label.clone()), before_id: Some("m-9"), ..Default::default() },
        LogReq { message_id: Some(chief_label.clone()), limit: Some(1), ..Default::default() },
        LogReq { message_id: Some(chief_label.clone()), find: Some("body"), ..Default::default() },
        LogReq { message_id: Some(chief_label.clone()), compact: true, ..Default::default() },
    ] {
        let err = rt.handle(None, Some("p"), None, None, bad.build()).unwrap_err();
        assert!(matches!(err, BoardError::Refused(ref why) if why.contains("message_id cannot be combined")), "{err}");
    }

    // Worker, Reviewer, and Chief receive NotAllowed BEFORE parsing/looking up the message (even malformed ID).
    for grant in ["rg-w1", "rg-reviewer", "rg-chief"] {
        for raw in [chief_label.as_str(), "not-an-id"] {
            let err = rt
                .handle(
                    Some(grant),
                    Some("p"),
                    None,
                    None,
                    LogReq { message_id: Some(raw.to_owned()), ..Default::default() }.build(),
                )
                .unwrap_err();
            assert!(
                matches!(err, BoardError::NotAllowed(ref why) if why.contains("only the user or Counsel")),
                "{grant} / {raw}: {err:?}"
            );
        }
    }

    // Person and Counsel receive the FULL uncompacted body with `has_more = false` and `truncated = false`.
    for pass in [None, Some("rg-c1")] {
        let BoardReply::LogPage { messages, has_more } = rt
            .handle(
                pass,
                Some("p"),
                None,
                None,
                LogReq { message_id: Some(chief_label.clone()), ..Default::default() }.build(),
            )
            .unwrap()
        else {
            panic!("expected LogPage");
        };
        assert!(!has_more);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].id, chief_label);
        assert_eq!(messages[0].body, long_body);
        assert!(!messages[0].truncated);
    }

    // Malformed ID for authorized caller returns NotFound.
    let malformed = rt
        .handle(
            Some("rg-c1"),
            Some("p"),
            None,
            None,
            LogReq { message_id: Some("nope".into()), ..Default::default() }.build(),
        )
        .unwrap_err();
    assert!(matches!(malformed, BoardError::NotFound(_)), "{malformed:?}");

    // Strict cross-Counsel isolation: sibling Counsel note & draft return NotFound indistinguishable from absent.
    let absent = rt
        .handle(
            Some("rg-c1"),
            Some("p"),
            None,
            None,
            LogReq { message_id: Some("m-9999".into()), ..Default::default() }.build(),
        )
        .unwrap_err();
    for hidden_id in [c2_note.id, c2_draft.id] {
        let lbl = cf_proto::board::message_label(hidden_id);
        let err = rt
            .handle(
                Some("rg-c1"),
                Some("p"),
                None,
                None,
                LogReq { message_id: Some(lbl.clone()), ..Default::default() }.build(),
            )
            .unwrap_err();
        assert!(matches!(err, BoardError::NotFound(_)), "{err:?}");
        assert_eq!(err.to_string().replace(&lbl, "m-9999"), absent.to_string());
    }
}

#[tokio::test]
async fn history_by_id_allows_counsel_without_of_shows_read_status_and_keeps_isolation() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let counsel1 = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
    let counsel2 = member_on(&rt, &p, "counsel2", MemberRole::Counsel, "mock", None);
    let ledger = rt.board.ledger();
    ledger.run_grant_issue("rg-chief", chief.id, None, 1, NOW).unwrap();
    ledger.run_grant_issue("rg-w1", worker.id, None, 1, NOW).unwrap();
    ledger.run_grant_issue("rg-c1", counsel1.id, None, 1, NOW).unwrap();

    let task = rt.board.task_new_given(&Caller::Person, &p, "Work", "Do work", "w1").unwrap();
    let note = rt.board.say(&Caller::Member(chief.clone()), &p, "w1", "Full worker instructions").unwrap();
    let note_lbl = cf_proto::board::message_label(note.id);
    let c2_msg = rt.board.say(&Caller::Person, &p, "counsel2", "Counsel2 private").unwrap();
    let c2_draft = rt.board.say(&Caller::Member(counsel2.clone()), &p, "chief", "Counsel2 draft").unwrap();

    // Combining `message_id` with `participant` or `dialogue` is refused.
    for bad in [
        HistReq { message_id: Some(note_lbl.clone()), participant: Some("chief"), ..Default::default() },
        HistReq { message_id: Some(note_lbl.clone()), dialogue: true, ..Default::default() },
    ] {
        let err = rt.handle(Some("rg-c1"), Some("p"), None, None, bad.build()).unwrap_err();
        assert!(matches!(err, BoardError::Refused(ref why) if why.contains("message_id cannot be combined")), "{err}");
    }

    // Counsel fetches a Chief -> worker message WITHOUT passing `of`, seeing `(unread)` before inbox read.
    let BoardReply::History { text, items, page: 1, pages: 1, earlier: None } = rt
        .handle(
            Some("rg-c1"),
            Some("p"),
            None,
            None,
            HistReq { message_id: Some(note_lbl.clone()), ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    let expected_task = cf_proto::board::task_label(task.id);
    assert_eq!(
        text,
        format!("On the board, {note_lbl} from @chief to @w1 on {expected_task} (unread): Full worker instructions")
    );
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text, "Full worker instructions");

    // Non-Counsel (`w1`) STILL cannot read an unread incoming message by ID.
    let err = rt
        .handle(
            Some("rg-w1"),
            Some("p"),
            None,
            None,
            HistReq { message_id: Some(note_lbl.clone()), ..Default::default() }.build(),
        )
        .unwrap_err();
    assert!(matches!(err, BoardError::NotFound(_)), "{err:?}");

    // Once read, Counsel (without `of`) and `w1` (own history) both see `(read)` in the header.
    ledger.mark_read(&[note.id], NOW + 50).unwrap();
    let BoardReply::History { text: after_c1, .. } = rt
        .handle(
            Some("rg-c1"),
            Some("p"),
            None,
            None,
            HistReq { message_id: Some(note_lbl.clone()), ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(after_c1.contains(&format!("on {expected_task} (read): Full worker instructions")), "{after_c1}");

    let BoardReply::History { text: after_w1, .. } = rt
        .handle(
            Some("rg-w1"),
            Some("p"),
            None,
            None,
            HistReq { message_id: Some(note_lbl.clone()), ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(after_w1.contains(&format!("on {expected_task} (read): Full worker instructions")), "{after_w1}");

    // Non-Counsel (`w1`) still cannot read another member's message by ID.
    let chief_only = rt.board.say(&Caller::Person, &p, "chief", "Chief eyes only").unwrap();
    ledger.mark_read(&[chief_only.id], NOW + 60).unwrap();
    let err = rt
        .handle(
            Some("rg-w1"),
            Some("p"),
            None,
            None,
            HistReq { message_id: Some(cf_proto::board::message_label(chief_only.id)), ..Default::default() }.build(),
        )
        .unwrap_err();
    assert!(matches!(err, BoardError::NotFound(_)), "{err:?}");

    // Counsel1 without `of` receives indistinguishable NotFound for sibling Counsel messages and drafts.
    let absent = rt
        .handle(
            Some("rg-c1"),
            Some("p"),
            None,
            None,
            HistReq { message_id: Some("m-9999".into()), ..Default::default() }.build(),
        )
        .unwrap_err();
    for hidden_id in [c2_msg.id, c2_draft.id] {
        let lbl = cf_proto::board::message_label(hidden_id);
        let err = rt
            .handle(
                Some("rg-c1"),
                Some("p"),
                None,
                None,
                HistReq { message_id: Some(lbl.clone()), ..Default::default() }.build(),
            )
            .unwrap_err();
        assert!(matches!(err, BoardError::NotFound(_)), "{err:?}");
        assert_eq!(err.to_string().replace(&lbl, "m-9999"), absent.to_string());
    }
}

#[tokio::test]
async fn history_participant_dialogue_filters_counsel_isolation_and_empty_results() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let reviewer1 = member_on(&rt, &p, "reviewer1", MemberRole::Reviewer, "mock", None);
    let counsel1 = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
    let counsel2 = member_on(&rt, &p, "counsel2", MemberRole::Counsel, "mock", None);
    let ledger = rt.board.ledger();
    ledger.run_grant_issue("rg-c1", counsel1.id, None, 1, 10_000).unwrap();

    // Earlier conversation (ended at 500): only Reviewer chatter, a tool call, and a board handover (no user dialogue).
    ledger
        .earlier_conversation_add(
            chief.id,
            &cf_ledger::EarlierConversation {
                harness: "mock".into(),
                name: Some("sess-old".into()),
                model: None,
                effort: None,
                began_at_ms: Some(100),
                ended_at_ms: 500,
                cut: false,
                task_id: None,
                origin_thread: None,
            },
        )
        .unwrap();
    let old_lines = [cf_ledger::SaidLine {
        id: 0,
        who: cf_ledger::Sayer::Tool,
        text: "bash command: git status".into(),
        at_ms: Some(200),
    }];
    ledger
        .said_copy(
            &cf_ledger::SaidCopy {
                member_id: chief.id,
                harness: "mock",
                conversation: "sess-old",
                lines: Some(&old_lines),
                from_start: true,
                missing: None,
            },
            400,
        )
        .unwrap();
    // Board messages in the earlier window (< 500):
    ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: p.id,
                to: Party::Member(chief.id),
                from: Party::Board,
                task_id: None,
                kind: MessageKind::Handover,
                body: "Handover notice from board",
                reply_to: None,
                subject_member_id: None,
            },
            250,
        )
        .unwrap();
    ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: p.id,
                to: Party::Member(chief.id),
                from: Party::Member(reviewer1.id),
                task_id: None,
                kind: MessageKind::Note,
                body: "Reviewer1 status update",
                reply_to: None,
                subject_member_id: None,
            },
            300,
        )
        .unwrap();

    // Current conversation (started at 600): user prompt, reasoning, tool, compaction, chief reply,
    // plus user->chief board note and a withheld pending counsel draft.
    ledger.conversation_set(chief.id, None, "mock", "sess-now", 600).unwrap();
    let cur_lines = [
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Person,
            text: "Ship the release checklist.".into(),
            at_ms: Some(700),
        },
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Reasoning,
            text: "Private chain of thought".into(),
            at_ms: Some(710),
        },
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Tool,
            text: "read path: Cargo.toml".into(),
            at_ms: Some(720),
        },
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Summary,
            text: "Compacted earlier turns".into(),
            at_ms: Some(730),
        },
        cf_ledger::SaidLine {
            id: 0,
            who: cf_ledger::Sayer::Agent,
            text: "Checklist is ready for launch.".into(),
            at_ms: Some(740),
        },
    ];
    ledger
        .said_copy(
            &cf_ledger::SaidCopy {
                member_id: chief.id,
                harness: "mock",
                conversation: "sess-now",
                lines: Some(&cur_lines),
                from_start: true,
                missing: None,
            },
            800,
        )
        .unwrap();
    ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: p.id,
                to: Party::Member(chief.id),
                from: Party::Person,
                task_id: None,
                kind: MessageKind::Note,
                body: "User board note for chief",
                reply_to: None,
                subject_member_id: None,
            },
            850,
        )
        .unwrap();
    let pending_draft = rt.board.say(&Caller::Member(counsel1.clone()), &p, "chief", "Withheld counsel draft").unwrap();
    assert_eq!(pending_draft.withheld, Some(cf_proto::Withheld::Pending));

    // `dialogue && tools` is refused clearly.
    let err = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), dialogue: true, tools: true, ..Default::default() }.build(),
        )
        .unwrap_err();
    assert!(matches!(err, BoardError::Refused(ref why) if why == "dialogue cannot be combined with tools"), "{err}");

    // `participant: user` + `dialogue: true`: keeps user prompt, Chief terminal reply, and user board note;
    // drops earlier empty section (no empty heading!), Reviewer chatter, board handover, reasoning, tools, compaction, withheld draft.
    let BoardReply::History { text, items, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), participant: Some("@user"), dialogue: true, ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(text.contains("Ship the release checklist."), "{text}");
    assert!(text.contains("Checklist is ready for launch."), "{text}");
    assert!(text.contains("User board note for chief"), "{text}");
    for noise in [
        "Reviewer1 status update",
        "Handover notice from board",
        "Private chain of thought",
        "Cargo.toml",
        "Compacted earlier turns",
        "Withheld counsel draft",
        "awaiting the user's approval",
        "1970-01-01 00:00 UTC to 1970-01-01 00:00 UTC",
    ] {
        assert!(!text.contains(noise), "unexpected {noise:?} in:\n{text}");
    }
    // Only the current section heading remains (empty earlier section dropped in BOTH text and UI items).
    assert_eq!(text.lines().filter(|l| l.starts_with("── ")).count(), 1, "{text}");
    let item_kinds: Vec<HistoryItemKind> = items.iter().map(|i| i.kind).collect();
    assert_eq!(
        item_kinds,
        vec![HistoryItemKind::Notice, HistoryItemKind::Prompt, HistoryItemKind::Text, HistoryItemKind::Prompt]
    );

    // `dialogue: true` alone keeps direct non-withheld board messages (Reviewer1 + User) and terminal Prompt/Text,
    // while dropping Tool, Thinking, Compaction, board Handover, and withheld drafts.
    let BoardReply::History { text: dlg_text, items: dlg_items, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), dialogue: true, ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(dlg_text.contains("Reviewer1 status update"), "{dlg_text}");
    assert!(dlg_text.contains("Ship the release checklist."), "{dlg_text}");
    assert!(dlg_text.contains("Checklist is ready for launch."), "{dlg_text}");
    assert!(dlg_text.contains("User board note for chief"), "{dlg_text}");
    for noise in [
        "Handover notice from board",
        "Private chain of thought",
        "Cargo.toml",
        "Compacted earlier turns",
        "Withheld counsel draft",
        "awaiting the user's approval",
    ] {
        assert!(!dlg_text.contains(noise), "unexpected {noise:?} in:\n{dlg_text}");
    }
    assert!(dlg_items
        .iter()
        .all(|i| !matches!(i.kind, HistoryItemKind::Tool | HistoryItemKind::Thinking | HistoryItemKind::Compaction)));

    // `participant: reviewer1` keeps ONLY Reviewer1 board messages and drops the now-empty current section.
    let BoardReply::History { text: reviewer_text, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), participant: Some("reviewer1"), ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(reviewer_text.contains("Reviewer1 status update"), "{reviewer_text}");
    assert!(!reviewer_text.contains("Ship the release checklist."), "{reviewer_text}");
    assert!(!reviewer_text.contains("Handover notice from board"), "{reviewer_text}");
    assert_eq!(reviewer_text.lines().filter(|l| l.starts_with("── ")).count(), 1, "{reviewer_text}");

    // `participant: board` keeps ONLY board messages.
    let BoardReply::History { text: board_text, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), participant: Some("board"), ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(board_text.contains("Handover notice from board"), "{board_text}");
    assert!(!board_text.contains("Reviewer1 status update"), "{board_text}");
    assert!(!board_text.contains("Ship the release checklist."), "{board_text}");

    // `participant: chief` (the inspected seat itself) keeps Chief's terminal Text replies AND board messages,
    // while dropping raw terminal Prompts (`the user`).
    let BoardReply::History { text: self_text, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), participant: Some("chief"), ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(self_text.contains("Checklist is ready for launch."), "{self_text}");
    assert!(self_text.contains("Reviewer1 status update"), "{self_text}");
    assert!(!self_text.contains("Ship the release checklist."), "{self_text}");

    // Strict Counsel isolation BEFORE search/filter/pagination: Counsel1 filtering by active OR former sibling Counsel is refused immediately.
    let err_active = rt
        .handle(
            Some("rg-c1"),
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), participant: Some("@counsel2"), ..Default::default() }.build(),
        )
        .unwrap_err();
    assert!(
        matches!(err_active, BoardError::Refused(ref why) if why == "Counsel does not read another Counsel"),
        "{err_active:?}"
    );
    // Remove counsel2 (now a former sibling Counsel) and verify refusal still fires!
    ledger.member_leave(counsel2.id, 10_001).unwrap();
    let err_former = rt
        .handle(
            Some("rg-c1"),
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), participant: Some("counsel2"), ..Default::default() }.build(),
        )
        .unwrap_err();
    assert!(
        matches!(err_former, BoardError::Refused(ref why) if why == "Counsel does not read another Counsel"),
        "{err_former:?}"
    );

    // Removing a non-Counsel member (`reviewer1`) still allows filtering by that former member's handle.
    ledger.member_leave(reviewer1.id, 10_002).unwrap();
    let BoardReply::History { text: former_reviewer_text, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), participant: Some("reviewer1"), ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(former_reviewer_text.contains("Reviewer1 status update"), "{former_reviewer_text}");

    // Unknown participant handle returns NotFound.
    let err_unknown = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), participant: Some("ghost"), ..Default::default() }.build(),
        )
        .unwrap_err();
    assert!(matches!(err_unknown, BoardError::NotFound(ref why) if why.contains("ghost")), "{err_unknown:?}");

    // `find` alone with zero matches returns an explicit non-empty message and empty items.
    let BoardReply::History { text: empty_only_find, page: 1, pages: 1, items: empty_only_items, earlier: None } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), find: Some("never_written_anywhere"), ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(empty_only_items.is_empty());
    assert!(
        empty_only_find.contains("Nothing in the Chief's history says \"never_written_anywhere\""),
        "{empty_only_find}"
    );

    // Explicit empty-result statement when filters match zero entries (never blank or "no earlier conversation").
    let BoardReply::History { text: empty_combo, page: 1, pages: 1, items: empty_items, earlier: None } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), participant: Some("board"), dialogue: true, ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(empty_items.is_empty());
    assert!(empty_combo.contains("No history entries matched your filters"), "{empty_combo}");
    assert!(empty_combo.contains("participant=board") && empty_combo.contains("dialogue"), "{empty_combo}");
    assert!(!empty_combo.contains("no earlier conversation"), "{empty_combo}");

    let BoardReply::History { text: empty_find, page: 1, pages: 1, items: empty_find_items, earlier: None } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq {
                of: Some("chief"),
                participant: Some("user"),
                dialogue: true,
                find: Some("definitely_not_present"),
                ..Default::default()
            }
            .build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(empty_find_items.is_empty());
    assert!(empty_find.contains("No history entries matched your filters"), "{empty_find}");
    assert!(empty_find.contains("definitely_not_present"), "{empty_find}");
}

#[tokio::test]
async fn show_filters_tasks_by_active_and_waiting() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let ledger = rt.board.ledger();

    let all_states = [
        ("backlog", TaskState::Backlog),
        ("lined", TaskState::Lined),
        ("queued", TaskState::Queued),
        ("working", TaskState::Working),
        ("waiting", TaskState::Waiting),
        ("done", TaskState::Done),
        ("finished", TaskState::Finished),
        ("cancelled", TaskState::Cancelled),
    ];
    for (title, state) in all_states {
        let t = ledger.task_add(p.id, title, "brief", NOW).unwrap();
        ledger.task_set_state(t.id, state, NOW).unwrap();
    }

    let titles = |filter: Option<BoardTaskFilter>| -> Vec<String> {
        let BoardReply::Board { board } =
            rt.handle(None, Some("p"), None, None, BoardCall::Show { tasks: filter }).unwrap()
        else {
            panic!("expected Board");
        };
        board.tasks.into_iter().map(|t| t.title).collect()
    };

    assert_eq!(titles(None).len(), 8);
    assert_eq!(titles(Some(BoardTaskFilter::Active)), vec!["backlog", "lined", "queued", "working", "waiting", "done"]);
    assert_eq!(titles(Some(BoardTaskFilter::Waiting)), vec!["backlog", "lined", "queued", "waiting", "done"]);
}

#[tokio::test]
async fn say_reports_queued_while_working_only_when_recipient_is_actively_mid_turn_and_not_withheld() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
    let ledger = rt.board.ledger();
    ledger.run_grant_issue("rg-chief", chief.id, None, 1, NOW).unwrap();
    ledger.run_grant_issue("rg-counsel", counsel.id, None, 1, NOW).unwrap();

    // Put Chief in an idle live pane first -> queued_while_working = false.
    let now_up = rt.uptime_ms().as_u64();
    let mut chief_telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, now_up);
    chief_telling.status(now_up, Some(ProgramState::Idle));
    rt.slots().insert(
        PaneKey::own(chief.id),
        TerminalSlot { live: Some(dummy_live_pane("pane-chief", "rg-chief", chief_telling)), ..Default::default() },
    );

    let BoardReply::Message { queued_while_working, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::Say { to: "chief".into(), body: "While idle".into(), task_id: None },
        )
        .unwrap()
    else {
        panic!("expected Message");
    };
    assert!(!queued_while_working);

    // Transition Chief into `Working` (Hold::Working) -> queued_while_working = true.
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&PaneKey::own(chief.id)).unwrap().live.as_mut().unwrap();
        live.telling.status(now_up + 10, Some(ProgramState::Working));
    }
    let BoardReply::Message { queued_while_working, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::Say { to: "chief".into(), body: "While working".into(), task_id: None },
        )
        .unwrap()
    else {
        panic!("expected Message");
    };
    assert!(queued_while_working);

    // Withheld Counsel draft to the working Chief must report queued_while_working = false!
    rt.slots().insert(
        PaneKey::own(counsel.id),
        TerminalSlot {
            live: Some(dummy_live_pane("pane-counsel", "rg-counsel", Telling::new(Way::File, 0, now_up))),
            ..Default::default()
        },
    );
    let BoardReply::Message { message, queued_while_working, .. } = rt
        .handle(
            Some("rg-counsel"),
            Some("p"),
            None,
            None,
            BoardCall::Say { to: "chief".into(), body: "Draft while working".into(), task_id: None },
        )
        .unwrap()
    else {
        panic!("expected Message");
    };
    assert_eq!(message.withheld, Some(cf_proto::Withheld::Pending));
    assert!(!queued_while_working);

    // Task-taking worker holding an active task whose task pane is Working -> queued_while_working = true.
    let worker_key = routed_task_on(&rt, &p, &worker);
    let mut worker_telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, now_up);
    worker_telling.status(now_up, Some(ProgramState::Idle));
    worker_telling.status(now_up + 10, Some(ProgramState::Working));
    rt.slots().insert(
        worker_key,
        TerminalSlot { live: Some(dummy_live_pane("pane-w1", "rg-w1", worker_telling)), ..Default::default() },
    );
    let BoardReply::Message { queued_while_working, .. } = rt
        .handle(
            Some("rg-chief"),
            Some("p"),
            None,
            None,
            BoardCall::Say {
                to: "w1".into(),
                body: "Mid-turn worker note".into(),
                task_id: worker_key.task.map(cf_proto::board::task_label),
            },
        )
        .unwrap()
    else {
        panic!("expected Message");
    };
    assert!(queued_while_working);
}

#[tokio::test]
async fn counsel_copy_is_person_only_sets_queued_while_working_and_preserves_counsel_isolation() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let reviewer = member_on(&rt, &p, "reviewer1", MemberRole::Reviewer, "mock", None);
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let counsel1 = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
    let counsel2 = member_on(&rt, &p, "counsel2", MemberRole::Counsel, "mock", None);
    let ledger = rt.board.ledger();
    for (m, grant) in [
        (&chief, "rg-chief"),
        (&reviewer, "rg-reviewer"),
        (&worker, "rg-w1"),
        (&counsel1, "rg-c1"),
        (&counsel2, "rg-c2"),
    ] {
        ledger.run_grant_issue(grant, m.id, None, 1, NOW).unwrap();
    }

    // ALL Caller::Member(_) roles (Counsel, Chief, Reviewer, Worker) are refused with NotAllowed —
    // both with and without a live pane installed.
    let now_up = rt.uptime_ms().as_u64();
    rt.slots().insert(
        PaneKey::own(counsel1.id),
        TerminalSlot {
            live: Some(dummy_live_pane("pane-c1", "rg-c1", Telling::new(Way::File, 0, now_up))),
            ..Default::default()
        },
    );
    for grant in ["rg-c1", "rg-chief", "rg-reviewer", "rg-w1"] {
        let err = rt
            .handle(
                Some(grant),
                Some("p"),
                None,
                None,
                BoardCall::CounselCopy {
                    to: "counsel2".into(),
                    body: "Forwarded snippet".into(),
                    source: Some("from counsel1".into()),
                },
            )
            .unwrap_err();
        assert!(
            matches!(err, BoardError::NotAllowed(ref why) if why == "only the user may send a copy to Counsel"),
            "{grant}: {err:?}"
        );
    }

    // Non-Counsel target is refused for Caller::Person.
    let err = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::CounselCopy { to: "chief".into(), body: "Snippet".into(), source: None },
        )
        .unwrap_err();
    assert!(matches!(err, BoardError::Refused(ref why) if why.contains("not a Counsel")), "{err:?}");

    // Person sends a copy to an idle counsel2 -> queued_while_working = false.
    let BoardReply::Message { message: copy1, queued_while_working: q1, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::CounselCopy {
                to: "counsel2".into(),
                body: "Key architectural trade-off".into(),
                source: Some("counsel1 snippet".into()),
            },
        )
        .unwrap()
    else {
        panic!("expected Message");
    };
    assert!(!q1);
    assert_eq!(copy1.to, "counsel2");
    assert_eq!(copy1.from, cf_proto::board::PERSON);
    assert!(copy1.body.starts_with("[Copy shared by the user — counsel1 snippet]\n\nKey architectural trade-off"));

    // Put counsel2 in Hold::Working -> queued_while_working = true.
    let mut c2_telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, now_up);
    c2_telling.status(now_up, Some(ProgramState::Idle));
    c2_telling.status(now_up + 10, Some(ProgramState::Working));
    rt.slots().insert(
        PaneKey::own(counsel2.id),
        TerminalSlot { live: Some(dummy_live_pane("pane-c2", "rg-c2", c2_telling)), ..Default::default() },
    );
    let BoardReply::Message { message: copy2, queued_while_working: q2, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            BoardCall::CounselCopy { to: "counsel2".into(), body: "Second snippet".into(), source: None },
        )
        .unwrap()
    else {
        panic!("expected Message");
    };
    assert!(q2);
    assert!(copy2.body.starts_with("[Copy shared by the user]\n\nSecond snippet"));

    // Sibling Counsel isolation remains airtight: counsel1 cannot see copy1 or copy2 in LogPage, LogPage by ID, or History by ID.
    let BoardReply::LogPage { messages: c1_log, .. } =
        rt.handle(Some("rg-c1"), Some("p"), None, None, LogReq::default().build()).unwrap()
    else {
        panic!("expected LogPage");
    };
    assert!(c1_log.is_empty(), "counsel1 must not see copies sent to counsel2: {c1_log:?}");

    for id in [&copy1.id, &copy2.id] {
        let log_err = rt
            .handle(
                Some("rg-c1"),
                Some("p"),
                None,
                None,
                LogReq { message_id: Some(id.clone()), ..Default::default() }.build(),
            )
            .unwrap_err();
        assert!(matches!(log_err, BoardError::NotFound(_)), "{log_err:?}");

        let hist_err = rt
            .handle(
                Some("rg-c1"),
                Some("p"),
                None,
                None,
                HistReq { message_id: Some(id.clone()), ..Default::default() }.build(),
            )
            .unwrap_err();
        assert!(matches!(hist_err, BoardError::NotFound(_)), "{hist_err:?}");
    }
}

/// Blocker 1 (`T-1380`): non-Counsel operational member self-history must hide unread incoming
/// notes until `inbox` marks them read (across unfiltered, `find`, and `--participant --dialogue`,
/// in BOTH `text` and `items`), while `Person` and `Counsel` still see them cleanly.
#[tokio::test]
async fn non_counsel_self_history_hides_unread_incoming_notes_until_read() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let counsel1 = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
    let ledger = rt.board.ledger();
    ledger.run_grant_issue("rg-chief", chief.id, None, 1, NOW).unwrap();
    ledger.run_grant_issue("rg-c1", counsel1.id, None, 1, NOW).unwrap();

    // The person creates a task for w1; w1 reads the task brief and m-A, while m-B remains unread.
    let task = rt.board.task_new_given(&Caller::Person, &p, "Work", "Build it", "w1").unwrap();
    ledger.run_grant_issue("rg-w1", w1.id, Some(task.id), 1, NOW).unwrap();
    rt.board.inbox(&Caller::Member(w1.clone()), &p).unwrap();

    let m_a = rt.board.say_about(&Caller::Member(chief.clone()), &p, "w1", "Note A read body", Some(task.id)).unwrap();
    ledger.mark_read(&[m_a.id], NOW + 10).unwrap();
    let m_b = rt
        .board
        .say_about(&Caller::Member(chief.clone()), &p, "w1", "Note B SECRET_UNREAD_BODY", Some(task.id))
        .unwrap();
    // Also seed a pending Counsel draft to Chief to confirm Chief self-history hides withheld drafts.
    let _pending_draft =
        rt.board.say(&Caller::Member(counsel1.clone()), &p, "chief", "Withheld draft for chief").unwrap();

    // Worker self-history across unfiltered, `find`, and `participant=chief + dialogue`:
    // `m_a` is visible, `m_b` is completely absent from BOTH `text` and `items`.
    for req in [HistReq::default(), HistReq { participant: Some("chief"), dialogue: true, ..Default::default() }] {
        let BoardReply::History { text, items, .. } =
            rt.handle(Some("rg-w1"), Some("p"), None, None, req.build()).unwrap()
        else {
            panic!("expected History");
        };
        assert!(text.contains("Note A read body"), "{text}");
        assert!(!text.contains("SECRET_UNREAD_BODY"), "unread m-B leaked into text:\n{text}");
        assert!(items.iter().any(|i| i.text.contains("Note A read body")), "{items:?}");
        assert!(
            !items.iter().any(|i| i.text.contains("SECRET_UNREAD_BODY")),
            "unread m-B leaked into items: {items:?}"
        );
    }
    let BoardReply::History { text: find_text, items: find_items, .. } = rt
        .handle(
            Some("rg-w1"),
            Some("p"),
            None,
            None,
            HistReq { find: Some("SECRET_UNREAD_BODY"), ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(find_items.is_empty(), "unread m-B matched worker find: {find_items:?}");
    assert!(find_text.contains("Nothing in w1's history says"), "{find_text}");

    // Chief self-history hides the withheld pending Counsel draft too.
    let BoardReply::History { text: chief_text, items: chief_items, .. } =
        rt.handle(Some("rg-chief"), Some("p"), None, None, HistReq::default().build()).unwrap()
    else {
        panic!("expected History");
    };
    assert!(
        !chief_text.contains("awaiting the user's approval") && !chief_text.contains("Withheld draft"),
        "{chief_text}"
    );
    assert!(!chief_items.iter().any(|i| i.text.contains("awaiting the user's approval")), "{chief_items:?}");

    // Person and Counsel1 inspecting w1 DO see unread `m_b`.
    for pass in [None, Some("rg-c1")] {
        let BoardReply::History { text, items, .. } = rt
            .handle(
                pass,
                Some("p"),
                None,
                None,
                HistReq { of: Some("w1"), participant: Some("chief"), dialogue: true, ..Default::default() }.build(),
            )
            .unwrap()
        else {
            panic!("expected History");
        };
        assert!(text.contains("SECRET_UNREAD_BODY"), "{pass:?}: {text}");
        assert!(items.iter().any(|i| i.text.contains("SECRET_UNREAD_BODY")), "{pass:?}: {items:?}");
    }

    // Once `m_b` is marked read, worker self-history surfaces `m_b` cleanly.
    ledger.mark_read(&[m_b.id], NOW + 20).unwrap();
    let BoardReply::History { text: after_text, items: after_items, .. } = rt
        .handle(
            Some("rg-w1"),
            Some("p"),
            None,
            None,
            HistReq { participant: Some("chief"), dialogue: true, ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(after_text.contains("SECRET_UNREAD_BODY"), "{after_text}");
    assert!(after_items.iter().any(|i| i.text.contains("SECRET_UNREAD_BODY")), "{after_items:?}");
}

/// Blocker 3 (`T-1380`): `history --find` searches full unclipped board messages (>600 chars)
/// in one unified pass, surfacing bounded plain-text excerpts AND matching `items`/`earlier`
/// both with and without `participant`/`dialogue`, while non-matching queries still return
/// explicit empty-result feedback.
#[tokio::test]
async fn history_find_matches_board_messages_past_600_chars_in_text_items_and_cursor() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let reviewer1 = member_on(&rt, &p, "reviewer1", MemberRole::Reviewer, "mock", None);
    let ledger = rt.board.ledger();
    ledger.conversation_set(chief.id, None, "mock", "sess-1", 100).unwrap();

    // Two long (>1400-char) board messages with a unique token + Unicode past char 800.
    let prefix_pad = format!("Opening café context. {}", "padding words ".repeat(60));
    let suffix_pad = "trailing filler ".repeat(45);
    assert!(prefix_pad.chars().count() > 800);
    let body_1 = format!("{prefix_pad} DEEP_TOKEN_PAST_600_FIRST {suffix_pad}");
    let body_2 = format!("{prefix_pad} DEEP_TOKEN_PAST_600_SECOND café_ÜBER_TAIL");

    let m1 = ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: p.id,
                to: Party::Member(chief.id),
                from: Party::Member(reviewer1.id),
                task_id: None,
                kind: MessageKind::Note,
                body: &body_1,
                reply_to: None,
                subject_member_id: None,
            },
            200,
        )
        .unwrap();
    let m2 = ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: p.id,
                to: Party::Member(chief.id),
                from: Party::Member(reviewer1.id),
                task_id: None,
                kind: MessageKind::Note,
                body: &body_2,
                reply_to: None,
                subject_member_id: None,
            },
            300,
        )
        .unwrap();
    ledger.mark_read(&[m1.id, m2.id], 350).unwrap();

    // 1. `find` alone (matching past char 600 on m1): BOTH `text` (bounded excerpt preserving header)
    //    AND `items` surface m1!
    let BoardReply::History { text, items, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), find: Some("deep_token_past_600_first"), ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    let m1_lbl = cf_proto::board::message_label(m1.id);
    assert!(text.contains(&format!("On the board, {m1_lbl} from @reviewer1: … ")), "{text}");
    assert!(text.contains("DEEP_TOKEN_PAST_600_FIRST"), "{text}");
    assert!(text.len() < body_1.len(), "excerpt should remain bounded, not dump unbounded body: len={}", text.len());
    assert!(
        items.iter().any(|i| i.id == m1_lbl && i.text.contains("DEEP_TOKEN_PAST_600_FIRST")),
        "UI items must include the >600-char match: {items:?}"
    );

    // 2. `find` combined with `participant` + `dialogue` + `limit: Some(1)` matching BOTH m1 & m2
    //    past char 600: preserves `items` AND `earlier` cursor, plus Unicode case-insensitive match!
    let BoardReply::History { text: combo_text, items: combo_items, earlier, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq {
                of: Some("chief"),
                participant: Some("reviewer1"),
                dialogue: true,
                find: Some("deep_token_past_600_"),
                limit: Some(1),
                ..Default::default()
            }
            .build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(combo_text.contains("DEEP_TOKEN_PAST_600_FIRST"), "{combo_text}");
    assert!(combo_text.contains("DEEP_TOKEN_PAST_600_SECOND"), "{combo_text}");
    assert_eq!(combo_items.len(), 1);
    assert_eq!(combo_items[0].id, cf_proto::board::message_label(m2.id));
    assert!(earlier.is_some(), "earlier cursor must be preserved when >1 >600-char hits match");

    // Unicode case-folding token at the very end past char 800.
    let BoardReply::History { text: uni_text, items: uni_items, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), find: Some("CAFÉ_über_tail"), ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(uni_text.contains("café_ÜBER_TAIL"), "{uni_text}");
    assert!(uni_items.iter().any(|i| i.text.contains("café_ÜBER_TAIL")), "{uni_items:?}");

    // Non-matching query still returns explicit empty-result statement with empty items & earlier = None.
    let BoardReply::History { text: miss_text, items: miss_items, earlier: miss_earlier, page: 1, pages: 1 } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq {
                of: Some("chief"),
                participant: Some("reviewer1"),
                dialogue: true,
                find: Some("NOT_IN_ANY_LONG_MESSAGE"),
                ..Default::default()
            }
            .build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(miss_items.is_empty() && miss_earlier.is_none());
    assert!(miss_text.contains("No history entries matched your filters"), "{miss_text}");
}

/// NB-2 (`T-1380`): explicit `@handle` checks real team members before `"user"` / `"board"`
/// aliases, while unprefixed `"user"` continues to match the human user.
#[tokio::test]
async fn history_participant_prefers_explicit_at_handle_member_over_user_alias() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let user_member = member_on(&rt, &p, "user", MemberRole::Worker, "mock", None);
    let counsel1 = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
    let counsel_user = member_on(&rt, &p, "person", MemberRole::Counsel, "mock", None);
    let ledger = rt.board.ledger();
    ledger.run_grant_issue("rg-c1", counsel1.id, None, 1, 10_000).unwrap();
    ledger.conversation_set(chief.id, None, "mock", "sess-1", 100).unwrap();

    ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: p.id,
                to: Party::Member(chief.id),
                from: Party::Person,
                task_id: None,
                kind: MessageKind::Note,
                body: "Human user note",
                reply_to: None,
                subject_member_id: None,
            },
            200,
        )
        .unwrap();
    ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: p.id,
                to: Party::Member(chief.id),
                from: Party::Member(user_member.id),
                task_id: None,
                kind: MessageKind::Note,
                body: "Worker named user note",
                reply_to: None,
                subject_member_id: None,
            },
            300,
        )
        .unwrap();
    let _ = counsel_user;

    // Explicit `@user` matches the real team member named `user`, NOT the human user.
    let BoardReply::History { text: at_user, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), participant: Some("@user"), ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(at_user.contains("Worker named user note"), "{at_user}");
    assert!(!at_user.contains("Human user note"), "{at_user}");

    // Unprefixed `user` still resolves to the human user alias.
    let BoardReply::History { text: plain_user, .. } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), participant: Some("user"), ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(plain_user.contains("Human user note"), "{plain_user}");
    assert!(!plain_user.contains("Worker named user note"), "{plain_user}");

    // Strict Counsel isolation still fires first when an explicit `@person` matches a sibling Counsel!
    let err = rt
        .handle(
            Some("rg-c1"),
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), participant: Some("@person"), ..Default::default() }.build(),
        )
        .unwrap_err();
    assert!(matches!(err, BoardError::Refused(ref why) if why == "Counsel does not read another Counsel"), "{err:?}");
}

/// `T-1385` regressions:
/// 1. Whole-string Unicode casing past char 600 (Greek final sigma `ΚΟΣΜΟΣ` -> `κοσμος`, which
///    per-char `ch.to_lowercase()` lowers to `κοσμοσ`): BOTH CLI/MCP `text` (bounded excerpt
///    containing `ΚΟΣΜΟΣ`) AND UI `items` surface the match without re-searching rendered plain text.
/// 2. Synthetic `" …"` clip marker on a >600-char note containing NO real `"…"` must NEVER falsely
///    match `find: Some("…")`.
#[tokio::test]
async fn history_find_handles_greek_final_sigma_past_600_and_never_matches_synthetic_clip_ellipsis() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let reviewer1 = member_on(&rt, &p, "reviewer1", MemberRole::Reviewer, "mock", None);
    let ledger = rt.board.ledger();
    ledger.conversation_set(chief.id, None, "mock", "sess-1", 100).unwrap();

    // Authorized note >600 chars ending with Greek final sigma `ΚΟΣΜΟΣ` and containing NO `…`.
    let body = format!("{} ΚΟΣΜΟΣ", "x".repeat(650));
    assert!(!body.contains('…'));
    let msg = ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: p.id,
                to: Party::Member(chief.id),
                from: Party::Member(reviewer1.id),
                task_id: None,
                kind: MessageKind::Note,
                body: &body,
                reply_to: None,
                subject_member_id: None,
            },
            200,
        )
        .unwrap();
    ledger.mark_read(&[msg.id], 250).unwrap();
    let msg_lbl = cf_proto::board::message_label(msg.id);

    // 1. Greek final sigma past char 600: matches in BOTH CLI/MCP `text` (excerpt containing `ΚΟΣΜΟΣ`)
    //    AND UI `items` (both uppercase query `"ΚΟΣΜΟΣ"` and lowercase final-sigma query `"κοσμος"`).
    for query in ["ΚΟΣΜΟΣ", "κοσμος"] {
        let BoardReply::History { text, items, .. } = rt
            .handle(
                None,
                Some("p"),
                None,
                None,
                HistReq { of: Some("chief"), find: Some(query), ..Default::default() }.build(),
            )
            .unwrap()
        else {
            panic!("expected History");
        };
        assert!(text.contains(&format!("On the board, {msg_lbl} from @reviewer1: … ")), "{query}: {text}");
        assert!(text.contains("ΚΟΣΜΟΣ"), "excerpt must include ΚΟΣΜΟΣ for {query}: {text}");
        assert!(items.iter().any(|i| i.id == msg_lbl && i.text.contains("ΚΟΣΜΟΣ")), "{query}: {items:?}");
    }

    // 2. Searching for `"…"` must NOT match the synthetic `" …"` clip marker — both standalone
    //    `find` and filtered `participant + dialogue + find` return explicit empty results.
    let BoardReply::History { text: miss_plain, items: miss_items, earlier: miss_earlier, page: 1, pages: 1 } = rt
        .handle(
            None,
            Some("p"),
            None,
            None,
            HistReq { of: Some("chief"), find: Some("…"), ..Default::default() }.build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(miss_items.is_empty() && miss_earlier.is_none(), "{miss_items:?}");
    assert!(miss_plain.contains("Nothing in the Chief's history says \"…\""), "{miss_plain}");

    let BoardReply::History { text: miss_filtered, items: miss_f_items, earlier: miss_f_earlier, page: 1, pages: 1 } =
        rt.handle(
            None,
            Some("p"),
            None,
            None,
            HistReq {
                of: Some("chief"),
                participant: Some("reviewer1"),
                dialogue: true,
                find: Some("…"),
                ..Default::default()
            }
            .build(),
        )
        .unwrap()
    else {
        panic!("expected History");
    };
    assert!(miss_f_items.is_empty() && miss_f_earlier.is_none(), "{miss_f_items:?}");
    assert!(miss_filtered.contains("No history entries matched your filters"), "{miss_filtered}");
}

/// What a fork's members keep is read by those who may read the members: a regular Counsel the Chief's, and
/// never the Coordinator's.
#[tokio::test]
async fn a_forks_counsel_reads_what_its_chief_keeps_and_not_its_coordinator() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let source = project_of(&rt, tmp.path(), "site");
    let ledger = rt.board.ledger();
    for (name, role) in [("chief", MemberRole::Chief), ("cc", MemberRole::Counsel), ("c1", MemberRole::Counsel)] {
        let member = member_on(&rt, &source, name, role, "mock", None);
        ledger.member_set_consensus(member.id, name == "cc", false).unwrap();
        ledger.conversation_set(member.id, None, "mock", name, 1).unwrap();
        let words = format!("Told to {name} in the source.");
        copied_said(&rt, &member, ("mock", name), &[(cf_ledger::Sayer::Person, &words)], 2, None);
    }
    let fork = forked(&rt, &source, "Billing");
    let counsel = ledger.member_by_name(fork.id, "c1").unwrap().unwrap();
    ledger.run_grant_issue("rg-c1", counsel.id, None, 1, NOW).unwrap();
    let reads = |of| {
        let call = HistReq { of: Some(of), ..Default::default() }.build();
        rt.handle(Some("rg-c1"), Some(&fork.slug), None, None, call)
    };

    let BoardReply::History { text, .. } = reads("chief").unwrap() else { panic!("expected History") };
    assert!(text.contains("Told to chief in the source."), "{text}");
    let why = reads("cc").unwrap_err().to_string();
    assert!(why.contains("Counsel does not read another Counsel"), "{why}");
}
