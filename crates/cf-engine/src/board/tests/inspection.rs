use std::sync::Arc;

use cf_base::time::ManualClock;
use cf_ledger::{Ledger, Party};
use cf_proto::board::message_label;
use cf_proto::{BoardTaskFilter, MemberRole, MessageKind, TaskState, Withheld};

use super::*;
use crate::board::inspection::{compact_preview, task_matches_filter, COMPACT_PREVIEW_CHARS, COUNSEL_COPY_MAX_BYTES};

#[test]
fn compact_preview_collapses_whitespace_and_truncates_unicode_cleanly() {
    assert_eq!(COMPACT_PREVIEW_CHARS, 120);

    // Empty and whitespace-only inputs.
    assert_eq!(compact_preview("", 120), (String::new(), false));
    assert_eq!(compact_preview("   \n\t\r\n  ", 120), (String::new(), false));

    // Whitespace normalization without truncation.
    assert_eq!(compact_preview("  hello\n\n  world\t!  ", 120), ("hello world !".to_owned(), false));

    // Exact boundary (including trailing whitespace) does not truncate.
    assert_eq!(compact_preview("hello", 5), ("hello".to_owned(), false));
    assert_eq!(compact_preview("  hello   \n", 5), ("hello".to_owned(), false));
    assert_eq!(compact_preview("a\n\nb", 3), ("a b".to_owned(), false));

    // Over limit truncates cleanly to <= max_chars and trims trailing space before ellipsis.
    let (preview, truncated) = compact_preview("hello!", 5);
    assert!(truncated);
    assert_eq!(preview, "hell…");
    assert_eq!(preview.chars().count(), 5);

    let (preview, truncated) = compact_preview("hi world", 4);
    assert!(truncated);
    assert_eq!(preview, "hi…");
    assert!(preview.chars().count() <= 4);

    let (preview, truncated) = compact_preview("hello   world", 5);
    assert!(truncated);
    assert_eq!(preview, "hell…");

    // Multi-byte Unicode scalar values never split a UTF-8 sequence.
    let (preview, truncated) = compact_preview("café 日本語 🚀✨ done", 8);
    assert!(truncated);
    assert_eq!(preview, "café 日本…");
    assert_eq!(preview.chars().count(), 8);

    // Tiny budgets.
    assert_eq!(compact_preview("a", 1), ("a".to_owned(), false));
    assert_eq!(compact_preview("ab", 1), ("…".to_owned(), true));
    assert_eq!(compact_preview("", 0), (String::new(), false));
    assert_eq!(compact_preview("ab", 0), (String::new(), true));

    // Default 120-char budget.
    let long = format!("{} {}", "α".repeat(90), "β".repeat(90));
    let (preview, truncated) = compact_preview(&long, COMPACT_PREVIEW_CHARS);
    assert!(truncated);
    assert!(preview.ends_with('…'));
    assert_eq!(preview.chars().count(), COMPACT_PREVIEW_CHARS);
}

#[test]
fn task_matches_filter_covers_every_task_state() {
    let cases = [
        // (state, active, waiting)
        (TaskState::Backlog, true, true),
        (TaskState::Lined, true, true),
        (TaskState::Queued, true, true),
        (TaskState::Working, true, false),
        (TaskState::Waiting, true, true),
        (TaskState::Done, true, true),
        (TaskState::Reopened, true, false),
        (TaskState::Finished, false, false),
        (TaskState::Checked, false, false),
        (TaskState::Cancelled, false, false),
    ];
    for (state, active, waiting) in cases {
        assert_eq!(task_matches_filter(state, BoardTaskFilter::Active), active, "Active mismatch for {state:?}");
        assert_eq!(task_matches_filter(state, BoardTaskFilter::Waiting), waiting, "Waiting mismatch for {state:?}");
    }
}

struct CounselTeam {
    board: Board,
    project: Project,
    other_project: Project,
    chief: Caller,
    lead: Caller,
    worker: Caller,
    counsel1: Caller,
    counsel2: Caller,
    other_counsel: Caller,
    other_worker: Caller,
}

fn counsel_team() -> CounselTeam {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let project = started(&board, "/work/p1", Some("p1"), "p1-chief");
    board.member_add(&you, &project, "lead1", MemberRole::Lead, "pi", None, &[], "p1-lead1").unwrap();
    board.member_add(&you, &project, "w1", MemberRole::Worker, "pi", None, &[], "p1-w1").unwrap();
    board.member_add(&you, &project, "counsel1", MemberRole::Counsel, "pi", None, &[], "p1-c1").unwrap();
    board.member_add(&you, &project, "counsel2", MemberRole::Counsel, "pi", None, &[], "p1-c2").unwrap();

    let other_project = started(&board, "/work/p2", Some("p2"), "p2-chief");
    board.member_add(&you, &other_project, "w2", MemberRole::Worker, "pi", None, &[], "p2-w2").unwrap();
    board.member_add(&you, &other_project, "counselx", MemberRole::Counsel, "pi", None, &[], "p2-cx").unwrap();

    CounselTeam {
        chief: board.caller(Some("p1-chief")).unwrap(),
        lead: board.caller(Some("p1-lead1")).unwrap(),
        worker: board.caller(Some("p1-w1")).unwrap(),
        counsel1: board.caller(Some("p1-c1")).unwrap(),
        counsel2: board.caller(Some("p1-c2")).unwrap(),
        other_counsel: board.caller(Some("p2-cx")).unwrap(),
        other_worker: board.caller(Some("p2-w2")).unwrap(),
        board,
        project,
        other_project,
    }
}

#[test]
fn project_log_permission_allows_person_and_active_same_project_counsel_only() {
    let t = counsel_team();
    assert!(Board::can_read_project_log(&Caller::Person, &t.project));
    assert!(Board::can_read_project_log(&t.counsel1, &t.project));
    assert!(Board::can_read_project_log(&t.counsel2, &t.project));

    // Operational roles cannot read the project-wide log.
    assert!(!Board::can_read_project_log(&t.chief, &t.project));
    assert!(!Board::can_read_project_log(&t.lead, &t.project));
    assert!(!Board::can_read_project_log(&t.worker, &t.project));

    // Cross-project Counsel is denied.
    assert!(!Board::can_read_project_log(&t.other_counsel, &t.project));
    assert!(!Board::can_read_project_log(&t.counsel1, &t.other_project));

    // Removed (`left`) Counsel is denied even if caller struct is stale.
    let mut left_counsel = member_of(&t.counsel2).clone();
    left_counsel.left = true;
    assert!(!Board::can_read_project_log(&Caller::Member(left_counsel), &t.project));
}

#[test]
fn sibling_counsel_ids_includes_active_renamed_and_removed_counsels() {
    let t = counsel_team();
    let c1_id = member_of(&t.counsel1).id;
    let c2_id = member_of(&t.counsel2).id;

    // Person and non-Counsel members have no sibling Counsels.
    assert!(t.board.sibling_counsel_ids(&Caller::Person, t.project.id).unwrap().is_empty());
    assert!(t.board.sibling_counsel_ids(&t.chief, t.project.id).unwrap().is_empty());
    assert!(t.board.sibling_counsel_ids(&t.lead, t.project.id).unwrap().is_empty());
    assert!(t.board.sibling_counsel_ids(&t.worker, t.project.id).unwrap().is_empty());

    // Active sibling Counsel is excluded from counsel1's view (and vice versa).
    assert_eq!(t.board.sibling_counsel_ids(&t.counsel1, t.project.id).unwrap(), vec![c2_id]);
    assert_eq!(t.board.sibling_counsel_ids(&t.counsel2, t.project.id).unwrap(), vec![c1_id]);

    // Seed private, draft, and approved messages involving counsel2 before rename/removal.
    let private_c2 = t.board.say(&Caller::Person, &t.project, "counsel2", "Private to c2").unwrap();
    let draft_c2 = t.board.say(&t.counsel2, &t.project, "chief", "Pending from c2").unwrap();
    let approved_c2 = t.board.say(&t.counsel2, &t.project, "chief", "Approved from c2").unwrap();
    t.board.message_approve(&Caller::Person, &t.project, approved_c2.id, None, None).unwrap();
    let own_c1 = t.board.say(&Caller::Person, &t.project, "counsel1", "Private to c1").unwrap();
    let team_note = t.board.say(&Caller::Person, &t.project, "chief", "Team status").unwrap();

    // Rename counsel2 -> still a sibling Counsel.
    t.board.ledger().member_rename(c2_id, "counsel-renamed").unwrap();
    assert_eq!(t.board.sibling_counsel_ids(&t.counsel1, t.project.id).unwrap(), vec![c2_id]);

    // Remove counsel2 -> former/removed Counsel STILL stays in sibling_counsel_ids.
    t.board.member_remove(&Caller::Person, &t.project, "counsel-renamed").unwrap();
    assert_eq!(t.board.sibling_counsel_ids(&t.counsel1, t.project.id).unwrap(), vec![c2_id]);

    let all = t.board.ledger().history_of(t.project.id).unwrap();
    let filtered = t.board.without_sibling_counsels(&t.counsel1, t.project.id, all.clone()).unwrap();
    let visible_ids: Vec<i64> = filtered.iter().map(|m| m.id).collect();
    assert!(visible_ids.contains(&own_c1.id));
    assert!(visible_ids.contains(&team_note.id));
    assert!(!visible_ids.contains(&private_c2.id));
    assert!(!visible_ids.contains(&draft_c2.id));
    assert!(!visible_ids.contains(&approved_c2.id));

    // Person still sees all messages including the former Counsel's.
    let person_all = t.board.without_sibling_counsels(&Caller::Person, t.project.id, all).unwrap();
    assert!(person_all.iter().any(|m| m.id == private_c2.id));
    assert!(person_all.iter().any(|m| m.id == approved_c2.id));
}

#[test]
fn can_inspect_member_history_enforces_role_project_and_counsel_boundaries() {
    let t = counsel_team();
    let chief_m = member_of(&t.chief);
    let lead_m = member_of(&t.lead);
    let worker_m = member_of(&t.worker);
    let c1_m = member_of(&t.counsel1);
    let c2_m = member_of(&t.counsel2);
    let other_w = member_of(&t.other_worker);

    // Person: allowed in same project, NotFound for cross-project target.
    for target in [chief_m, lead_m, worker_m, c1_m, c2_m] {
        assert!(t.board.can_inspect_member_history(&Caller::Person, &t.project, target).is_ok());
    }
    assert!(matches!(
        t.board.can_inspect_member_history(&Caller::Person, &t.project, other_w),
        Err(BoardError::NotFound(_))
    ));

    // Counsel: allowed for self and non-Counsels in same project; refused for active OR former sibling Counsel.
    for target in [c1_m, chief_m, lead_m, worker_m] {
        assert!(t.board.can_inspect_member_history(&t.counsel1, &t.project, target).is_ok());
    }
    let err = t.board.can_inspect_member_history(&t.counsel1, &t.project, c2_m).unwrap_err();
    assert!(matches!(err, BoardError::Refused(ref why) if why == "Counsel does not read another Counsel"), "{err:?}");

    let mut former_c2 = c2_m.clone();
    former_c2.left = true;
    let err = t.board.can_inspect_member_history(&t.counsel1, &t.project, &former_c2).unwrap_err();
    assert!(matches!(err, BoardError::Refused(ref why) if why == "Counsel does not read another Counsel"), "{err:?}");

    assert!(matches!(
        t.board.can_inspect_member_history(&t.counsel1, &t.project, other_w),
        Err(BoardError::NotFound(_))
    ));

    // Operational roles: allowed for self only; refused for any other member.
    assert!(t.board.can_inspect_member_history(&t.chief, &t.project, chief_m).is_ok());
    assert!(t.board.can_inspect_member_history(&t.worker, &t.project, worker_m).is_ok());
    for (caller, target) in [(&t.chief, worker_m), (&t.chief, c1_m), (&t.lead, chief_m), (&t.worker, chief_m)] {
        let err = t.board.can_inspect_member_history(caller, &t.project, target).unwrap_err();
        assert!(
            matches!(err, BoardError::Refused(ref why) if why == "a team member reads only its own history"),
            "{err:?}"
        );
    }

    // Cross-project and left callers are rejected with NotAllowed before target checks.
    assert!(matches!(
        t.board.can_inspect_member_history(&t.other_counsel, &t.project, chief_m),
        Err(BoardError::NotAllowed(_))
    ));
    assert!(matches!(
        t.board.can_inspect_member_history(&Caller::Member(former_c2), &t.project, chief_m),
        Err(BoardError::NotAllowed(_))
    ));
}

#[test]
fn authorize_message_by_id_enforces_direct_and_scoped_rules_with_counsel_isolation() {
    let t = counsel_team();
    let chief_m = member_of(&t.chief);
    let worker_m = member_of(&t.worker);
    let c2_m = member_of(&t.counsel2);

    // Seed messages across parties, including a deleted task message and Counsel2 drafts/exchanges.
    let task = t.board.task_new_given(&t.chief, &t.project, "Fix", "Fix bug", "w1").unwrap();
    t.board.inbox(&t.worker, &t.project).unwrap();
    let worker_q = t.board.ask(&t.worker, Some(task.id), "Which file?").unwrap();
    t.board.inbox(&t.chief, &t.project).unwrap();
    t.board.task_cancel(&t.chief, &t.project, task.id, None).unwrap();
    t.board.task_delete(&Caller::Person, &t.project, task.id).unwrap();

    let chief_unread = t.board.say(&Caller::Person, &t.project, "chief", "Unread for chief").unwrap();
    let c1_draft = t.board.say(&t.counsel1, &t.project, "chief", "c1 pending draft").unwrap();
    let c2_private = t.board.say(&Caller::Person, &t.project, "counsel2", "c2 private").unwrap();
    let c2_draft = t.board.say(&t.counsel2, &t.project, "chief", "c2 pending draft").unwrap();
    let c2_declined = t.board.say(&t.counsel2, &t.project, "chief", "c2 declined draft").unwrap();
    t.board.message_decline(&Caller::Person, &t.project, c2_declined.id, Some("no")).unwrap();
    let c2_approved = t.board.say(&t.counsel2, &t.project, "chief", "c2 approved note").unwrap();
    t.board.message_approve(&Caller::Person, &t.project, c2_approved.id, None, None).unwrap();
    t.board.ledger().mark_read(&[c2_approved.id], 2_000).unwrap();
    let other_proj_msg = t.board.say(&Caller::Person, &t.other_project, "chief", "Other project").unwrap();

    // 1. Direct by-ID without `of` (`scoped_member = None`):
    // Person reads any project message (preserving deleted-task id), gets NotFound for cross-project/missing.
    let fetched =
        t.board.authorize_message_by_id(&Caller::Person, &t.project, None, worker_q.id, "the project").unwrap();
    assert_eq!(fetched.task_id, Some(task.id));
    assert!(t.board.authorize_message_by_id(&Caller::Person, &t.project, None, c2_draft.id, "the project").is_ok());
    let err = t
        .board
        .authorize_message_by_id(&Caller::Person, &t.project, None, other_proj_msg.id, "the project")
        .unwrap_err();
    assert!(
        matches!(err, BoardError::NotFound(ref s) if s == &format!("{} is not in the project's history", message_label(other_proj_msg.id)))
    );

    // Counsel1 reads non-Counsel and own messages directly WITHOUT `of`!
    assert_eq!(
        t.board.authorize_message_by_id(&t.counsel1, &t.project, None, worker_q.id, "the project").unwrap().id,
        worker_q.id
    );
    assert_eq!(
        t.board.authorize_message_by_id(&t.counsel1, &t.project, None, c1_draft.id, "the project").unwrap().id,
        c1_draft.id
    );

    // Counsel1 gets indistinguishable NotFound for missing, cross-project, AND every sibling Counsel2 message.
    for hidden_id in [99_999, other_proj_msg.id, c2_private.id, c2_draft.id, c2_declined.id, c2_approved.id] {
        let err = t.board.authorize_message_by_id(&t.counsel1, &t.project, None, hidden_id, "the project").unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("{} is not in the project's history", message_label(hidden_id)),
            "id={hidden_id}"
        );
        assert!(matches!(err, BoardError::NotFound(_)));
    }

    // Even after counsel2 is removed, counsel1 STILL cannot read former counsel2's messages by ID!
    t.board.member_remove(&Caller::Person, &t.project, "counsel2").unwrap();
    for hidden_id in [c2_private.id, c2_draft.id, c2_approved.id] {
        assert!(matches!(
            t.board.authorize_message_by_id(&t.counsel1, &t.project, None, hidden_id, "the project"),
            Err(BoardError::NotFound(_))
        ));
    }

    // Non-Counsel (Chief, Lead, Worker) calling unscoped direct by-ID is rejected BEFORE lookup with NotAllowed.
    for caller in [&t.chief, &t.lead, &t.worker, &t.other_counsel] {
        assert!(matches!(
            t.board.authorize_message_by_id(caller, &t.project, None, 99_999, "the project"),
            Err(BoardError::NotAllowed(_))
        ));
    }

    // 2. Scoped by-ID (`scoped_member = Some(target)`):
    // Permission check runs BEFORE message lookup (even for nonexistent ID 99_999).
    assert!(matches!(
        t.board.authorize_message_by_id(&t.chief, &t.project, Some(worker_m), 99_999, "w1"),
        Err(BoardError::Refused(ref why)) if why == "a team member reads only its own history"
    ));
    assert!(matches!(
        t.board.authorize_message_by_id(&t.counsel1, &t.project, Some(c2_m), 99_999, "counsel2"),
        Err(BoardError::Refused(ref why)) if why == "Counsel does not read another Counsel"
    ));

    // Chief cannot read unread incoming message or pending draft via its own scoped history.
    assert!(matches!(
        t.board.authorize_message_by_id(&t.chief, &t.project, Some(chief_m), chief_unread.id, "the Chief"),
        Err(BoardError::NotFound(_))
    ));
    assert!(matches!(
        t.board.authorize_message_by_id(&t.chief, &t.project, Some(chief_m), c1_draft.id, "the Chief"),
        Err(BoardError::NotFound(_))
    ));
    // Chief CAN read already-read message addressed to it (including approved note from Counsel2).
    assert_eq!(
        t.board.authorize_message_by_id(&t.chief, &t.project, Some(chief_m), c2_approved.id, "the Chief").unwrap().id,
        c2_approved.id
    );
    // Counsel1 reading Chief's history can read Chief's unread non-Counsel note, NOT sibling Counsel2's approved note.
    assert_eq!(
        t.board
            .authorize_message_by_id(&t.counsel1, &t.project, Some(chief_m), chief_unread.id, "the Chief")
            .unwrap()
            .id,
        chief_unread.id
    );
    assert!(matches!(
        t.board.authorize_message_by_id(&t.counsel1, &t.project, Some(chief_m), c2_approved.id, "the Chief"),
        Err(BoardError::NotFound(_))
    ));
    // Person reading Chief's history does not see withheld drafts to Chief, nor replaced incoming messages.
    assert!(matches!(
        t.board.authorize_message_by_id(&Caller::Person, &t.project, Some(chief_m), c1_draft.id, "the Chief"),
        Err(BoardError::NotFound(_))
    ));
    t.board.ledger().message_set_withheld(chief_unread.id, Some(Withheld::Replaced)).unwrap();
    assert!(matches!(
        t.board.authorize_message_by_id(&Caller::Person, &t.project, Some(chief_m), chief_unread.id, "the Chief"),
        Err(BoardError::NotFound(_))
    ));
}

#[test]
fn is_message_visible_in_log_checks_project_role_and_siblings() {
    let t = counsel_team();
    let c2_id = member_of(&t.counsel2).id;
    let c1_note = t.board.say(&Caller::Person, &t.project, "counsel1", "hi c1").unwrap();
    let c2_note = t.board.say(&Caller::Person, &t.project, "counsel2", "hi c2").unwrap();
    let other_msg = t.board.say(&Caller::Person, &t.other_project, "chief", "other").unwrap();

    assert!(Board::is_message_visible_in_log(&Caller::Person, &t.project, &c2_note, &[]));
    assert!(!Board::is_message_visible_in_log(&Caller::Person, &t.project, &other_msg, &[]));

    assert!(Board::is_message_visible_in_log(&t.counsel1, &t.project, &c1_note, &[c2_id]));
    assert!(!Board::is_message_visible_in_log(&t.counsel1, &t.project, &c2_note, &[c2_id]));
    assert!(!Board::is_message_visible_in_log(&t.chief, &t.project, &c1_note, &[]));
    assert!(!Board::is_message_visible_in_log(&t.other_counsel, &t.project, &c1_note, &[]));
}

#[test]
fn counsel_copy_is_person_only_targets_counsel_and_preserves_isolation() {
    let t = counsel_team();

    // Every non-Person caller is rejected with NotAllowed BEFORE any member lookup or body validation.
    for caller in [&t.chief, &t.lead, &t.worker, &t.counsel1, &t.counsel2] {
        let err = t.board.counsel_copy(caller, &t.project, "nonexistent", "", None).unwrap_err();
        assert!(
            matches!(err, BoardError::NotAllowed(ref why) if why == "only the user may send a copy to Counsel"),
            "{err:?}"
        );
    }

    // Empty / whitespace-only body is refused.
    assert!(matches!(
        t.board.counsel_copy(&Caller::Person, &t.project, "counsel2", "   \n\t ", None),
        Err(BoardError::Refused(_))
    ));

    // Oversized body is refused.
    let huge = "x".repeat(COUNSEL_COPY_MAX_BYTES + 1);
    assert!(matches!(
        t.board.counsel_copy(&Caller::Person, &t.project, "counsel2", &huge, None),
        Err(BoardError::Refused(_))
    ));

    // Non-Counsel targets are refused cleanly.
    for non_counsel in ["chief", "lead1", "w1"] {
        let err = t.board.counsel_copy(&Caller::Person, &t.project, non_counsel, "Snippet", None).unwrap_err();
        assert!(matches!(err, BoardError::Refused(ref why) if why.contains("not a Counsel")), "{non_counsel}: {err:?}");
    }

    // Missing or cross-project targets return NotFound.
    assert!(matches!(
        t.board.counsel_copy(&Caller::Person, &t.project, "nobody", "Snippet", None),
        Err(BoardError::NotFound(_))
    ));
    assert!(matches!(
        t.board.counsel_copy(&Caller::Person, &t.project, "counselx", "Snippet", None),
        Err(BoardError::NotFound(_))
    ));

    // Valid copy without source (or whitespace-only source).
    let plain = t.board.counsel_copy(&Caller::Person, &t.project, "counsel2", "  Key finding here.  ", None).unwrap();
    assert_eq!(plain.from, Party::Person);
    assert_eq!(plain.to, Party::Member(member_of(&t.counsel2).id));
    assert_eq!(plain.task_id, None);
    assert_eq!(plain.kind, MessageKind::Note);
    assert_eq!(plain.withheld, None);
    assert_eq!(plain.body, "[Copy shared by the user]\n\nKey finding here.");

    let blank_src =
        t.board.counsel_copy(&Caller::Person, &t.project, "counsel2", "Another snippet.", Some("  \n\t ")).unwrap();
    assert_eq!(blank_src.body, "[Copy shared by the user]\n\nAnother snippet.");

    // Valid copy with explicit source (collapses newlines/whitespace in attribution header).
    let sourced = t
        .board
        .counsel_copy(&Caller::Person, &t.project, "counsel2", "Review this diff.", Some("  from\n@counsel1  "))
        .unwrap();
    assert_eq!(sourced.body, "[Copy shared by the user — from @counsel1]\n\nReview this diff.");

    // Isolation intact: counsel2 sees its copy, counsel1 CANNOT see it via log_page or authorize_message_by_id!
    assert_eq!(
        t.board.authorize_message_by_id(&t.counsel2, &t.project, None, sourced.id, "the project").unwrap().id,
        sourced.id
    );
    assert!(matches!(
        t.board.authorize_message_by_id(&t.counsel1, &t.project, None, sourced.id, "the project"),
        Err(BoardError::NotFound(_))
    ));
    let (c1_log, _) = t.board.log_page(&t.counsel1, &t.project, None, None, Some(50), None).unwrap();
    assert!(!c1_log.iter().any(|m| m.id == sourced.id));

    // Removed Counsel cannot receive a copy.
    t.board.member_remove(&Caller::Person, &t.project, "counsel2").unwrap();
    assert!(matches!(
        t.board.counsel_copy(&Caller::Person, &t.project, "counsel2", "Too late", None),
        Err(BoardError::NotFound(_))
    ));

    // Also verify log_page rejects removed/left Counsel cleanly via shared can_read_project_log.
    let mut left_c2 = member_of(&t.counsel2).clone();
    left_c2.left = true;
    assert!(matches!(
        t.board.log_page(&Caller::Member(left_c2), &t.project, None, None, Some(10), None),
        Err(BoardError::NotAllowed(_))
    ));
}

#[test]
fn visible_history_messages_hides_unread_and_withheld_incoming_for_non_counsel_members() {
    let t = counsel_team();
    let chief_m = member_of(&t.chief);
    let worker_m = member_of(&t.worker);
    let c2_m = member_of(&t.counsel2);

    let task = t.board.task_new_given(&t.chief, &t.project, "Build", "Do work", "w1").unwrap();
    t.board.inbox(&t.worker, &t.project).unwrap();
    let m_a = t.board.say(&t.chief, &t.project, "w1", "Note A read").unwrap();
    t.board.ledger().mark_read(&[m_a.id], 2_000).unwrap();
    let m_b = t.board.say(&t.chief, &t.project, "w1", "Note B unread").unwrap();
    let w_sent = t.board.ask(&t.worker, Some(task.id), "Worker outgoing unread by chief").unwrap();
    let c1_draft = t.board.say(&t.counsel1, &t.project, "chief", "Pending c1 draft").unwrap();
    let c2_approved = t.board.say(&t.counsel2, &t.project, "chief", "Approved c2 note").unwrap();
    t.board.message_approve(&Caller::Person, &t.project, c2_approved.id, None, None).unwrap();
    t.board.ledger().mark_read(&[c2_approved.id], 2_100).unwrap();

    let all = t.board.ledger().history_of(t.project.id).unwrap();

    // Non-Counsel worker reading its own history: sees read incoming `m_a` and own outgoing `w_sent`,
    // NEVER sees unread incoming `m_b` or messages belonging to other members.
    let w_vis = t.board.visible_history_messages(&t.worker, &t.project, worker_m, all.clone()).unwrap();
    let w_ids: Vec<i64> = w_vis.iter().map(|m| m.id).collect();
    assert!(w_ids.contains(&m_a.id) && w_ids.contains(&w_sent.id), "{w_ids:?}");
    assert!(!w_ids.contains(&m_b.id), "unread incoming note must stay hidden before inbox: {w_ids:?}");
    assert!(!w_ids.contains(&c1_draft.id) && !w_ids.contains(&c2_approved.id), "{w_ids:?}");

    // Non-Counsel Chief reading its own history: sees read `c2_approved`, hides pending `c1_draft` and unread `w_sent`.
    let ch_vis = t.board.visible_history_messages(&t.chief, &t.project, chief_m, all.clone()).unwrap();
    let ch_ids: Vec<i64> = ch_vis.iter().map(|m| m.id).collect();
    assert!(ch_ids.contains(&c2_approved.id) && ch_ids.contains(&m_a.id) && ch_ids.contains(&m_b.id), "{ch_ids:?}");
    assert!(!ch_ids.contains(&c1_draft.id) && !ch_ids.contains(&w_sent.id), "{ch_ids:?}");

    // Person and Counsel1 inspecting w1 DO see unread `m_b`.
    for caller in [&Caller::Person, &t.counsel1] {
        let vis = t.board.visible_history_messages(caller, &t.project, worker_m, all.clone()).unwrap();
        assert!(vis.iter().any(|m| m.id == m_b.id), "Person/Counsel must see unread m_b");
    }

    // Counsel1 inspecting Chief sees non-sibling messages (including unread `w_sent`), hides sibling `c2_approved`.
    let c1_ch = t.board.visible_history_messages(&t.counsel1, &t.project, chief_m, all.clone()).unwrap();
    assert!(c1_ch.iter().any(|m| m.id == w_sent.id));
    assert!(!c1_ch.iter().any(|m| m.id == c2_approved.id));

    // Authorization failures trigger before filtering.
    assert!(matches!(
        t.board.visible_history_messages(&t.worker, &t.project, chief_m, all.clone()),
        Err(BoardError::Refused(ref why)) if why == "a team member reads only its own history"
    ));
    assert!(matches!(
        t.board.visible_history_messages(&t.counsel1, &t.project, c2_m, all),
        Err(BoardError::Refused(ref why)) if why == "Counsel does not read another Counsel"
    ));
}

#[test]
fn board_to_person_alerts_isolate_sibling_counsels_across_three_seats_rename_removal_and_legacy_null() {
    let t = counsel_team();
    let c1_m = member_of(&t.counsel1).clone();
    let c2_m = member_of(&t.counsel2).clone();
    let c3_m = t
        .board
        .member_add(&Caller::Person, &t.project, "counsel3", MemberRole::Counsel, "pi", None, &[], "p-c3")
        .unwrap();
    let c3 = Caller::Member(c3_m.clone());
    let chief_m = member_of(&t.chief).clone();
    let lead_m = member_of(&t.lead).clone();
    let worker_m = member_of(&t.worker).clone();

    // Public project traffic to interleave around Counsel alerts for paging tests.
    let before_pub = t.board.say(&Caller::Person, &t.project, "chief", "Public anchor before").unwrap();

    // Every Board -> Person diagnostic path about Counsel c1 must tag `subject_member_id = Some(c1.id)`.
    let alert_err = t
        .board
        .alert_coordinator(
            c1_m.id,
            Attention::TurnFailed(Cause::HarnessError { said: Some("PRIVATE C1 HARNESS DETAILS"), rested_note: None }),
        )
        .unwrap()
        .unwrap();
    let alert_refusal = t
        .board
        .alert_coordinator(
            c1_m.id,
            Attention::Blocked(Cause::ProviderRefusal {
                kind: RefusalCause::Usage,
                detail: "PRIVATE C1 QUOTA DETAIL",
                said: Some("PRIVATE C1 RAW REFUSAL"),
                backup_why: None,
            }),
        )
        .unwrap()
        .unwrap();
    assert!(t.board.tell_of_board_link(c1_m.id, None, crate::text::BoardLinkNotice::Lost, None).unwrap());
    let _to_c1 = t.board.say(&Caller::Person, &t.project, "counsel1", "Check this private point").unwrap();
    assert!(t.board.tell_of_member(c1_m.id, None, "PRIVATE C1 UNREACHED", GaveUp::NotRead).unwrap());
    // Reading inbox after `said_unreached` emits `read_after_all` (`Board -> Person` naming c1).
    t.board.inbox(&t.counsel1, &t.project).unwrap();
    assert!(t.board.tell_folder_trust_needed(c1_m.id, None).unwrap());
    assert!(t
        .board
        .tell_member_blocked(c1_m.id, None, Some(cf_proto::BlockedKind::Permission), Some("PRIVATE C1 BLOCKED"))
        .unwrap());
    let c1_alert_ids: Vec<i64> = t
        .board
        .for_you(&Caller::Person, &t.project)
        .unwrap()
        .into_iter()
        .filter(|m| m.from == Party::Board)
        .map(|m| {
            assert_eq!(m.subject_member_id, Some(c1_m.id), "every c1 board alert must tag c1: {m:?}");
            m.id
        })
        .collect();
    assert_eq!(c1_alert_ids.len(), 7, "all 7 Board -> Person diagnostics about c1 recorded");
    assert!(c1_alert_ids.contains(&alert_err) && c1_alert_ids.contains(&alert_refusal));

    // Legitimate non-Counsel Board -> Person diagnostics (Chief, Lead, Worker) stay visible to all Counsels!
    let chief_alert = t
        .board
        .alert_coordinator(
            chief_m.id,
            Attention::TurnFailed(Cause::HarnessError { said: Some("CHIEF HARNESS DIAGNOSTIC"), rested_note: None }),
        )
        .unwrap()
        .unwrap();
    assert_eq!(t.board.ledger().message(chief_alert).unwrap().unwrap().subject_member_id, Some(chief_m.id));
    let _lead_alert = t
        .board
        .alert_coordinator(
            lead_m.id,
            Attention::TurnFailed(Cause::HarnessError { said: Some("LEAD HARNESS DIAGNOSTIC"), rested_note: None }),
        )
        .unwrap()
        .unwrap();
    let lead_person_diag = t
        .board
        .for_you(&Caller::Person, &t.project)
        .unwrap()
        .into_iter()
        .find(|m| m.body.contains("LEAD HARNESS DIAGNOSTIC"))
        .expect("Lead failure emits Person diagnostic");
    assert_eq!(lead_person_diag.subject_member_id, Some(lead_m.id));
    let w_task = t.board.task_new_given(&t.chief, &t.project, "Work", "Run it", "w1").unwrap();
    t.board
        .tell_of(
            worker_m.id,
            Some(w_task.id),
            &Trouble::HarnessError(Cause::HarnessError { said: Some("WORKER HARNESS DIAGNOSTIC"), rested_note: None }),
        )
        .unwrap();
    let worker_person_diag = t
        .board
        .for_you(&Caller::Person, &t.project)
        .unwrap()
        .into_iter()
        .find(|m| m.body.contains("WORKER HARNESS DIAGNOSTIC"))
        .expect("Worker failure emits Person diagnostic");
    assert_eq!(worker_person_diag.subject_member_id, Some(worker_m.id));

    // Legacy pre-45 unscoped Board -> Person alert (`subject_member_id = None`): MUST fail closed for EVERY Counsel.
    let legacy_unscoped = t
        .board
        .ledger()
        .message_add(
            &cf_ledger::NewMessage {
                project_id: t.project.id,
                to: Party::Person,
                from: Party::Board,
                task_id: None,
                kind: MessageKind::Note,
                body: "LEGACY PRE-45 PRIVATE COUNSEL ALERT",
                reply_to: None,
                subject_member_id: None,
            },
            5_000,
        )
        .unwrap();

    let after_pub = t.board.say(&Caller::Person, &t.project, "chief", "Public anchor after").unwrap();

    // Person sees EVERY alert in `for_you`, `log_page`, `log_page --find`, and `authorize_message_by_id`.
    let person_for_you = t.board.for_you(&Caller::Person, &t.project).unwrap();
    for &id in &c1_alert_ids {
        assert!(person_for_you.iter().any(|m| m.id == id));
        assert_eq!(
            t.board.authorize_message_by_id(&Caller::Person, &t.project, None, id, "the project").unwrap().id,
            id
        );
    }
    assert!(person_for_you.iter().any(|m| m.id == legacy_unscoped.id));
    assert_eq!(
        t.board
            .authorize_message_by_id(&Caller::Person, &t.project, None, legacy_unscoped.id, "the project")
            .unwrap()
            .id,
        legacy_unscoped.id
    );
    let (person_find, _) =
        t.board.log_page(&Caller::Person, &t.project, None, None, Some(50), Some("PRIVATE")).unwrap();
    assert!(person_find.iter().any(|m| m.id == alert_err));
    assert!(person_find.iter().any(|m| m.id == legacy_unscoped.id));

    // Sibling Counsels c2 and c3 CANNOT read any of c1's alerts OR the legacy unscoped alert through ANY path,
    // while STILL reading Chief/Lead/Worker Board -> Person diagnostics and public traffic!
    let missing_err =
        t.board.authorize_message_by_id(&t.counsel2, &t.project, None, 99_999, "the project").unwrap_err();
    for sibling in [&t.counsel2, &c3] {
        let sib_other = t.board.sibling_counsel_ids(sibling, t.project.id).unwrap();
        assert!(sib_other.contains(&c1_m.id));
        let (log_all, _) = t.board.log_page(sibling, &t.project, None, None, Some(50), None).unwrap();
        for &hidden_id in c1_alert_ids.iter().chain(std::iter::once(&legacy_unscoped.id)) {
            assert!(!log_all.iter().any(|m| m.id == hidden_id), "sibling log leaked m-{hidden_id}");
            let msg_row = t.board.ledger().history_message(hidden_id).unwrap().unwrap();
            assert!(!Board::is_message_visible_in_log(sibling, &t.project, &msg_row, &sib_other));
            let err = t.board.authorize_message_by_id(sibling, &t.project, None, hidden_id, "the project").unwrap_err();
            assert!(
                matches!(err, BoardError::NotFound(_)),
                "sibling by-ID must return indistinguishable NotFound (like {missing_err:?}), got {err:?}"
            );
        }
        // `log_page --find` returns zero hits for any private c1 or legacy token.
        for needle in ["PRIVATE", "counsel1", "LEGACY PRE-45"] {
            let (hits, has_more) = t.board.log_page(sibling, &t.project, None, None, Some(50), Some(needle)).unwrap();
            assert!(hits.is_empty() && !has_more, "find({needle:?}) leaked to sibling: {hits:?}");
        }
        // Legitimate non-Counsel diagnostics stay visible to sibling Counsels!
        for allowed_id in [chief_alert, lead_person_diag.id, worker_person_diag.id, before_pub.id, after_pub.id] {
            assert!(log_all.iter().any(|m| m.id == allowed_id), "sibling must still see m-{allowed_id}");
            assert_eq!(
                t.board.authorize_message_by_id(sibling, &t.project, None, allowed_id, "the project").unwrap().id,
                allowed_id
            );
        }
        // Tight page-by-page walk (`limit = 1`) yields the exact same visible sequence with no short pages.
        let mut walked = Vec::new();
        let mut cursor = None;
        loop {
            let (page, has_more) = t.board.log_page(sibling, &t.project, None, cursor, Some(1), None).unwrap();
            if has_more {
                assert_eq!(page.len(), 1, "paging must never return a short page while has_more is true");
            }
            if page.is_empty() {
                assert!(!has_more);
                break;
            }
            cursor = Some(page[0].id);
            walked.extend(page.into_iter().rev());
            if !has_more {
                break;
            }
        }
        walked.reverse();
        let walked_ids: Vec<i64> = walked.iter().map(|m| m.id).collect();
        let full_ids: Vec<i64> = log_all.iter().map(|m| m.id).collect();
        assert_eq!(walked_ids, full_ids, "paged walk must match full filtered log 1:1");
    }

    // c1 CAN still see its own attributed alerts and non-Counsel diagnostics,
    // while STILL failing closed on the legacy unscoped `subject_member_id = None` alert!
    for &own_id in &c1_alert_ids {
        assert_eq!(
            t.board.authorize_message_by_id(&t.counsel1, &t.project, None, own_id, "the project").unwrap().id,
            own_id
        );
    }
    assert!(matches!(
        t.board.authorize_message_by_id(&t.counsel1, &t.project, None, legacy_unscoped.id, "the project"),
        Err(BoardError::NotFound(_))
    ));
    let (c1_log, _) = t.board.log_page(&t.counsel1, &t.project, None, None, Some(50), None).unwrap();
    assert!(c1_log.iter().any(|m| m.id == alert_err));
    assert!(c1_log.iter().any(|m| m.id == chief_alert));
    assert!(!c1_log.iter().any(|m| m.id == legacy_unscoped.id));

    // Rename c1 -> c1_renamed, emit another alert, then remove c1_renamed: c2 and c3 STILL see none of c1's alerts.
    t.board.ledger().member_rename(c1_m.id, "counsel1_renamed").unwrap();
    let after_rename_alert = t
        .board
        .alert_coordinator(
            c1_m.id,
            Attention::TurnFailed(Cause::HarnessError { said: Some("PRIVATE POST-RENAME ALERT"), rested_note: None }),
        )
        .unwrap()
        .unwrap();
    t.board.member_remove(&Caller::Person, &t.project, "counsel1_renamed").unwrap();
    for sibling in [&t.counsel2, &c3] {
        for hidden_id in [alert_err, after_rename_alert, legacy_unscoped.id] {
            assert!(matches!(
                t.board.authorize_message_by_id(sibling, &t.project, None, hidden_id, "the project"),
                Err(BoardError::NotFound(_))
            ));
        }
        let (hits, _) = t.board.log_page(sibling, &t.project, None, None, Some(50), Some("PRIVATE")).unwrap();
        assert!(hits.is_empty(), "renamed/removed sibling alerts must never leak: {hits:?}");
    }
    // Single remaining Counsel after c2 is also removed STILL fails closed on legacy unscoped alert.
    t.board.member_remove(&Caller::Person, &t.project, &c2_m.name).unwrap();
    assert!(matches!(
        t.board.authorize_message_by_id(&c3, &t.project, None, legacy_unscoped.id, "the project"),
        Err(BoardError::NotFound(_))
    ));
}
