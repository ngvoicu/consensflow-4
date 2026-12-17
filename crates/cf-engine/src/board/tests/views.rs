//! Views of tasks and messages, the log's pages, and what a Counsel may read.

use super::*;

#[test]
fn batch_task_views_and_message_views_match_single_item_views_including_departed_members() {
    let demo = demo();
    let you = Caller::Person;
    let lead =
        demo.board.member_add(&you, &demo.project, "lead1", MemberRole::Lead, "pi", None, &[], "pass-l1").unwrap();
    let lead_caller = Caller::Member(lead);
    let feat = give_feature(&demo.board, &demo.chief, &demo.project, &lead_caller, "Feat", "Ship feature");
    demo.board.task_finish(&lead_caller, Some(feat.id), "feature done").unwrap();
    demo.board.task_check(&demo.chief, &demo.project, feat.id, "verified").unwrap();

    let t1 = demo.board.task_new(&demo.chief, &demo.project, "One", "First task").unwrap();
    let t2 =
        demo.board.task_new_with_needs(&demo.chief, &demo.project, "Two", "Depends on one", &[t1.id], None).unwrap();
    let w1 = member_of(&demo.worker);
    demo.board.assigned(&demo.chief, &t1, w1).unwrap();
    demo.board.task_finish(&demo.worker, Some(t1.id), "done").unwrap();
    demo.board.accepted(t1.id).unwrap();
    // Departed members must still resolve by name and role in batch views.
    demo.board.member_remove(&you, &demo.project, "w1").unwrap();

    let tasks = demo.board.ledger().tasks(demo.project.id).unwrap();
    let expected_tasks: Vec<_> = tasks.iter().map(|t| demo.board.task_view(t).unwrap()).collect();
    let batched_tasks = demo.board.task_views(demo.project.id, &tasks).unwrap();
    assert_eq!(batched_tasks, expected_tasks);
    assert_eq!(batched_tasks.iter().find(|t| t.id == task_label(t2.id)).unwrap().needs, Some(vec![task_label(t1.id)]));
    assert_eq!(
        batched_tasks.iter().find(|t| t.id == task_label(feat.id)).unwrap().checked.as_ref().map(|c| c.by.as_str()),
        Some("chief")
    );

    let messages = demo.board.ledger().messages_of(demo.project.id).unwrap();
    let expected_msgs: Vec<_> = messages.iter().map(|m| demo.board.message_view(m).unwrap()).collect();
    let batched_msgs = demo.board.message_views(demo.project.id, &messages).unwrap();
    assert_eq!(batched_msgs, expected_msgs);
}

/// `AAD-04`: a waiting task shows its answer queued while that answer waits unread for its
/// worker, alone and in the batch alike; it stays waiting until the worker reads it.
#[test]
fn a_waiting_tasks_answer_is_shown_queued_until_its_worker_reads_it() {
    let demo = demo();
    let task = given(&demo);
    let (chief, worker) = (member_of(&demo.chief).id, member_of(&demo.worker).id);
    let shown = || {
        let now = demo.board.ledger().task(task.id).unwrap().unwrap();
        let alone = demo.board.task_view(&now).unwrap();
        let tasks = demo.board.ledger().tasks(demo.project.id).unwrap();
        let batched = demo.board.task_views(demo.project.id, &tasks).unwrap();
        assert_eq!(batched.iter().find(|view| view.id == alone.id), Some(&alone));
        (alone.state, alone.answer_queued)
    };
    let unread = |to: i64, kind: MessageKind, body: &str| {
        let new = NewMessage {
            project_id: demo.project.id,
            to: Party::Member(to),
            from: Party::Member(chief),
            task_id: Some(task.id),
            kind,
            body,
            reply_to: None,
            subject_member_id: None,
        };
        demo.board.ledger().message_add(&new, 1_000).unwrap();
    };
    read(&demo, &demo.worker);
    assert_eq!(shown(), (TaskState::Working, false));
    demo.board.ask(&demo.worker, None, "Which greeting?").unwrap();
    let asked = read(&demo, &demo.chief).into_iter().find(|m| m.kind == MessageKind::Question).unwrap();
    assert_eq!(shown(), (TaskState::Waiting, false));
    // An unread note to its worker, or an answer about it to somebody else, is not its answer.
    unread(worker, MessageKind::Note, "a note");
    unread(chief, MessageKind::Answer, "not the worker's");
    assert_eq!(shown(), (TaskState::Waiting, false));
    demo.board.answer(&demo.chief, &demo.project, asked.id, "Use hi.").unwrap();
    assert_eq!(shown(), (TaskState::Waiting, true));
    // Read (ahead of the note), it is the worker's: the task works again, nothing queued.
    let brought = demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert_eq!(brought.iter().map(|m| m.kind).collect::<Vec<_>>(), [MessageKind::Answer]);
    assert_eq!(shown(), (TaskState::Working, false));
}

#[test]
fn message_views_report_delivery_receipts_via_log() {
    let demo = demo();
    let you = Caller::Person;

    // A message its recipient has read (via inbox): receipt set, never unreached.
    // The Chief is the recipient: a member with a terminal that needs no held task.
    let read_msg = demo.board.say(&you, &demo.project, "chief", "read me").unwrap();
    let inbox = demo.board.inbox(&demo.chief, &demo.project).unwrap();
    assert!(inbox.iter().any(|m| m.id == read_msg.id), "chief inbox should read the message");

    // An unread message, and an unread message noted unreached.
    let unread_msg = demo.board.say(&you, &demo.project, "chief", "still waiting").unwrap();
    let unreached_msg = demo.board.say(&you, &demo.project, "chief", "did not arrive").unwrap();
    demo.board.ledger().message_set_said_unreached(unreached_msg.id, true).unwrap();

    // A withheld message is never unreached, even if `said_unreached` were set.
    let withheld_msg = demo.board.say(&you, &demo.project, "chief", "held back").unwrap();
    demo.board.ledger().message_set_withheld(withheld_msg.id, Some(cf_proto::Withheld::Pending)).unwrap();
    demo.board.ledger().message_set_said_unreached(withheld_msg.id, true).unwrap();

    // `Board::log_page` as the person returns all of them on one page and marks nothing read.
    let (logged, has_more) = demo.board.log_page(&you, &demo.project, None, None, None, None).unwrap();
    assert!(!has_more, "every message fits one page");
    assert!(demo.board.ledger().message(unread_msg.id).unwrap().unwrap().read_at_ms.is_none());
    assert!(demo.board.ledger().message(unreached_msg.id).unwrap().unwrap().read_at_ms.is_none());

    let batched = demo.board.message_views(demo.project.id, &logged).unwrap();
    // Both renderers agree on every message.
    for message in &logged {
        let single = demo.board.message_view(message).unwrap();
        let batch = batched.iter().find(|v| v.id == single.id).unwrap();
        assert_eq!(&single, batch);
    }
    let view = |id: i64| batched.iter().find(|v| v.id == message_label(id)).unwrap().clone();

    let unread = view(unread_msg.id);
    assert_eq!(unread.read_at_ms, None);
    assert!(!unread.unreached);
    assert_eq!(unread.withheld, None);

    let unreached = view(unreached_msg.id);
    assert_eq!(unreached.read_at_ms, None);
    assert!(unreached.unreached);
    assert_eq!(unreached.withheld, None);

    let read = view(read_msg.id);
    assert!(read.read_at_ms.is_some(), "read message must carry its receipt: {read:?}");
    assert!(!read.unreached);

    let withheld = view(withheld_msg.id);
    assert_eq!(withheld.withheld, Some(cf_proto::Withheld::Pending));
    assert_eq!(withheld.read_at_ms, None);
    assert!(!withheld.unreached);
}

#[test]
fn counsel_is_read_only_and_gates_messages_to_chief_and_leads_for_approval() {
    let l = leads();
    let you = Caller::Person;
    let c_member =
        l.board.member_add(&you, &l.project, "counsel", MemberRole::Counsel, "claude", None, &[], "p-counsel").unwrap();
    let counsel = l.board.caller(Some("p-counsel")).unwrap();

    // Counsel cannot create tasks, cannot take tasks.
    assert!(matches!(l.board.task_new(&counsel, &l.project, "No", "No"), Err(BoardError::NotAllowed(_))));
    assert!(matches!(l.board.task_new_given(&l.chief, &l.project, "No", "No", "counsel"), Err(BoardError::Refused(_))));

    // Counsel can switch harnesses/models like Chief and leads.
    assert_eq!(l.board.member_to_switch(&you, &l.project, "counsel").unwrap().id, c_member.id);

    // Counsel can read the full project message log (unlike workers/Chief/leads).
    assert!(l.board.log_page(&counsel, &l.project, None, None, None, None).is_ok());
    assert!(matches!(l.board.log_page(&l.chief, &l.project, None, None, None, None), Err(BoardError::NotAllowed(_))));
    assert!(matches!(l.board.log_page(&l.w1, &l.project, None, None, None, None), Err(BoardError::NotAllowed(_))));

    // Counsel talks directly to the user via `say you`; `ask` is refused (`CCB-18`).
    assert!(matches!(l.board.ask(&counsel, None, "Should we split this PR?"), Err(BoardError::Refused(_))));
    let direct = l.board.say(&counsel, &l.project, "you", "Heads up on auth diff.").unwrap();
    assert_eq!(direct.to, Party::Person);
    assert_eq!(direct.withheld, None);

    // Counsel cannot message task-taking workers directly.
    assert!(matches!(l.board.say(&counsel, &l.project, "w1", "Hey worker"), Err(BoardError::Refused(_))));

    // Messages from Counsel to a Lead or another Counsel are refused; only Chief is gated.
    assert!(matches!(l.board.say(&counsel, &l.project, "lead1", "Add regression test."), Err(BoardError::Refused(_))));
    let _c2 =
        l.board.member_add(&you, &l.project, "counsel2", MemberRole::Counsel, "claude", None, &[], "p-c2").unwrap();
    assert!(matches!(l.board.say(&counsel, &l.project, "counsel2", "Secret?"), Err(BoardError::Refused(_))));

    // Messages from Counsel to Chief are held as `Withheld::Pending` until the person approves!
    let draft_chief = l.board.say(&counsel, &l.project, "chief", "Consider reviewing auth.rs first.").unwrap();
    assert_eq!(draft_chief.withheld, Some(cf_proto::Withheld::Pending));
    assert!(l.unread_for(&l.chief).is_empty(), "pending draft must NOT appear in Chief inbox");

    let draft_second = l.board.say(&counsel, &l.project, "chief", "Add regression test for logout.").unwrap();
    assert_eq!(draft_second.withheld, Some(cf_proto::Withheld::Pending));

    let pending = l.board.pending_approvals(&you, &l.project).unwrap();
    assert_eq!(pending.len(), 2);

    // Non-person callers cannot approve or decline.
    assert!(matches!(
        l.board.message_approve(&counsel, &l.project, draft_chief.id, None, None),
        Err(BoardError::NotAllowed(_))
    ));
    assert!(matches!(
        l.board.message_decline(&l.chief, &l.project, draft_second.id, None),
        Err(BoardError::NotAllowed(_))
    ));

    // A stale pre-upgrade pending Counsel draft addressed to a Lead cannot be approved.
    let stale_lead_draft = l
        .board
        .ledger()
        .message_add(
            &cf_ledger::NewMessage {
                project_id: l.project.id,
                to: Party::Member(member_of(&l.lead).id),
                from: Party::Member(c_member.id),
                task_id: None,
                kind: MessageKind::Note,
                body: "Old draft to lead",
                reply_to: None,
                subject_member_id: None,
            },
            2_000,
        )
        .unwrap();
    l.board.ledger().message_set_withheld(stale_lead_draft.id, Some(cf_proto::Withheld::Pending)).unwrap();
    assert!(matches!(
        l.board.message_approve(&you, &l.project, stale_lead_draft.id, None, None),
        Err(BoardError::Refused(_))
    ));
    l.board.message_decline(&you, &l.project, stale_lead_draft.id, Some("stale")).unwrap();

    // Approving with edited body releases immediately to Chief's inbox!
    let approved = l
        .board
        .message_approve(&you, &l.project, draft_chief.id, Some("Please review auth.rs before merging."), None)
        .unwrap();
    assert_eq!(approved.withheld, None);
    assert_eq!(approved.body, "Please review auth.rs before merging.");
    let chief_unread = l.unread_for(&l.chief);
    assert_eq!(chief_unread.len(), 1);
    assert_eq!(chief_unread[0].body, "Please review auth.rs before merging.");

    // Declining marks Declined, keeps Chief's inbox without it, and writes a board note to Counsel!
    let declined = l.board.message_decline(&you, &l.project, draft_second.id, Some("Already covered")).unwrap();
    assert_eq!(declined.withheld, Some(cf_proto::Withheld::Declined));
    let counsel_unread = l.board.ledger().unread_for_member(c_member.id).unwrap();
    assert!(counsel_unread.iter().any(|m| m.body.contains("declined") && m.body.contains("Already covered")));

    // Chief can reply back to Counsel directly once engaged.
    let reply = l.board.say(&l.chief, &l.project, "counsel", "Checked auth.rs — looks good.").unwrap();
    assert_eq!(reply.withheld, None);
    assert_eq!(l.board.pending_approvals(&you, &l.project).unwrap().len(), 0);

    // Removing Counsel succeeds freely without handover and auto-declines any leftover pending draft.
    let leftover = l.board.say(&counsel, &l.project, "chief", "Last note").unwrap();
    assert_eq!(leftover.withheld, Some(cf_proto::Withheld::Pending));
    l.board.member_remove(&you, &l.project, "counsel").unwrap();
    assert_eq!(l.board.ledger().pending_approvals(l.project.id).unwrap().len(), 0);
    assert_eq!(l.board.ledger().message(leftover.id).unwrap().unwrap().withheld, Some(cf_proto::Withheld::Declined));
}

/// `A11-07`: what a Counsel reads of a project, in the log or in another's history, holds
/// nothing to or from a sibling Counsel.
#[test]
fn a11_07_a_counsel_reads_nothing_of_a_sibling_counsel() {
    let demo = demo();
    let you = Caller::Person;
    let c1 = demo.board.member_add(&you, &demo.project, "c1", MemberRole::Counsel, "pi", None, &[], "p-c1").unwrap();
    let c2 = demo.board.member_add(&you, &demo.project, "c2", MemberRole::Counsel, "pi", None, &[], "p-c2").unwrap();
    demo.board.say(&you, &demo.project, "c2", "For c2 alone.").unwrap();
    demo.board.say(&you, &demo.project, "chief", "For the Chief.").unwrap();
    let all = demo.board.ledger().messages_of(demo.project.id).unwrap();
    let seen = demo.board.without_sibling_counsels(&Caller::Member(c1), demo.project.id, all.clone()).unwrap();
    assert!(seen.iter().all(|m| m.to != Party::Member(c2.id) && m.from != Party::Member(c2.id)), "{seen:?}");
    assert!(seen.iter().any(|m| m.body == "For the Chief."));
    assert_eq!(demo.board.without_sibling_counsels(&you, demo.project.id, all.clone()).unwrap(), all);
    assert_eq!(demo.board.without_sibling_counsels(&demo.chief, demo.project.id, all.clone()).unwrap(), all);
}

fn seed_log_message(
    board: &Board,
    project_id: i64,
    to: Party,
    from: Party,
    task_id: Option<i64>,
    body: &str,
) -> Message {
    board
        .ledger()
        .message_add(
            &cf_ledger::NewMessage {
                project_id,
                to,
                from,
                task_id,
                kind: MessageKind::Note,
                body,
                reply_to: None,
                subject_member_id: None,
            },
            1_000,
        )
        .unwrap()
}

#[test]
fn log_page_is_oldest_first_paginated_by_task_and_before_and_marks_nothing_read() {
    let demo = demo();
    let you = Caller::Person;
    let chief_id = member_of(&demo.chief).id;
    let task_a = demo.board.task_new(&demo.chief, &demo.project, "A", "brief a").unwrap();
    let task_b = demo.board.task_new(&demo.chief, &demo.project, "B", "brief b").unwrap();
    // Five plain messages (ids ascending in creation order), two of them about task A.
    let m1 = seed_log_message(&demo.board, demo.project.id, Party::Member(chief_id), Party::Person, None, "one");
    let m2 =
        seed_log_message(&demo.board, demo.project.id, Party::Member(chief_id), Party::Person, Some(task_a.id), "two");
    let m3 = seed_log_message(&demo.board, demo.project.id, Party::Member(chief_id), Party::Person, None, "three");
    let m4 =
        seed_log_message(&demo.board, demo.project.id, Party::Member(chief_id), Party::Person, Some(task_a.id), "four");
    let m5 =
        seed_log_message(&demo.board, demo.project.id, Party::Member(chief_id), Party::Person, Some(task_b.id), "five");
    let _ = (m1, m3);

    // Newest page first, oldest-first within the page, with accurate has_more.
    let (page, has_more) = demo.board.log_page(&you, &demo.project, None, None, Some(2), None).unwrap();
    assert_eq!(page.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["four", "five"]);
    assert!(has_more);
    let (page2, has_more2) = demo.board.log_page(&you, &demo.project, None, Some(page[0].id), Some(2), None).unwrap();
    assert_eq!(page2.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["two", "three"]);
    assert!(has_more2);
    let (page3, has_more3) = demo.board.log_page(&you, &demo.project, None, Some(page2[0].id), Some(2), None).unwrap();
    assert_eq!(page3.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["one"]);
    assert!(!has_more3);

    // Restricted to a task.
    let (only_a, has_more_a) = demo.board.log_page(&you, &demo.project, Some(task_a.id), None, Some(10), None).unwrap();
    assert_eq!(only_a.iter().map(|m| m.id).collect::<Vec<_>>(), [m2.id, m4.id]);
    assert!(!has_more_a);
    let (only_b, _) = demo.board.log_page(&you, &demo.project, Some(task_b.id), None, Some(10), None).unwrap();
    assert_eq!(only_b.iter().map(|m| m.id).collect::<Vec<_>>(), [m5.id]);

    // Limit clamping: 0 and None mean the default (all five fit), a huge limit is capped but still returns all.
    for limit in [None, Some(0), Some(u32::MAX)] {
        let (all, more) = demo.board.log_page(&you, &demo.project, None, None, limit, None).unwrap();
        assert_eq!(all.len(), 5, "limit {limit:?}");
        assert!(!more, "limit {limit:?}");
        assert_eq!(all.first().map(|m| m.body.as_str()), Some("one"));
        assert_eq!(all.last().map(|m| m.body.as_str()), Some("five"));
    }

    // Nothing was marked read, and a worker may not read the project log page.
    assert!(demo.board.ledger().message(m5.id).unwrap().unwrap().read_at_ms.is_none());
    assert!(matches!(
        demo.board.log_page(&demo.worker, &demo.project, None, None, Some(2), None),
        Err(BoardError::NotAllowed(_))
    ));
    assert!(matches!(
        demo.board.log_page(&demo.chief, &demo.project, None, None, Some(2), None),
        Err(BoardError::NotAllowed(_))
    ));
}

#[test]
fn log_page_for_counsel_skips_sibling_counsels_without_a_short_page_or_wrong_has_more() {
    let demo = demo();
    let you = Caller::Person;
    let chief_id = member_of(&demo.chief).id;
    let c1 = demo.board.member_add(&you, &demo.project, "c1", MemberRole::Counsel, "pi", None, &[], "p-c1").unwrap();
    let c2 = demo.board.member_add(&you, &demo.project, "c2", MemberRole::Counsel, "pi", None, &[], "p-c2").unwrap();
    let counsel1 = Caller::Member(c1.clone());
    // Visible and sibling-private messages interleaved, newest sibling-private included:
    // a naive newest-3 raw page would filter to a short page with a wrong has_more.
    seed_log_message(&demo.board, demo.project.id, Party::Member(chief_id), Party::Person, None, "v1");
    seed_log_message(&demo.board, demo.project.id, Party::Member(c2.id), Party::Person, None, "private-to-c2");
    seed_log_message(&demo.board, demo.project.id, Party::Member(chief_id), Party::Person, None, "v2");
    seed_log_message(
        &demo.board,
        demo.project.id,
        Party::Member(chief_id),
        Party::Member(c2.id),
        None,
        "private-from-c2",
    );
    seed_log_message(&demo.board, demo.project.id, Party::Member(chief_id), Party::Person, None, "v3");
    seed_log_message(&demo.board, demo.project.id, Party::Member(c2.id), Party::Person, None, "private-newest");

    let (page, has_more) = demo.board.log_page(&counsel1, &demo.project, None, None, Some(2), None).unwrap();
    assert_eq!(page.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["v2", "v3"], "{page:?}");
    assert!(has_more, "older visible v1 remains");
    let (older, older_more) =
        demo.board.log_page(&counsel1, &demo.project, None, Some(page[0].id), Some(2), None).unwrap();
    assert_eq!(older.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["v1"]);
    assert!(!older_more);
    // The person sees everything, including the sibling-private rows.
    let (all, _) = demo.board.log_page(&you, &demo.project, None, None, Some(10), None).unwrap();
    assert_eq!(all.len(), 6);
}

#[test]
fn log_page_with_no_limit_returns_at_most_50_and_reports_has_more() {
    let demo = demo();
    let you = Caller::Person;
    let chief_id = member_of(&demo.chief).id;
    for i in 1..=55 {
        seed_log_message(
            &demo.board,
            demo.project.id,
            Party::Member(chief_id),
            Party::Person,
            None,
            &format!("msg-{i}"),
        );
    }
    let (page, has_more) = demo.board.log_page(&you, &demo.project, None, None, None, None).unwrap();
    assert_eq!(page.len(), 50);
    assert!(has_more);
}

#[test]
fn log_page_find_matches_case_insensitively_including_unicode_and_composes_with_task_before_and_limit() {
    let demo = demo();
    let you = Caller::Person;
    let chief_id = member_of(&demo.chief).id;
    let task_a = demo.board.task_new(&demo.chief, &demo.project, "A", "brief a").unwrap();
    let task_b = demo.board.task_new(&demo.chief, &demo.project, "B", "brief b").unwrap();
    // Matches interleaved with non-matching gaps; bodies vary in case and Unicode case.
    let m1 = seed_log_message(
        &demo.board,
        demo.project.id,
        Party::Member(chief_id),
        Party::Person,
        Some(task_a.id),
        "Alpha NEEDLE one",
    );
    seed_log_message(&demo.board, demo.project.id, Party::Member(chief_id), Party::Person, None, "filler one");
    seed_log_message(&demo.board, demo.project.id, Party::Member(chief_id), Party::Person, None, "filler two");
    let m4 = seed_log_message(
        &demo.board,
        demo.project.id,
        Party::Member(chief_id),
        Party::Person,
        Some(task_b.id),
        "middle needle here",
    );
    seed_log_message(&demo.board, demo.project.id, Party::Member(chief_id), Party::Person, None, "filler three");
    let m6 = seed_log_message(
        &demo.board,
        demo.project.id,
        Party::Member(chief_id),
        Party::Person,
        Some(task_a.id),
        "CAFÉ Needle end",
    );
    let _ = (m1, m4, m6);

    // Case-insensitive substring: newest two matches, oldest first, with has_more across the gap.
    let (page, has_more) = demo.board.log_page(&you, &demo.project, None, None, Some(2), Some("needle")).unwrap();
    assert_eq!(page.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["middle needle here", "CAFÉ Needle end"]);
    assert!(has_more, "older match remains behind non-matching gap");
    // before_id composes: strictly older matches only.
    let (older, older_more) =
        demo.board.log_page(&you, &demo.project, None, Some(page[0].id), Some(2), Some("NEEDLE")).unwrap();
    assert_eq!(older.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["Alpha NEEDLE one"]);
    assert!(!older_more);
    // task_id composes with find.
    let (only_a, only_a_more) =
        demo.board.log_page(&you, &demo.project, Some(task_a.id), None, Some(10), Some("needle")).unwrap();
    assert_eq!(only_a.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["Alpha NEEDLE one", "CAFÉ Needle end"]);
    assert!(!only_a_more);
    let (only_b, _) =
        demo.board.log_page(&you, &demo.project, Some(task_b.id), None, Some(10), Some("needle")).unwrap();
    assert_eq!(only_b.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["middle needle here"]);
    // Unicode case-insensitive: "café" matches "CAFÉ".
    let (cafe, cafe_more) = demo.board.log_page(&you, &demo.project, None, None, Some(10), Some("café")).unwrap();
    assert_eq!(cafe.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["CAFÉ Needle end"]);
    assert!(!cafe_more);
    // No match: empty page, no has_more.
    let (none, none_more) = demo.board.log_page(&you, &demo.project, None, None, Some(10), Some(" absent ")).unwrap();
    assert!(none.is_empty());
    assert!(!none_more);
    // Empty / whitespace-only find is unfiltered.
    for find in [Some(""), Some("   ")] {
        let (all, more) = demo.board.log_page(&you, &demo.project, None, None, Some(10), find).unwrap();
        assert_eq!(all.len(), 6, "find {find:?}");
        assert!(!more, "find {find:?}");
    }
}

#[test]
fn log_page_find_advances_past_batches_with_no_matches() {
    let demo = demo();
    let you = Caller::Person;
    let chief_id = member_of(&demo.chief).id;
    seed_log_message(&demo.board, demo.project.id, Party::Member(chief_id), Party::Person, None, "old needle target");
    // More than one find batch (MAX_LOG_PAGE_LIMIT) of non-matching messages, newest.
    for i in 0..510 {
        seed_log_message(
            &demo.board,
            demo.project.id,
            Party::Member(chief_id),
            Party::Person,
            None,
            &format!("filler-{i}"),
        );
    }
    let (page, has_more) = demo.board.log_page(&you, &demo.project, None, None, Some(10), Some("needle")).unwrap();
    assert_eq!(page.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["old needle target"]);
    assert!(!has_more);
}

#[test]
fn log_page_find_excludes_sibling_counsel_matches_without_false_has_more() {
    let demo = demo();
    let you = Caller::Person;
    let chief_id = member_of(&demo.chief).id;
    let c1 = demo.board.member_add(&you, &demo.project, "c1", MemberRole::Counsel, "pi", None, &[], "p-c1").unwrap();
    let c2 = demo.board.member_add(&you, &demo.project, "c2", MemberRole::Counsel, "pi", None, &[], "p-c2").unwrap();
    let counsel1 = Caller::Member(c1.clone());
    seed_log_message(&demo.board, demo.project.id, Party::Member(chief_id), Party::Person, None, "visible needle old");
    seed_log_message(&demo.board, demo.project.id, Party::Member(chief_id), Party::Person, None, "visible filler");
    // Sibling-Counsel matching messages, including the newest overall.
    seed_log_message(&demo.board, demo.project.id, Party::Member(c2.id), Party::Person, None, "sibling needle secret");
    seed_log_message(
        &demo.board,
        demo.project.id,
        Party::Member(chief_id),
        Party::Member(c2.id),
        None,
        "sibling needle from",
    );
    seed_log_message(&demo.board, demo.project.id, Party::Member(c2.id), Party::Person, None, "sibling needle newest");

    // As counsel1, only the visible match is returned; sibling matches neither leak nor imply has_more.
    let (page, has_more) = demo.board.log_page(&counsel1, &demo.project, None, None, Some(10), Some("needle")).unwrap();
    assert_eq!(page.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["visible needle old"], "{page:?}");
    assert!(!has_more, "sibling matches must not trigger has_more");
    // With limit 1 the same holds.
    let (one, one_more) = demo.board.log_page(&counsel1, &demo.project, None, None, Some(1), Some("needle")).unwrap();
    assert_eq!(one.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["visible needle old"]);
    assert!(!one_more);
    // The person does see the sibling matches.
    let (all, _) = demo.board.log_page(&you, &demo.project, None, None, Some(10), Some("needle")).unwrap();
    assert_eq!(all.len(), 4);
}

#[test]
fn chief_switch_on_approved_counsel_message_redacts_cut_turn_quote_but_marks_it_unread() {
    let demo = demo();
    let you = Caller::Person;
    let counsel1 =
        demo.board.member_add(&you, &demo.project, "counsel1", MemberRole::Counsel, "pi", None, &[], "p-c1").unwrap();
    let counsel2 =
        demo.board.member_add(&you, &demo.project, "counsel2", MemberRole::Counsel, "pi", None, &[], "p-c2").unwrap();
    let counsel1_caller = Caller::Member(counsel1.clone());
    let counsel2_caller = Caller::Member(counsel2.clone());
    let secret = "Secret counsel idea that must not be quoted";
    let draft = demo.board.say(&counsel1_caller, &demo.project, "chief", secret).unwrap();
    let approved = demo.board.message_approve(&you, &demo.project, draft.id, None, None).unwrap();
    // The Chief had read it in the turn that was cut.
    let read = demo.board.inbox(&demo.chief, &demo.project).unwrap();
    assert!(read.iter().any(|m| m.id == approved.id), "{read:?}");

    demo.board
        .member_switch(
            member_of(&demo.chief).id,
            &Switching {
                to: Runs { harness: "pi", model: None, effort: None, model_name: None, args: &[] },
                from_words: "Pi",
                to_words: "Pi",
                from_model: None,
                from_effort: None,
                cut: true,
                cut_began_ms: Some(1_000),
                read_in_cut_turn: Some(approved.id),
                cut_by: text::CutBy::Switch,
                cause: &SwitchCause::Person,
                exchange_with: None,
                skip_history: false,
                active_specs: None,
                had_outgoing_session: false,
            },
        )
        .unwrap();

    // (a) Still marked unread for the Chief, with its Counsel sender preserved in the ledger.
    let chief_unread = demo.board.ledger().unread_for_member(member_of(&demo.chief).id).unwrap();
    let rebrought = chief_unread.iter().find(|m| m.id == approved.id).expect("approved message marked unread");
    assert_eq!(rebrought.from, Party::Member(counsel1.id));
    // (b) The handover row quotes neither counsel1's name nor the message body.
    let handovers: Vec<_> = demo
        .board
        .ledger()
        .messages_of(demo.project.id)
        .unwrap()
        .into_iter()
        .filter(|m| m.kind == MessageKind::Handover)
        .collect();
    assert_eq!(handovers.len(), 1);
    assert!(!handovers[0].body.contains("counsel1"), "{}", handovers[0].body);
    assert!(!handovers[0].body.contains(secret), "{}", handovers[0].body);
    assert!(!handovers[0].body.contains("Secret counsel idea"), "{}", handovers[0].body);
    // (c) counsel2's log page holds neither the original nor any handover mention of counsel1.
    let (page, _) = demo.board.log_page(&counsel2_caller, &demo.project, None, None, Some(50), None).unwrap();
    assert!(page.iter().all(|m| m.id != approved.id), "{page:?}");
    assert!(page.iter().all(|m| !m.body.contains("counsel1") && !m.body.contains(secret)), "{page:?}");
    let _ = counsel2;
}

#[test]
fn chief_switch_cut_turn_brief_still_quotes_a_non_counsel_message() {
    let demo = demo();
    let you = Caller::Person;
    let note = demo.board.say(&you, &demo.project, "chief", "Person brief to keep quoting").unwrap();
    let read = demo.board.inbox(&demo.chief, &demo.project).unwrap();
    assert!(read.iter().any(|m| m.id == note.id));
    demo.board
        .member_switch(
            member_of(&demo.chief).id,
            &Switching {
                to: Runs { harness: "pi", model: None, effort: None, model_name: None, args: &[] },
                from_words: "Pi",
                to_words: "Pi",
                from_model: None,
                from_effort: None,
                cut: true,
                cut_began_ms: Some(1_000),
                read_in_cut_turn: Some(note.id),
                cut_by: text::CutBy::Switch,
                cause: &SwitchCause::Person,
                exchange_with: None,
                skip_history: false,
                active_specs: None,
                had_outgoing_session: false,
            },
        )
        .unwrap();
    let handover = demo
        .board
        .ledger()
        .messages_of(demo.project.id)
        .unwrap()
        .into_iter()
        .find(|m| m.kind == MessageKind::Handover)
        .unwrap();
    assert!(handover.body.contains("Person brief to keep quoting"), "{}", handover.body);
    assert!(handover.body.contains("the user"), "{}", handover.body);
}

/// `T-606`: a Counsel writes its own draft to the Chief again, in place, while it waits for the
/// person: the same message, sender, recipient and place in line, its revision one more, and
/// nothing delivered, read or acknowledged. Nobody else writes it again, nor any message that no
/// longer waits. The person's approval sends only the revision reviewed: one of before, or one
/// that names none of a revised draft, sends nothing, even with the person's own text.
#[test]
fn counsel_revises_its_own_waiting_draft_in_place_and_approval_sends_only_the_revision_reviewed() {
    let demo = demo();
    let you = Caller::Person;
    let add = |project: &Project, name: &str, role: MemberRole, pass: &str| {
        demo.board.member_add(&you, project, name, role, "pi", None, &[], pass).unwrap();
        demo.board.caller(Some(pass)).unwrap()
    };
    let counsel = add(&demo.project, "counsel", MemberRole::Counsel, "p-c1");
    let sibling = add(&demo.project, "counsel2", MemberRole::Counsel, "p-c2");
    let other = started(&demo.board, "/work/other", None, "p-other-chief");
    let other_counsel = add(&other, "counsel", MemberRole::Counsel, "p-other-c");
    let ledger = demo.board.ledger();
    let chief_id = member_of(&demo.chief).id;
    let say = |who: &Caller, body: &str| demo.board.say(who, &demo.project, "chief", body).unwrap();

    // Decisions taken before: one approved, one declined. A draft of the sibling's waits too.
    let approved_before = say(&counsel, "Approved before.");
    demo.board.message_approve(&you, &demo.project, approved_before.id, None, None).unwrap();
    let declined_before = say(&counsel, "Declined before.");
    demo.board.message_decline(&you, &demo.project, declined_before.id, None).unwrap();
    let siblings = say(&sibling, "Sibling's draft.");
    let draft = say(&counsel, "First words.");
    let to_you = demo.board.say(&counsel, &demo.project, "you", "Straight to you.").unwrap();
    let in_store = |id: i64| ledger.message(id).unwrap().unwrap();
    let decided = [in_store(approved_before.id), in_store(declined_before.id), in_store(siblings.id)];
    let count = || ledger.messages_of(demo.project.id).unwrap().len();
    let waiting = || ledger.pending_approvals(demo.project.id).unwrap().iter().map(|m| m.id).collect::<Vec<_>>();
    let (messages_before, waiting_before) = (count(), waiting());
    assert_eq!(waiting_before, [siblings.id, draft.id]);
    let chief_unread = || ledger.unread_for_member(chief_id).unwrap();
    let counsel_unread = || ledger.unread_for_member(member_of(&counsel).id).unwrap();
    let (chief_before, counsel_before) = (chief_unread(), counsel_unread());
    assert_eq!(demo.board.message_view(&draft).unwrap().revision, Some(0));

    // Written again: the same message, waiting still, nothing delivered nor acknowledged.
    let revised = demo.board.message_revise(&counsel, &demo.project, draft.id, "  Second words.  ").unwrap();
    assert_eq!(
        (revised.id, revised.from, revised.to, revised.kind, revised.withheld, revised.read_at_ms),
        (draft.id, draft.from, draft.to, draft.kind, Some(cf_proto::Withheld::Pending), None)
    );
    assert_eq!((revised.body.as_str(), revised.revision), ("Second words.", 1));
    assert_eq!(in_store(draft.id), revised);
    assert_eq!(demo.board.message_view(&revised).unwrap().revision, Some(1));
    assert_eq!((count(), waiting()), (messages_before, waiting_before.clone()));
    assert_eq!((chief_unread(), counsel_unread()), (chief_before.clone(), counsel_before.clone()));
    // The same text again changes nothing.
    let same = demo.board.message_revise(&counsel, &demo.project, draft.id, "Second words.").unwrap();
    assert_eq!(same.revision, 1);

    // Nobody else writes it again, and nobody is told whether another's draft is there.
    let not_yours = |id: i64| format!("{} is not a draft of yours on this board", message_label(id));
    let refusal = |who: &Caller, project: &Project, id: i64, body: &str| {
        demo.board.message_revise(who, project, id, body).unwrap_err()
    };
    for who in [&you, &demo.chief, &demo.worker] {
        assert!(matches!(refusal(who, &demo.project, draft.id, "x"), BoardError::NotAllowed(_)), "{who:?}");
    }
    assert!(matches!(refusal(&counsel, &other, draft.id, "x"), BoardError::NotAllowed(_)));
    let unknown = |who: &Caller, project: &Project, id: i64| match refusal(who, project, id, "x") {
        BoardError::NotFound(why) => assert_eq!(why, not_yours(id)),
        other => panic!("{other:?}"),
    };
    unknown(&sibling, &demo.project, draft.id);
    unknown(&counsel, &demo.project, siblings.id);
    unknown(&other_counsel, &other, draft.id);
    unknown(&counsel, &demo.project, 9_999);
    assert!(matches!(refusal(&counsel, &demo.project, draft.id, "  \n "), BoardError::Refused(_)));
    // Nor a message that no longer waits, nor one to anybody but the Chief.
    let why = |id: i64| match refusal(&counsel, &demo.project, id, "x") {
        BoardError::Refused(why) => why,
        other => panic!("{other:?}"),
    };
    assert!(why(approved_before.id).contains("already delivered"), "{}", why(approved_before.id));
    assert!(why(declined_before.id).contains("declined"), "{}", why(declined_before.id));
    assert!(why(to_you.id).contains("already delivered"), "{}", why(to_you.id));
    let to_worker = ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: demo.project.id,
                to: Party::Member(member_of(&demo.worker).id),
                from: Party::Member(member_of(&counsel).id),
                task_id: None,
                kind: MessageKind::Note,
                body: "An old draft to a worker.",
                reply_to: None,
                subject_member_id: None,
            },
            2_000,
        )
        .unwrap();
    ledger.message_set_withheld(to_worker.id, Some(cf_proto::Withheld::Pending)).unwrap();
    assert!(why(to_worker.id).contains("not a draft to this project's Chief"), "{}", why(to_worker.id));
    assert_eq!(in_store(to_worker.id).body, "An old draft to a worker.");
    demo.board.message_decline(&you, &demo.project, to_worker.id, None).unwrap();
    let counsel_before = counsel_unread();

    // An approval of what was there before the revision sends nothing, with or without the
    // person's own text; nor one that names no revision, nor one of a revision not yet written.
    let stale = |reviewed: Option<u32>, body: Option<&str>| match demo
        .board
        .message_approve(&you, &demo.project, draft.id, body, reviewed)
        .unwrap_err()
    {
        BoardError::Refused(why) => why,
        other => panic!("{other:?}"),
    };
    let why = stale(None, None);
    assert!(why.contains("revised by @counsel") && why.contains("approve revision 1"), "{why}");
    // An approval that names no revision reads as of the first, even with the person's own text.
    let why = stale(None, Some("The person's edit of the first words."));
    assert!(why.contains("does not say which revision") && why.contains("nothing was sent"), "{why}");
    let why = stale(Some(0), Some("The person's edit of the first words."));
    assert!(why.contains("after revision 0") && why.contains("nothing was sent"), "{why}");
    let why = stale(Some(2), None);
    assert!(why.contains("has no revision 2"), "{why}");
    assert_eq!(in_store(draft.id), revised);
    assert_eq!(chief_unread(), chief_before);

    // The revision reviewed is sent, once, as it reads; with the person's edit when made of it.
    let sent = demo.board.message_approve(&you, &demo.project, draft.id, None, Some(1)).unwrap();
    assert_eq!((sent.body.as_str(), sent.withheld, sent.revision), ("Second words.", None, 1));
    assert!(matches!(
        demo.board.message_approve(&you, &demo.project, draft.id, None, Some(1)),
        Err(BoardError::Refused(_))
    ));
    let delivered: Vec<_> = chief_unread().into_iter().filter(|m| m.id == draft.id).collect();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].body, "Second words.");
    assert!(why_revise_after(&demo, &counsel, draft.id).contains("already delivered"));
    let edited = say(&counsel, "Third draft.");
    demo.board.message_revise(&counsel, &demo.project, edited.id, "Third draft, revised.").unwrap();
    let sent = demo.board.message_approve(&you, &demo.project, edited.id, Some("The person's text."), Some(1)).unwrap();
    assert_eq!(in_store(edited.id).body, "The person's text.");
    assert_eq!(sent.body, "The person's text.");
    // A draft never revised is approved as before, naming no revision (older clients).
    let plain = say(&counsel, "Never revised.");
    demo.board.message_approve(&you, &demo.project, plain.id, None, None).unwrap();
    assert_eq!(in_store(plain.id).withheld, None);

    // The decisions taken before, and the sibling's draft, are as they were; Counsel was told
    // nothing of any of it.
    assert_eq!([in_store(approved_before.id), in_store(declined_before.id), in_store(siblings.id)], decided);
    assert_eq!(counsel_unread(), counsel_before);
}

fn why_revise_after(demo: &Demo, counsel: &Caller, id: i64) -> String {
    match demo.board.message_revise(counsel, &demo.project, id, "Too late.").unwrap_err() {
        BoardError::Refused(why) => why,
        other => panic!("{other:?}"),
    }
}

/// How a task a Counsel's draft is about ends before the person decides on the draft (`T-666`).
#[derive(Clone, Copy, Debug)]
enum TaskEnds {
    Cancelled,
    AcceptedThenDeleted,
    CancelledThenDeleted,
}

/// `T-666`: a Counsel's draft to the Chief about a task waits for the person through the task's
/// cancel, and through its delete once accepted or cancelled: what clears a closed task's unread
/// traffic leaves the draft waiting, unread, while the team's own notes and questions about it
/// are cleared as before. A draft a store already marked read that way is brought too, once its
/// revision reviewed is approved. Each approved revision reaches the Chief through its inbox
/// once; an approval of another revision, a decline, a revise or a second approval brings
/// nothing.
#[test]
fn a_counsel_draft_about_a_task_waits_through_its_cancel_or_delete_and_is_brought_once_approved() {
    for ends in [TaskEnds::Cancelled, TaskEnds::AcceptedThenDeleted, TaskEnds::CancelledThenDeleted] {
        let demo = demo();
        let you = Caller::Person;
        demo.board.member_add(&you, &demo.project, "counsel", MemberRole::Counsel, "pi", None, &[], "p-c").unwrap();
        let counsel = demo.board.caller(Some("p-c")).unwrap();
        let ledger = demo.board.ledger();
        let in_store = |id: i64| ledger.message(id).unwrap().unwrap();
        let task = given(&demo);
        assert_eq!(read(&demo, &demo.worker).len(), 1, "{ends:?}: the worker reads its task");

        // The team's own traffic about the task, unread by the Chief: a note and a question.
        let note = demo.board.say(&demo.worker, &demo.project, "chief", "Halfway there.").unwrap();
        let question = demo.board.ask(&demo.worker, None, "Which file?").unwrap();
        assert_eq!((note.task_id, question.task_id), (Some(task.id), Some(task.id)), "{ends:?}");
        // Counsel's drafts to the Chief about it, as `cf4 say chief --task T-<n>` writes them.
        let draft = |body: &str| match demo.board.say_or_tell(&counsel, &demo.project, "chief", body, Some(task.id)) {
            Ok(Said::Message(draft)) => draft,
            other => panic!("{ends:?}: {other:?}"),
        };
        let fresh = draft("First.");
        let affected = draft("Already marked read.");
        let declined = draft("To decline.");
        for one in [&fresh, &affected, &declined] {
            assert_eq!((one.task_id, one.withheld), (Some(task.id), Some(cf_proto::Withheld::Pending)), "{ends:?}");
        }
        // A store written before this change read these with the task they are about.
        ledger.mark_read(&[affected.id, declined.id], 1_500).unwrap();

        match ends {
            TaskEnds::Cancelled => {
                demo.board.task_cancel(&demo.chief, &demo.project, task.id, Some("not needed")).unwrap();
            }
            TaskEnds::AcceptedThenDeleted => {
                demo.board.task_finish(&demo.worker, None, "done").unwrap();
                let task = demo.board.may_accept(&demo.chief, &demo.project, task.id).unwrap();
                demo.board.accepted(task.id).unwrap();
                demo.board.task_delete(&you, &demo.project, task.id).unwrap();
            }
            TaskEnds::CancelledThenDeleted => {
                demo.board.task_cancel(&demo.chief, &demo.project, task.id, None).unwrap();
                demo.board.task_delete(&you, &demo.project, task.id).unwrap();
            }
        }
        let deleted = !matches!(ends, TaskEnds::Cancelled);

        // The team's own traffic is over, as before: read, and the question closed when deleted.
        for over in [&note, &question] {
            assert!(in_store(over.id).read_at_ms.is_some(), "{ends:?}: {over:?}");
        }
        assert_eq!(ledger.question_closed(question.id).unwrap(), deleted, "{ends:?}");
        // The drafts wait for the person still, the fresh one unread.
        let waiting: Vec<i64> = ledger.pending_approvals(demo.project.id).unwrap().iter().map(|m| m.id).collect();
        assert_eq!(waiting, [fresh.id, affected.id, declined.id], "{ends:?}");
        assert_eq!(in_store(fresh.id).read_at_ms, None, "{ends:?}");
        assert_eq!(in_store(fresh.id).task_id, (!deleted).then_some(task.id), "{ends:?}");
        // Whatever else waits for the Chief, nothing of the drafts' is brought.
        let brought = read(&demo, &demo.chief);
        assert!(brought.iter().all(|m| ![fresh.id, affected.id, declined.id].contains(&m.id)), "{ends:?}: {brought:?}");

        // Revised by its Counsel, and a stale approval (with or without the person's text): nothing.
        let stale = |id: i64, reviewed: Option<u32>, body: Option<&str>| {
            let refused = demo.board.message_approve(&you, &demo.project, id, body, reviewed);
            assert!(matches!(refused, Err(BoardError::Refused(_))), "{ends:?}: {refused:?}");
        };
        for one in [&fresh, &affected] {
            let before = in_store(one.id).read_at_ms;
            let revised = demo.board.message_revise(&counsel, &demo.project, one.id, &format!("{} Revised.", one.body));
            assert_eq!(revised.unwrap().revision, 1, "{ends:?}");
            stale(one.id, None, None);
            stale(one.id, Some(0), Some("The person's edit of the first text."));
            assert_eq!(in_store(one.id).read_at_ms, before, "{ends:?}: nothing revived");
            assert!(read(&demo, &demo.chief).is_empty(), "{ends:?}");
        }
        // Declined: never brought, and left as it was read.
        demo.board.message_decline(&you, &demo.project, declined.id, None).unwrap();
        assert_eq!(in_store(declined.id).read_at_ms, Some(1_500), "{ends:?}");
        assert!(read(&demo, &demo.chief).is_empty(), "{ends:?}");

        // Each revision reviewed, approved, is brought to the Chief once, as the store keeps it.
        for (one, edit) in [(&fresh, None), (&affected, Some("The person's text."))] {
            let sent = demo.board.message_approve(&you, &demo.project, one.id, edit, Some(1)).unwrap();
            assert_eq!(in_store(one.id), sent, "{ends:?}");
            assert_eq!((sent.withheld, sent.read_at_ms, sent.revision), (None, None, 1), "{ends:?}");
            let brought = read(&demo, &demo.chief);
            let ids: Vec<i64> = brought.iter().map(|m| m.id).collect();
            assert_eq!(ids, [one.id], "{ends:?}");
            let body = edit.map_or_else(|| format!("{} Revised.", one.body), str::to_owned);
            assert_eq!(brought[0].body, body, "{ends:?}");
            // Approved once: not again, and nothing more is brought.
            stale(one.id, Some(1), None);
            assert!(read(&demo, &demo.chief).is_empty(), "{ends:?}");
        }

        // The team's traffic stays over; the declined draft is never brought.
        for over in [&note, &question, &declined] {
            assert!(in_store(over.id).read_at_ms.is_some(), "{ends:?}: {over:?}");
        }
        assert_eq!(in_store(declined.id).withheld, Some(cf_proto::Withheld::Declined), "{ends:?}");
        assert!(ledger.pending_approvals(demo.project.id).unwrap().is_empty(), "{ends:?}");
    }
}

/// `BCC-04`: an unfinished task names its cancelled needs, and no other, alone and in a batch
/// alike, a batch without the need itself included; one cancelled names none. Who owns it is
/// `task show`'s to say, never a view's.
#[test]
fn an_unfinished_tasks_cancelled_needs_are_shown_alone_and_batched_alike() {
    let demo = demo();
    let (board, project, chief) = (&demo.board, &demo.project, &demo.chief);
    let need = given(&demo);
    let kept = board.task_new(chief, project, "Kept", "").unwrap();
    let backlog = board.task_new_with_needs(chief, project, "Backlog", "", &[need.id, kept.id], None).unwrap();
    let lined = board.task_new_given_as(chief, project, "Lined", "", "w1", None, &[need.id], None).unwrap();
    assert_eq!(lined.state, TaskState::Lined);
    board.task_cancel(chief, project, need.id, None).unwrap();
    let shown = |task: &Task| {
        let now = board.reread(task.id).unwrap();
        let alone = board.task_view(&now).unwrap();
        let tasks = board.ledger().tasks(project.id).unwrap();
        let batched = board.task_views(project.id, &tasks).unwrap();
        assert_eq!(batched.iter().find(|view| view.id == alone.id), Some(&alone));
        assert_eq!(board.task_views(project.id, std::slice::from_ref(&now)).unwrap(), std::slice::from_ref(&alone));
        assert_eq!((alone.owner.as_deref(), alone.caller_owns), (None, false));
        alone.cancelled_needs
    };
    assert_eq!(shown(&backlog), [task_label(need.id)]);
    assert_eq!(shown(&lined), [task_label(need.id)]);
    assert!(shown(&kept).is_empty());
    board.task_cancel(chief, project, backlog.id, None).unwrap();
    assert!(shown(&backlog).is_empty());
}

/// `TO-02`: `TaskView.outcome` is populated on `Done`, `Finished`, and `Checked` (defaulting
/// legacy `NULL` to `Success`) and `None` on other states; `TaskView.outcome_needs` lists
/// `Finished`/`Checked` prerequisites with `Partial`/`Blocked` outcomes for unfinished tasks,
/// suppresses `slot_wait`, and matches identically between `task_view` and `task_views`.
#[test]
fn to02_task_view_and_task_views_populate_outcome_and_outcome_needs_identically() {
    use cf_proto::{OutcomeNeed, TaskOutcome};

    let demo = demo();
    let (board, project, chief, w1) = (&demo.board, &demo.project, &demo.chief, &demo.worker);

    let same_view = |task_id: i64| {
        let now = board.reread(task_id).unwrap();
        let alone = board.task_view(&now).unwrap();
        let all = board.ledger().tasks(project.id).unwrap();
        let batched = board.task_views(project.id, &all).unwrap();
        assert_eq!(batched.iter().find(|v| v.id == alone.id), Some(&alone));
        assert_eq!(board.task_views(project.id, std::slice::from_ref(&now)).unwrap(), std::slice::from_ref(&alone));
        alone
    };

    // Backlog, Queued, Working -> outcome is None.
    let p_partial = board.task_new_given(chief, project, "Partial", "", "w1").unwrap();
    assert_eq!(same_view(p_partial.id).outcome, None);
    board.inbox(w1, project).unwrap();
    assert_eq!(same_view(p_partial.id).outcome, None);

    // Done with `Partial` -> outcome is Some(Partial); Finished -> Some(Partial).
    board.task_finish_with_outcome(w1, Some(p_partial.id), "half", Some(TaskOutcome::Partial)).unwrap();
    assert_eq!(same_view(p_partial.id).outcome, Some(TaskOutcome::Partial));
    board.accepted_with_outcome(p_partial.id, None).unwrap();
    assert_eq!(same_view(p_partial.id).outcome, Some(TaskOutcome::Partial));

    // Legacy Finished row with NULL outcome in SQLite -> effective_outcome() = Some(Success).
    let legacy_ok = board.task_new(chief, project, "Legacy ok", "").unwrap();
    board.ledger().task_set_state(legacy_ok.id, TaskState::Finished, 1_000).unwrap();
    assert_eq!(board.reread(legacy_ok.id).unwrap().outcome, None);
    assert_eq!(same_view(legacy_ok.id).outcome, Some(TaskOutcome::Success));

    // Second prerequisite finished `Blocked`.
    let p_blocked = board.task_new_given(chief, project, "Blocked", "", "w1").unwrap();
    board.inbox(w1, project).unwrap();
    board.task_finish_with_outcome(w1, Some(p_blocked.id), "nope", Some(TaskOutcome::Blocked)).unwrap();
    board.accepted_with_outcome(p_blocked.id, None).unwrap();

    // Unfinished Backlog and Lined tasks needing p_partial, p_blocked, and legacy_ok.
    let backlog = board
        .task_new_with_needs(chief, project, "Backlog dep", "", &[p_partial.id, p_blocked.id, legacy_ok.id], None)
        .unwrap();
    let lined = board
        .task_new_given_as(chief, project, "Lined dep", "", "w1", None, &[p_partial.id, legacy_ok.id], None)
        .unwrap();
    assert_eq!(lined.state, TaskState::Lined);

    let backlog_view = same_view(backlog.id);
    assert_eq!(backlog_view.outcome, None);
    assert_eq!(
        backlog_view.outcome_needs,
        vec![
            OutcomeNeed { id: task_label(p_partial.id), outcome: TaskOutcome::Partial },
            OutcomeNeed { id: task_label(p_blocked.id), outcome: TaskOutcome::Blocked },
        ]
    );
    let lined_view = same_view(lined.id);
    assert_eq!(lined_view.slot_wait, None, "held by unmet non-success need, not by slot");
    assert_eq!(
        lined_view.outcome_needs,
        vec![OutcomeNeed { id: task_label(p_partial.id), outcome: TaskOutcome::Partial }]
    );

    // Cancelled task clears outcome_needs and has outcome = None.
    board.task_cancel(chief, project, backlog.id, None).unwrap();
    let cancelled_view = same_view(backlog.id);
    assert_eq!((cancelled_view.outcome, cancelled_view.outcome_needs.is_empty()), (None, true));
}
