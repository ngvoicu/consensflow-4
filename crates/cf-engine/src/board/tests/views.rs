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
    let t2 = demo.board.task_new_with_needs(&demo.chief, &demo.project, "Two", "Depends on one", &[t1.id]).unwrap();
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
    let (logged, has_more) = demo.board.log_page(&you, &demo.project, None, None, None).unwrap();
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
    let l = leads(true);
    let you = Caller::Person;
    let c_member =
        l.board.member_add(&you, &l.project, "counsel", MemberRole::Counsel, "claude", None, &[], "p-counsel").unwrap();
    let counsel = l.board.caller(Some("p-counsel")).unwrap();

    // Counsel cannot have own_hands, cannot create tasks, cannot take tasks.
    assert!(matches!(l.board.member_hands(&you, &l.project, "counsel", true), Err(BoardError::Refused(_))));
    assert!(matches!(l.board.task_new(&counsel, &l.project, "No", "No"), Err(BoardError::NotAllowed(_))));
    assert!(matches!(
        l.board.task_new_given(l.chief(), &l.project, "No", "No", "counsel"),
        Err(BoardError::Refused(_))
    ));

    // Counsel can switch harnesses/models like Chief and leads.
    assert_eq!(l.board.member_to_switch(&you, &l.project, "counsel").unwrap().id, c_member.id);

    // Counsel can read the full project message log (unlike workers/Chief/leads).
    assert!(l.board.log_page(&counsel, &l.project, None, None, None).is_ok());
    assert!(matches!(l.board.log_page(l.chief(), &l.project, None, None, None), Err(BoardError::NotAllowed(_))));
    assert!(matches!(l.board.log_page(&l.w1, &l.project, None, None, None), Err(BoardError::NotAllowed(_))));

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
    assert!(l.unread_for(l.chief()).is_empty(), "pending draft must NOT appear in Chief inbox");

    let draft_second = l.board.say(&counsel, &l.project, "chief", "Add regression test for logout.").unwrap();
    assert_eq!(draft_second.withheld, Some(cf_proto::Withheld::Pending));

    let pending = l.board.pending_approvals(&you, &l.project).unwrap();
    assert_eq!(pending.len(), 2);

    // Non-person callers cannot approve or decline.
    assert!(matches!(
        l.board.message_approve(&counsel, &l.project, draft_chief.id, None),
        Err(BoardError::NotAllowed(_))
    ));
    assert!(matches!(
        l.board.message_decline(l.chief(), &l.project, draft_second.id, None),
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
            },
            2_000,
        )
        .unwrap();
    l.board.ledger().message_set_withheld(stale_lead_draft.id, Some(cf_proto::Withheld::Pending)).unwrap();
    assert!(matches!(
        l.board.message_approve(&you, &l.project, stale_lead_draft.id, None),
        Err(BoardError::Refused(_))
    ));
    l.board.message_decline(&you, &l.project, stale_lead_draft.id, Some("stale")).unwrap();

    // Approving with edited body releases immediately to Chief's inbox!
    let approved = l
        .board
        .message_approve(&you, &l.project, draft_chief.id, Some("Please review auth.rs before merging."))
        .unwrap();
    assert_eq!(approved.withheld, None);
    assert_eq!(approved.body, "Please review auth.rs before merging.");
    let chief_unread = l.unread_for(l.chief());
    assert_eq!(chief_unread.len(), 1);
    assert_eq!(chief_unread[0].body, "Please review auth.rs before merging.");

    // Declining marks Declined, keeps Chief's inbox without it, and writes a board note to Counsel!
    let declined = l.board.message_decline(&you, &l.project, draft_second.id, Some("Already covered")).unwrap();
    assert_eq!(declined.withheld, Some(cf_proto::Withheld::Declined));
    let counsel_unread = l.board.ledger().unread_for_member(c_member.id).unwrap();
    assert!(counsel_unread.iter().any(|m| m.body.contains("declined") && m.body.contains("Already covered")));

    // Chief can reply back to Counsel directly once engaged.
    let reply = l.board.say(l.chief(), &l.project, "counsel", "Checked auth.rs — looks good.").unwrap();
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
            &cf_ledger::NewMessage { project_id, to, from, task_id, kind: MessageKind::Note, body, reply_to: None },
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
    let (page, has_more) = demo.board.log_page(&you, &demo.project, None, None, Some(2)).unwrap();
    assert_eq!(page.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["four", "five"]);
    assert!(has_more);
    let (page2, has_more2) = demo.board.log_page(&you, &demo.project, None, Some(page[0].id), Some(2)).unwrap();
    assert_eq!(page2.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["two", "three"]);
    assert!(has_more2);
    let (page3, has_more3) = demo.board.log_page(&you, &demo.project, None, Some(page2[0].id), Some(2)).unwrap();
    assert_eq!(page3.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["one"]);
    assert!(!has_more3);

    // Restricted to a task.
    let (only_a, has_more_a) = demo.board.log_page(&you, &demo.project, Some(task_a.id), None, Some(10)).unwrap();
    assert_eq!(only_a.iter().map(|m| m.id).collect::<Vec<_>>(), [m2.id, m4.id]);
    assert!(!has_more_a);
    let (only_b, _) = demo.board.log_page(&you, &demo.project, Some(task_b.id), None, Some(10)).unwrap();
    assert_eq!(only_b.iter().map(|m| m.id).collect::<Vec<_>>(), [m5.id]);

    // Limit clamping: 0 and None mean the default (all five fit), a huge limit is capped but still returns all.
    for limit in [None, Some(0), Some(u32::MAX)] {
        let (all, more) = demo.board.log_page(&you, &demo.project, None, None, limit).unwrap();
        assert_eq!(all.len(), 5, "limit {limit:?}");
        assert!(!more, "limit {limit:?}");
        assert_eq!(all.first().map(|m| m.body.as_str()), Some("one"));
        assert_eq!(all.last().map(|m| m.body.as_str()), Some("five"));
    }

    // Nothing was marked read, and a worker may not read the project log page.
    assert!(demo.board.ledger().message(m5.id).unwrap().unwrap().read_at_ms.is_none());
    assert!(matches!(
        demo.board.log_page(&demo.worker, &demo.project, None, None, Some(2)),
        Err(BoardError::NotAllowed(_))
    ));
    assert!(matches!(
        demo.board.log_page(&demo.chief, &demo.project, None, None, Some(2)),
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

    let (page, has_more) = demo.board.log_page(&counsel1, &demo.project, None, None, Some(2)).unwrap();
    assert_eq!(page.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["v2", "v3"], "{page:?}");
    assert!(has_more, "older visible v1 remains");
    let (older, older_more) = demo.board.log_page(&counsel1, &demo.project, None, Some(page[0].id), Some(2)).unwrap();
    assert_eq!(older.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), ["v1"]);
    assert!(!older_more);
    // The person sees everything, including the sibling-private rows.
    let (all, _) = demo.board.log_page(&you, &demo.project, None, None, Some(10)).unwrap();
    assert_eq!(all.len(), 6);
}
