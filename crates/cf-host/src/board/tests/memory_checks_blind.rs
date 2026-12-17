//! Offline `[OE-07]` host-enforcement regression suite for:
//! - Project-scoped CF4 Memory Variant A (`B1` + `m-4627`): 100-project same-folder isolation,
//!   diacritics & partial-term lexical ranking, publisher/Counsel/archive/secret/prose validation,
//!   atomic finish/check commit & rollback, `op_id` deduplication + cross-incarnation receipt purge,
//!   immutable author snapshots, non-disruptive saves, and zero auto-ingestion.
//! - Non-blocking `--checks` (`B2`): immediate & lined dispatch, `--checks` + `--needs`,
//!   `TaskEdit` replace/clear, `TaskDelete` / `TasksDeleteFinished` cascade, coordinator/person-only
//!   visibility, and mutation-reply & `operation_receipts` stripping.
//! - Host-enforced persisted `--blind` (`B2`): exhaustive pre-lookup/pre-receipt isolation,
//!   neutral `blind_board_view` / `blind_task_view`, neutral `given_body` / `moved_brief`,
//!   fresh-session `names_a_conversation` & archived-conversation guards, persistence across
//!   reassignment/backup/teardown/file-backed host restart, conservative `blind IS NULL` handling,
//!   and ordinary non-blind `--after` rechecks.

use cf_base::time::Clock as _;
use cf_proto::{
    MemoryAttempt, MemoryBasis, MemoryContribution, MemoryFreshness, MemoryKind, MemoryLimitation, MemoryOrigin,
    MemoryScope, MemoryTopic, MemoryVerdict, TaskOutcome, TaskState,
};

use super::lifecycle::ConvCheck;
use super::*;

fn attach_live_grant(rt: &BoardRuntime, member: &cf_ledger::Member, task_id: Option<i64>, grant: &str, tag: &str) {
    let key = PaneKey { member: member.id, task: task_id };
    let live = dummy_live_pane(&format!("pane-{tag}"), grant, Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
    rt.slots().entry(key).or_default().live = Some(live);
}

fn issue_grant(rt: &BoardRuntime, member: &cf_ledger::Member, task_id: Option<i64>, tag: &str) -> String {
    let grant = format!("{GRANT_PREFIX}{tag}-{}", Uuid::new_v4());
    rt.board.ledger().run_grant_issue(&grant, member.id, task_id, 1, NOW).unwrap();
    attach_live_grant(rt, member, task_id, &grant, tag);
    grant
}

fn memory_save_call(
    kind: MemoryKind,
    topic: MemoryTopic,
    summary: Option<&str>,
    task_id: Option<&str>,
    supersedes: Option<&str>,
) -> BoardCall {
    BoardCall::MemorySave {
        kind,
        topic,
        summary: summary.map(str::to_owned),
        basis: Some(MemoryBasis::Observed),
        limitation: Some(MemoryLimitation::NoneStated),
        attempt: (kind == MemoryKind::Attempt).then_some(MemoryAttempt::Tried),
        verdict: (kind == MemoryKind::Verification).then_some(MemoryVerdict::Pass),
        task_id: task_id.map(str::to_owned),
        supersedes: supersedes.map(str::to_owned),
    }
}

fn memory_search_call(query: Option<&str>) -> BoardCall {
    BoardCall::MemorySearch {
        query: query.map(str::to_owned),
        task_id: None,
        kind: None,
        topic: None,
        handle: None,
        history: false,
        limit: None,
    }
}

#[expect(clippy::too_many_arguments, reason = "concise test builder for BoardCall::TaskNew")]
fn task_new_call(
    title: &str,
    brief: &str,
    assignee: Option<&str>,
    needs: Option<Vec<String>>,
    after: Option<String>,
    for_feature: Option<String>,
    checks: Option<Vec<String>>,
    blind: bool,
) -> BoardCall {
    BoardCall::TaskNew {
        title: title.to_owned(),
        brief: brief.to_owned(),
        assignee: assignee.map(str::to_owned),
        tier: None,
        role: None,
        needs,
        after,
        for_feature,
        checks,
        blind,
    }
}

fn search_hits(reply: BoardReply) -> (Vec<cf_proto::MemorySearchHit>, u32, bool) {
    match reply {
        BoardReply::MemorySearch { hits, total_matched, truncated } => (hits, total_matched, truncated),
        other => panic!("expected MemorySearch reply, got {other:?}"),
    }
}

fn saved_ack(reply: BoardReply) -> cf_proto::MemorySavedAck {
    match reply {
        BoardReply::MemorySaved { saved } => saved,
        other => panic!("expected MemorySaved reply, got {other:?}"),
    }
}

fn withdrawn_ack(reply: BoardReply) -> cf_proto::MemoryWithdrawnAck {
    match reply {
        BoardReply::MemoryWithdrawn { withdrawn } => withdrawn,
        other => panic!("expected MemoryWithdrawn reply, got {other:?}"),
    }
}

fn expect_task(reply: BoardReply) -> cf_proto::TaskView {
    match reply {
        BoardReply::Task { task } => task,
        other => panic!("expected Task reply, got {other:?}"),
    }
}

#[tokio::test]
async fn oe07_hundred_project_same_folder_isolation_and_zero_ranking_leakage() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));

    // One shared canonical folder reused by 100 distinct projects.
    let shared_dir = tmp.path().join("shared-workspace");
    std::fs::create_dir_all(&shared_dir).unwrap();
    let shared_path = shared_dir.to_string_lossy().into_owned();

    let p1 = rt.board.ledger().project_add("p-001", "Project 001", &shared_path, clock.now_ms()).unwrap();
    let p1_chief = member_on(&rt, &p1, "chief", MemberRole::Chief, "mock", None, None);
    let p1_counsel = member_on(&rt, &p1, "counsel1", MemberRole::Counsel, "mock", None, None);
    let chief_grant = issue_grant(&rt, &p1_chief, None, "p1-chief");
    let counsel_grant = issue_grant(&rt, &p1_counsel, None, "p1-counsel");

    // Seed Project 1 with varied kinds, topics, diacritics, and a supersession chain.
    let p1_seeds = [
        (MemoryKind::Decision, MemoryTopic::Choice, "Retry backoff uses jittered exponential sleep"),
        (MemoryKind::Finding, MemoryTopic::Risk, "Café session ședință țintă ăsta token cache miss"),
        (MemoryKind::Attempt, MemoryTopic::Change, "Connection pool warmup reduces p99 latency"),
        (MemoryKind::Verification, MemoryTopic::Test, "Auth middleware rejects expired cookies"),
        (MemoryKind::Finding, MemoryTopic::Gap, "Cache invalidation skips stale webhook entries"),
    ];
    for (idx, (kind, topic, summary)) in p1_seeds.into_iter().enumerate() {
        clock.advance(10);
        let ack = saved_ack(
            rt.handle(
                Some(&chief_grant),
                Some("p-001"),
                None,
                None,
                memory_save_call(kind, topic, Some(summary), None, None),
            )
            .unwrap(),
        );
        assert_eq!(ack.handle, format!("M-{}", idx + 1));
    }
    // Supersede M-1 with M-6.
    clock.advance(10);
    let sup_ack = saved_ack(
        rt.handle(
            Some(&chief_grant),
            Some("p-001"),
            None,
            None,
            memory_save_call(
                MemoryKind::Decision,
                MemoryTopic::Choice,
                Some("Retry backoff uses decorrelated jitter cap 30s"),
                None,
                Some("M-1"),
            ),
        )
        .unwrap(),
    );
    assert_eq!(sup_ack.handle, "M-6");
    assert_eq!(sup_ack.supersedes.as_deref(), Some("M-1"));

    let queries = [
        memory_search_call(Some("retry backoff jitter")),
        memory_search_call(Some("cafe sedinta tinta asta")),
        memory_search_call(Some("cache latency nonexistentterm")),
        BoardCall::MemorySearch {
            query: None,
            task_id: None,
            kind: Some(MemoryKind::Decision),
            topic: None,
            handle: None,
            history: true,
            limit: None,
        },
        BoardCall::MemorySearch {
            query: None,
            task_id: None,
            kind: None,
            topic: None,
            handle: Some("M-2".to_owned()),
            history: false,
            limit: None,
        },
        memory_search_call(None),
    ];

    let before_person: Vec<BoardReply> =
        queries.iter().cloned().map(|q| rt.handle(None, Some("p-001"), None, None, q).unwrap()).collect();
    let before_chief: Vec<BoardReply> =
        queries.iter().cloned().map(|q| rt.handle(Some(&chief_grant), Some("p-001"), None, None, q).unwrap()).collect();
    let before_counsel: Vec<BoardReply> = queries
        .iter()
        .cloned()
        .map(|q| rt.handle(Some(&counsel_grant), Some("p-001"), None, None, q).unwrap())
        .collect();
    assert_eq!(before_person, before_chief);
    assert_eq!(before_person, before_counsel);

    // Populate 99 sibling projects in the EXACT SAME canonical folder with strictly newer
    // timestamps and high-relevance competing exact-phrase summaries.
    for n in 2..=100 {
        let slug = format!("p-{n:03}");
        clock.advance(5);
        let proj =
            rt.board.ledger().project_add(&slug, &format!("Project {n:03}"), &shared_path, clock.now_ms()).unwrap();
        let _ = member_on(&rt, &proj, "chief", MemberRole::Chief, "mock", None, None);
        for (kind, topic, summary) in [
            (MemoryKind::Decision, MemoryTopic::Choice, format!("sibling-{n} retry backoff jitter exact phrase")),
            (MemoryKind::Finding, MemoryTopic::Risk, format!("sibling-{n} cafe sedinta tinta asta cache latency")),
        ] {
            clock.advance(1);
            let ack = saved_ack(
                rt.handle(None, Some(&slug), None, None, memory_save_call(kind, topic, Some(&summary), None, None))
                    .unwrap(),
            );
            assert!(ack.handle == "M-1" || ack.handle == "M-2", "project-local handle expected: {ack:?}");
        }
    }

    // Re-run every Project 1 query across Person, Chief, and Counsel: results, ranking, handles,
    // matched_terms, total_matched, and truncated MUST remain 100% identical.
    for (idx, q) in queries.into_iter().enumerate() {
        let after_p = rt.handle(None, Some("p-001"), None, None, q.clone()).unwrap();
        let after_c = rt.handle(Some(&chief_grant), Some("p-001"), None, None, q.clone()).unwrap();
        let after_k = rt.handle(Some(&counsel_grant), Some("p-001"), None, None, q).unwrap();
        assert_eq!(after_p, before_person[idx], "person search drift on query #{idx}");
        assert_eq!(after_c, before_chief[idx], "chief search drift on query #{idx}");
        assert_eq!(after_k, before_counsel[idx], "counsel search drift on query #{idx}");
        let serialized = serde_json::to_string(&after_p).unwrap();
        assert!(!serialized.contains("sibling-"), "cross-project content leaked into p-001: {serialized}");
    }

    // Spot-check Project 100 sees ONLY its own M-1..M-2 records.
    let (p100_hits, p100_total, p100_trunc) =
        search_hits(rt.handle(None, Some("p-100"), None, None, memory_search_call(Some("sibling-100"))).unwrap());
    assert_eq!(p100_total, 2);
    assert!(!p100_trunc);
    assert_eq!(p100_hits.len(), 2);
    assert!(p100_hits.iter().all(|h| h.record.summary.as_deref().unwrap().contains("sibling-100")));
    assert_eq!(p100_hits[0].record.handle, "M-2");
    assert_eq!(p100_hits[1].record.handle, "M-1");
}

#[tokio::test]
async fn oe07_lexical_ranking_diacritics_partial_terms_filters_and_limits() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let p = project_with_chief(&rt, tmp.path(), "rank");
    let _w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);

    let t1 = expect_task(
        rt.handle(None, Some("rank"), None, None, task_new_call("Task 1", "Body", None, None, None, None, None, false))
            .unwrap(),
    );

    // 1. Exact phrase vs all-term vs partial-term (2/3) ranking (`m-4627`).
    let records = [
        ("M-1", MemoryKind::Finding, MemoryTopic::Gap, "alpha beta partial coverage note", Some(t1.id.as_str())),
        ("M-2", MemoryKind::Finding, MemoryTopic::Risk, "gamma before alpha then beta scattered", None),
        ("M-3", MemoryKind::Decision, MemoryTopic::Choice, "Exact alpha beta gamma phrase wins", None),
        ("M-4", MemoryKind::Finding, MemoryTopic::Requirement, "CAFÉ ședință țintă ăsta âncoră înaltă", None),
    ];
    for (expected_handle, kind, topic, summary, tid) in records {
        clock.advance(10);
        let ack = saved_ack(
            rt.handle(None, Some("rank"), None, None, memory_save_call(kind, topic, Some(summary), tid, None)).unwrap(),
        );
        assert_eq!(ack.handle, expected_handle);
    }

    // Query with 3 terms: phrase (M-3) > all-term (M-2) > partial 2/3 (M-1).
    let (hits, total, trunc) =
        search_hits(rt.handle(None, Some("rank"), None, None, memory_search_call(Some("alpha beta gamma"))).unwrap());
    assert_eq!(total, 3);
    assert!(!trunc);
    let handles: Vec<&str> = hits.iter().map(|h| h.record.handle.as_str()).collect();
    assert_eq!(handles, vec!["M-3", "M-2", "M-1"]);
    assert_eq!(hits[0].matched_terms, vec!["alpha", "beta", "gamma"]);
    assert_eq!(hits[1].matched_terms, vec!["alpha", "beta", "gamma"]);
    assert_eq!(hits[2].matched_terms, vec!["alpha", "beta"]);

    // Partial-term match when query contains an extra absent word still matches M-3/M-2/M-1 (no false-zero!).
    let (partial_hits, _, _) = search_hits(
        rt.handle(None, Some("rank"), None, None, memory_search_call(Some("alpha beta nonexistent"))).unwrap(),
    );
    assert_eq!(partial_hits.len(), 3);
    assert!(partial_hits.iter().all(|h| h.matched_terms == vec!["alpha", "beta"]));

    // Diacritics & case folding: ASCII query matches café / ș / ț / ă / â / î.
    let (dia_hits, dia_total, _) = search_hits(
        rt.handle(None, Some("rank"), None, None, memory_search_call(Some("cafe sedinta tinta asta ancora inalta")))
            .unwrap(),
    );
    assert_eq!(dia_total, 1);
    assert_eq!(dia_hits[0].record.handle, "M-4");
    assert_eq!(dia_hits[0].matched_terms, vec!["cafe", "sedinta", "tinta", "asta", "ancora", "inalta"]);
    assert_eq!(dia_hits[0].record.freshness, MemoryFreshness::Unknown);

    // Strict filters: task_id, kind, topic, handle.
    let (by_task, _, _) = search_hits(
        rt.handle(
            None,
            Some("rank"),
            None,
            None,
            BoardCall::MemorySearch {
                query: None,
                task_id: Some(t1.id.clone()),
                kind: None,
                topic: None,
                handle: None,
                history: false,
                limit: None,
            },
        )
        .unwrap(),
    );
    assert_eq!(by_task.len(), 1);
    assert_eq!(by_task[0].record.handle, "M-1");

    let (by_kind_topic, _, _) = search_hits(
        rt.handle(
            None,
            Some("rank"),
            None,
            None,
            BoardCall::MemorySearch {
                query: None,
                task_id: None,
                kind: Some(MemoryKind::Finding),
                topic: Some(MemoryTopic::Risk),
                handle: None,
                history: false,
                limit: None,
            },
        )
        .unwrap(),
    );
    assert_eq!(by_kind_topic.len(), 1);
    assert_eq!(by_kind_topic[0].record.handle, "M-2");

    // Non-existent / foreign handle returns empty cleanly (zero leakage).
    let (missing_handle, missing_total, _) = search_hits(
        rt.handle(
            None,
            Some("rank"),
            None,
            None,
            BoardCall::MemorySearch {
                query: None,
                task_id: None,
                kind: None,
                topic: None,
                handle: Some("M-9999".to_owned()),
                history: false,
                limit: None,
            },
        )
        .unwrap(),
    );
    assert!(missing_handle.is_empty());
    assert_eq!(missing_total, 0);

    // Default limit 5 and hard cap 20 over 25 matching records.
    for i in 0..25 {
        clock.advance(1);
        let summary = format!("bulklimitentry number {i}");
        let _ = rt
            .handle(
                None,
                Some("rank"),
                None,
                None,
                memory_save_call(MemoryKind::Finding, MemoryTopic::Test, Some(&summary), None, None),
            )
            .unwrap();
    }
    let (default_hits, default_total, default_trunc) =
        search_hits(rt.handle(None, Some("rank"), None, None, memory_search_call(Some("bulklimitentry"))).unwrap());
    assert_eq!(default_hits.len(), 5);
    assert_eq!(default_total, 25);
    assert!(default_trunc);

    let (capped_hits, capped_total, capped_trunc) = search_hits(
        rt.handle(
            None,
            Some("rank"),
            None,
            None,
            BoardCall::MemorySearch {
                query: Some("bulklimitentry".to_owned()),
                task_id: None,
                kind: None,
                topic: None,
                handle: None,
                history: false,
                limit: Some(50),
            },
        )
        .unwrap(),
    );
    assert_eq!(capped_hits.len(), 20);
    assert_eq!(capped_total, 25);
    assert!(capped_trunc);
}

#[tokio::test]
async fn oe07_locked_b1_permissions_secret_and_prose_validation_atomicity_and_hygiene() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let p = project_with_chief(&rt, tmp.path(), "b1");
    let chief = rt.board.ledger().member_by_name(p.id, "chief").unwrap().unwrap();
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "mock", None, None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None, None);

    let chief_grant = issue_grant(&rt, &chief, None, "chief");
    let lead_grant = issue_grant(&rt, &lead, None, "lead");
    let counsel_grant = issue_grant(&rt, &counsel, None, "counsel");

    // 1. Feature held by lead1, subtask on w1 under lead1, plus an unrelated task.
    let feat = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("b1"),
            None,
            None,
            task_new_call("Feature A", "Own feature", Some("lead1"), None, None, None, None, false),
        )
        .unwrap(),
    );
    let feat_id = parse_label('T', &feat.id).unwrap();
    let w_task = expect_task(
        rt.handle(
            Some(&lead_grant),
            Some("b1"),
            None,
            None,
            task_new_call("Work 1", "Do work", Some("w1"), None, None, Some(feat.id.clone()), None, false),
        )
        .unwrap(),
    );
    let w_task_id = parse_label('T', &w_task.id).unwrap();
    let w1_grant = issue_grant(&rt, &w1, Some(w_task_id), "w1-t");

    let unrelated = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("b1"),
            None,
            None,
            task_new_call("Other", "Chief-owned", None, None, None, None, None, false),
        )
        .unwrap(),
    );

    // 2. Publisher permissions: Person, Chief, Lead (own feature/subtask), Worker (own task only).
    let ack_p = saved_ack(
        rt.handle(
            None,
            Some("b1"),
            None,
            None,
            memory_save_call(MemoryKind::Decision, MemoryTopic::Requirement, Some("Person decision"), None, None),
        )
        .unwrap(),
    );
    assert_eq!(ack_p.scope, MemoryScope::Project);
    assert!(!serde_json::to_string(&ack_p).unwrap().contains("Person decision"), "ack must NEVER echo summary");

    let ack_c = saved_ack(
        rt.handle(
            Some(&chief_grant),
            Some("b1"),
            None,
            None,
            memory_save_call(MemoryKind::Decision, MemoryTopic::Choice, Some("Chief choice"), None, None),
        )
        .unwrap(),
    );
    assert_eq!(ack_c.scope, MemoryScope::Project);

    let ack_l = saved_ack(
        rt.handle(
            Some(&lead_grant),
            Some("b1"),
            None,
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Risk, Some("Lead subtask note"), Some(&w_task.id), None),
        )
        .unwrap(),
    );
    assert_eq!(ack_l.scope, MemoryScope::Task);
    assert_eq!(ack_l.source_task_id.as_deref(), Some(w_task.id.as_str()));

    // Lead refused on unrelated task; Worker refused on unrelated task.
    assert!(matches!(
        rt.handle(
            Some(&lead_grant),
            Some("b1"),
            None,
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some("Nope"), Some(&unrelated.id), None),
        ),
        Err(BoardError::Refused(_))
    ));
    assert!(matches!(
        rt.handle(
            Some(&w1_grant),
            Some("b1"),
            None,
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some("Nope"), Some(&unrelated.id), None),
        ),
        Err(BoardError::Refused(_))
    ));

    // Worker saves on its own open task.
    let ack_w = saved_ack(
        rt.handle(
            Some(&w1_grant),
            Some("b1"),
            None,
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Change, Some("Worker observed change"), None, None),
        )
        .unwrap(),
    );
    assert_eq!(ack_w.scope, MemoryScope::Task);
    assert_eq!(ack_w.source_task_id.as_deref(), Some(w_task.id.as_str()));

    // 3. Counsel hard-refused on MemorySave, TaskFinish(memory), and TaskCheck(memory), allowed on MemorySearch.
    assert!(matches!(
        rt.handle(
            Some(&counsel_grant),
            Some("b1"),
            None,
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some("Counsel write"), None, None),
        ),
        Err(BoardError::NotAllowed(_))
    ));
    let sample_mem = MemoryContribution {
        kind: MemoryKind::Finding,
        topic: MemoryTopic::Change,
        summary: Some("Should fail".to_owned()),
        basis: Some(MemoryBasis::Observed),
        limitation: None,
        attempt: None,
        verdict: None,
        supersedes: None,
    };
    assert!(matches!(
        rt.handle(
            Some(&counsel_grant),
            Some("b1"),
            None,
            None,
            BoardCall::TaskFinish {
                task_id: Some(w_task.id.clone()),
                result: "done".to_owned(),
                outcome: Some(TaskOutcome::Success),
                memory: Some(sample_mem.clone()),
            },
        ),
        Err(BoardError::NotAllowed(_))
    ));
    assert!(matches!(
        rt.handle(
            Some(&counsel_grant),
            Some("b1"),
            None,
            None,
            BoardCall::TaskCheck {
                task_id: feat.id.clone(),
                what: "checked".to_owned(),
                outcome: None,
                memory: Some(sample_mem),
            },
        ),
        Err(BoardError::NotAllowed(_))
    ));
    let (counsel_hits, _, _) =
        search_hits(rt.handle(Some(&counsel_grant), Some("b1"), None, None, memory_search_call(None)).unwrap());
    assert_eq!(counsel_hits.len(), 4);

    // 4. Summary byte ceiling (1024 accepted, 1025 rejected), secret/quota rejections without echo,
    //    and normal engineering prose accepted.
    let exact_1024 = "a".repeat(1024);
    let over_1025 = "a".repeat(1025);
    assert!(rt
        .handle(
            None,
            Some("b1"),
            None,
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some(&exact_1024), None, None),
        )
        .is_ok());
    assert!(matches!(
        rt.handle(
            None,
            Some("b1"),
            None,
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some(&over_1025), None, None),
        ),
        Err(BoardError::Refused(_))
    ));

    let secret_payloads = [
        ("sk-live-supersecret1234567890", "sk-live-supersecret"),
        ("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig", "eyJhbGciOiJIUzI1NiJ9"),
        ("Authorization: Basic dXNlcjpwYXNzMTIz", "dXNlcjpwYXNzMTIz"),
        ("password=mySuperSecretPassword99", "mySuperSecretPassword99"),
        ("postgres://admin:topsecret99@db.internal/app", "topsecret99"),
        ("-----BEGIN RSA PRIVATE KEY----- abcdef", "PRIVATE KEY"),
        ("HTTP 429 Too Many Requests: rate limit exceeded, quota exhausted", "429"),
    ];
    for (bad, canary) in secret_payloads {
        let err = rt
            .handle(
                None,
                Some("b1"),
                None,
                None,
                memory_save_call(MemoryKind::Finding, MemoryTopic::Risk, Some(bad), None, None),
            )
            .unwrap_err();
        let msg = err.to_string();
        assert!(!msg.contains(canary), "error must NOT echo secret/diagnostic canary {canary:?}: {msg}");
    }

    let safe_prose = [
        "password: hashed with argon2id before persistence",
        "token: expired sessions return 401 and trigger re-auth",
        "secret: rotated weekly via KMS envelope encryption",
        "authorization: RBAC checks enforce role scopes before dispatch",
    ];
    for ok_prose in safe_prose {
        assert!(
            rt.handle(
                None,
                Some("b1"),
                None,
                None,
                memory_save_call(MemoryKind::Finding, MemoryTopic::Requirement, Some(ok_prose), None, None),
            )
            .is_ok(),
            "normal engineering prose should be accepted: {ok_prose}"
        );
    }

    // 5. Non-disruptive MemorySave: does NOT rearm failed_starts, does NOT increment change counter.
    let key = PaneKey::own(chief.id);
    rt.slots().entry(key).or_default().failed_starts = 3;
    let change_before = rt.view(&p, &Caller::Person).unwrap().change;
    let _ = rt
        .handle(
            Some(&chief_grant),
            Some("b1"),
            None,
            Some("op-non-disruptive"),
            memory_save_call(MemoryKind::Finding, MemoryTopic::Choice, Some("Quiet memory write"), None, None),
        )
        .unwrap();
    let change_after = rt.view(&p, &Caller::Person).unwrap().change;
    assert_eq!(change_after, change_before, "MemorySave must not bump board changes");
    assert_eq!(rt.slots().get(&key).unwrap().failed_starts, 3, "MemorySave must not rearm failed_starts");

    // 6. Atomic TaskFinish with memory (rollback on invalid, commit + op_id dedup on valid).
    let mem_count_before = rt.board.ledger().memory_list_project(p.id).unwrap().len();
    let bad_finish_err = rt
        .handle(
            Some(&w1_grant),
            Some("b1"),
            None,
            Some("op-bad-finish"),
            BoardCall::TaskFinish {
                task_id: Some(w_task.id.clone()),
                result: "finished cleanly".to_owned(),
                outcome: Some(TaskOutcome::Success),
                memory: Some(MemoryContribution {
                    kind: MemoryKind::Verification,
                    topic: MemoryTopic::Test,
                    summary: Some("missing verdict must rollback".to_owned()),
                    basis: None,
                    limitation: None,
                    attempt: None,
                    verdict: None,
                    supersedes: None,
                }),
            },
        )
        .unwrap_err();
    assert!(matches!(bad_finish_err, BoardError::Refused(_)));
    assert_eq!(rt.board.ledger().task(w_task_id).unwrap().unwrap().state, TaskState::Queued);
    assert_eq!(rt.board.ledger().memory_list_project(p.id).unwrap().len(), mem_count_before);

    let finish_call = BoardCall::TaskFinish {
        task_id: Some(w_task.id.clone()),
        result: "all unit tests green".to_owned(),
        outcome: Some(TaskOutcome::Partial),
        memory: Some(MemoryContribution {
            kind: MemoryKind::Attempt,
            topic: MemoryTopic::Change,
            summary: Some("Implemented retry pool with partial coverage".to_owned()),
            basis: Some(MemoryBasis::Observed),
            limitation: Some(MemoryLimitation::Partial),
            attempt: Some(MemoryAttempt::Succeeded),
            verdict: None,
            supersedes: None,
        }),
    };
    let fin1 = rt.handle(Some(&w1_grant), Some("b1"), None, Some("op-good-finish"), finish_call.clone()).unwrap();
    let fin2 = rt.handle(Some(&w1_grant), Some("b1"), None, Some("op-good-finish"), finish_call).unwrap();
    assert_eq!(fin1, fin2, "op_id retry on TaskFinish(memory) must replay cleanly");
    assert_eq!(rt.board.ledger().task(w_task_id).unwrap().unwrap().state, TaskState::Done);
    assert_eq!(rt.board.ledger().memory_list_project(p.id).unwrap().len(), mem_count_before + 1);

    // Lead accepts w_task and finishes its feature (`feat`) with outcome Partial, then Chief tests
    // atomic TaskCheck rollback on invalid memory + commit + op_id dedup on valid memory!
    let _ = rt
        .handle(
            Some(&lead_grant),
            Some("b1"),
            None,
            None,
            BoardCall::TaskAccept { task_id: w_task.id.clone(), outcome: None },
        )
        .unwrap();
    let _ = rt
        .handle(
            Some(&lead_grant),
            Some("b1"),
            None,
            None,
            BoardCall::TaskFinish {
                task_id: Some(feat.id.clone()),
                result: "feature ready".to_owned(),
                outcome: Some(TaskOutcome::Partial),
                memory: None,
            },
        )
        .unwrap();

    let mem_before_check = rt.board.ledger().memory_list_project(p.id).unwrap().len();
    assert!(matches!(
        rt.handle(
            Some(&chief_grant),
            Some("b1"),
            None,
            Some("op-bad-check"),
            BoardCall::TaskCheck {
                task_id: feat.id.clone(),
                what: "ran tests".to_owned(),
                outcome: None,
                memory: Some(MemoryContribution {
                    kind: MemoryKind::Finding,
                    topic: MemoryTopic::Risk,
                    summary: Some("password=leaked_secret_rollback".to_owned()),
                    basis: None,
                    limitation: None,
                    attempt: None,
                    verdict: None,
                    supersedes: None,
                }),
            },
        ),
        Err(BoardError::Refused(_))
    ));
    assert_eq!(rt.board.ledger().task(feat_id).unwrap().unwrap().state, TaskState::Finished);
    assert_eq!(rt.board.ledger().memory_list_project(p.id).unwrap().len(), mem_before_check);

    let check_call = BoardCall::TaskCheck {
        task_id: feat.id.clone(),
        what: "verified retry pool under load".to_owned(),
        outcome: None,
        memory: Some(MemoryContribution {
            kind: MemoryKind::Verification,
            topic: MemoryTopic::Test,
            summary: Some("Verified retry pool under load".to_owned()),
            basis: Some(MemoryBasis::Observed),
            limitation: Some(MemoryLimitation::Sample),
            attempt: None,
            verdict: Some(MemoryVerdict::Pass),
            supersedes: None,
        }),
    };
    let chk1 = rt.handle(Some(&chief_grant), Some("b1"), None, Some("op-good-check"), check_call.clone()).unwrap();
    let chk2 = rt.handle(Some(&chief_grant), Some("b1"), None, Some("op-good-check"), check_call).unwrap();
    assert_eq!(chk1, chk2, "op_id retry on TaskCheck(memory) must replay cleanly");
    assert_eq!(rt.board.ledger().task(feat_id).unwrap().unwrap().state, TaskState::Checked);
    assert_eq!(rt.board.ledger().memory_list_project(p.id).unwrap().len(), mem_before_check + 1);

    // Verify separate `task_outcome` (Partial) vs `verdict` (Pass) on the top-ranked search hit
    // (note: the earlier finish memory also matches 2/3 partial terms "retry" + "pool", ranked 2nd).
    let (check_hits, _, _) =
        search_hits(rt.handle(None, Some("b1"), None, None, memory_search_call(Some("Verified retry pool"))).unwrap());
    assert_eq!(check_hits.len(), 2);
    assert_eq!(check_hits[0].record.origin, MemoryOrigin::Check);
    assert_eq!(check_hits[0].record.task_outcome, Some(TaskOutcome::Partial));
    assert_eq!(check_hits[0].record.verdict, Some(MemoryVerdict::Pass));

    // 7. Supersession, double-supersession rejection, and immutable author snapshot across rename + leave + rehire as Counsel.
    let w_mem_handle = ack_w.handle.clone();
    rt.board.ledger().member_rename(w1.id, "w1-renamed").unwrap();
    rt.board.ledger().member_leave(w1.id, NOW).unwrap();
    let rehired_counsel = rt
        .board
        .ledger()
        .member_add(
            &cf_ledger::NewMember {
                project_id: p.id,
                name: "w1",
                role: MemberRole::Counsel,
                roles: &[],
                tier: None,
                harness: "mock",
                model: None,
                model_name: None,
                effort: None,
                args: &[],
                pass: "p-b1-w1-rehired",
                backup_of: None,
            },
            NOW,
        )
        .unwrap();
    let rehired_grant = issue_grant(&rt, &rehired_counsel, None, "rehired-counsel");
    let (hist_hits, _, _) = search_hits(
        rt.handle(
            None,
            Some("b1"),
            None,
            None,
            BoardCall::MemorySearch {
                query: None,
                task_id: None,
                kind: None,
                topic: None,
                handle: Some(w_mem_handle.clone()),
                history: true,
                limit: None,
            },
        )
        .unwrap(),
    );
    assert_eq!(hist_hits.len(), 1);
    assert_eq!(hist_hits[0].record.author, "w1", "immutable author snapshot must survive rename & rehire");
    assert_eq!(hist_hits[0].record.author_role, "worker");
    // Rehired Counsel cannot supersede old w1's record.
    assert!(matches!(
        rt.handle(
            Some(&rehired_grant),
            Some("b1"),
            None,
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Change, Some("hijack"), None, Some(&w_mem_handle)),
        ),
        Err(BoardError::NotAllowed(_))
    ));
    // Person supersedes w1's record once, second supersession of same target is rejected.
    let sup1 = saved_ack(
        rt.handle(
            None,
            Some("b1"),
            None,
            None,
            memory_save_call(
                MemoryKind::Finding,
                MemoryTopic::Change,
                Some("Updated observation"),
                None,
                Some(&w_mem_handle),
            ),
        )
        .unwrap(),
    );
    assert_eq!(sup1.supersedes.as_deref(), Some(w_mem_handle.as_str()));
    assert!(matches!(
        rt.handle(
            None,
            Some("b1"),
            None,
            None,
            memory_save_call(
                MemoryKind::Finding,
                MemoryTopic::Change,
                Some("Double supersede"),
                None,
                Some(&w_mem_handle),
            ),
        ),
        Err(BoardError::Refused(_))
    ));

    // 8. Zero auto-ingestion from Say, CounselCopy, or plain TaskFinish/TaskCheck without `memory`.
    let count_before_chatter = rt.board.ledger().memory_list_project(p.id).unwrap().len();
    let _ = rt
        .handle(
            None,
            Some("b1"),
            None,
            None,
            BoardCall::Say { to: "chief".to_owned(), body: "Important chatter not saved".to_owned(), task_id: None },
        )
        .unwrap();
    let _ = rt
        .handle(
            None,
            Some("b1"),
            None,
            None,
            BoardCall::CounselCopy {
                to: "counsel1".to_owned(),
                body: "Copied snippet not saved".to_owned(),
                source: Some("manual".to_owned()),
            },
        )
        .unwrap();
    let plain_feat = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("b1"),
            None,
            None,
            task_new_call("Plain", "No memory attached", Some("lead1"), None, None, None, None, false),
        )
        .unwrap(),
    );
    let _ = rt
        .handle(
            Some(&lead_grant),
            Some("b1"),
            None,
            None,
            BoardCall::TaskFinish {
                task_id: Some(plain_feat.id.clone()),
                result: "Finished without memory".to_owned(),
                outcome: Some(TaskOutcome::Success),
                memory: None,
            },
        )
        .unwrap();
    let _ = rt
        .handle(
            Some(&chief_grant),
            Some("b1"),
            None,
            None,
            BoardCall::TaskCheck {
                task_id: plain_feat.id,
                what: "Checked without memory".to_owned(),
                outcome: None,
                memory: None,
            },
        )
        .unwrap();
    assert_eq!(
        rt.board.ledger().memory_list_project(p.id).unwrap().len(),
        count_before_chatter,
        "chatter, CounselCopy, finish prose, and check prose must NEVER auto-ingest into memory"
    );

    // 9. Archive: retains memory; Person CAN search; ALL saves (including Person) and ALL agent reads refused.
    let _ = rt.handle(None, Some("b1"), None, None, BoardCall::ProjectClose).unwrap();
    let _ = rt.handle(None, Some("b1"), None, None, BoardCall::ProjectArchive).unwrap();
    let (archived_person_hits, archived_total, _) =
        search_hits(rt.handle(None, Some("b1"), None, None, memory_search_call(None)).unwrap());
    assert!(!archived_person_hits.is_empty());
    assert!(archived_total >= 5);
    assert!(rt
        .handle(
            None,
            Some("b1"),
            None,
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some("Save while archived"), None, None),
        )
        .is_err());
    for (label, grant) in [("chief", &chief_grant), ("lead", &lead_grant), ("counsel", &counsel_grant)] {
        assert!(
            rt.handle(Some(grant), Some("b1"), None, None, memory_search_call(None)).is_err(),
            "{label} must be refused MemorySearch on archived project"
        );
    }

    // 10. Cross-incarnation op_id receipt purge on ProjectRemove + recreate with exact same slug.
    let reuse_dir = tmp.path().join("reuse-dir");
    std::fs::create_dir_all(&reuse_dir).unwrap();
    let reuse_path = reuse_dir.to_string_lossy().into_owned();
    let _ = rt.board.ledger().project_add("reuse", "Reuse 1", &reuse_path, clock.now_ms()).unwrap();
    let r1_ack = saved_ack(
        rt.handle(
            None,
            Some("reuse"),
            None,
            Some("op-reuse-1"),
            memory_save_call(MemoryKind::Decision, MemoryTopic::Choice, Some("First incarnation memory"), None, None),
        )
        .unwrap(),
    );
    assert_eq!(r1_ack.handle, "M-1");
    let _ = rt.handle(None, Some("reuse"), None, None, BoardCall::ProjectRemove).unwrap();

    clock.advance(50);
    let p_reuse2 = rt.board.ledger().project_add("reuse", "Reuse 2", &reuse_path, clock.now_ms()).unwrap();
    // Exact same op_id + DIFFERENT payload MUST succeed on the new incarnation (no stale replay/conflict!).
    let r2_ack = saved_ack(
        rt.handle(
            None,
            Some("reuse"),
            None,
            Some("op-reuse-1"),
            memory_save_call(MemoryKind::Finding, MemoryTopic::Risk, Some("Second incarnation memory"), None, None),
        )
        .unwrap(),
    );
    assert_eq!(r2_ack.handle, "M-1");
    assert_eq!(r2_ack.kind, MemoryKind::Finding);
    let (r2_hits, _, _) = search_hits(rt.handle(None, Some("reuse"), None, None, memory_search_call(None)).unwrap());
    assert_eq!(r2_hits.len(), 1);
    assert_eq!(r2_hits[0].record.summary.as_deref(), Some("Second incarnation memory"));
    assert_eq!(rt.board.ledger().memory_list_project(p_reuse2.id).unwrap().len(), 1);
}

#[tokio::test]
async fn oe07_non_blocking_checks_dispatch_cascade_and_coordinator_only_visibility() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let p = project_with_chief(&rt, tmp.path(), "chk");
    let _p_other = project_with_chief(&rt, tmp.path(), "other");
    let chief = rt.board.ledger().member_by_name(p.id, "chief").unwrap().unwrap();
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "mock", None, None);
    let _w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None, None);
    let _w3 = member_on(&rt, &p, "w3", MemberRole::Worker, "mock", None, None);
    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None, None);

    let chief_grant = issue_grant(&rt, &chief, None, "chief");
    let lead_grant = issue_grant(&rt, &lead, None, "lead");
    let counsel_grant = issue_grant(&rt, &counsel, None, "counsel");

    let foreign_task = expect_task(
        rt.handle(
            None,
            Some("other"),
            None,
            None,
            task_new_call("Foreign", "Other project", None, None, None, None, None, false),
        )
        .unwrap(),
    );

    // 1. Open task on w1 + cancelled task.
    let t_open = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            task_new_call("Open target", "Still working", Some("w1"), None, None, None, None, false),
        )
        .unwrap(),
    );
    assert_eq!(t_open.state, TaskState::Queued);

    let t_cancelled = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            task_new_call("Cancelled target", "Will cancel", None, None, None, None, None, false),
        )
        .unwrap(),
    );
    let _ = rt
        .handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            BoardCall::TaskCancel { task_id: t_cancelled.id.clone(), reason: None },
        )
        .unwrap();

    // Foreign & missing check targets return uniform content-free refusal.
    let err_foreign = rt
        .handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            task_new_call(
                "Bad foreign check",
                "Should fail",
                None,
                None,
                None,
                None,
                Some(vec![foreign_task.id.clone()]),
                false,
            ),
        )
        .unwrap_err();
    let err_missing = rt
        .handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            task_new_call(
                "Bad missing check",
                "Should fail",
                None,
                None,
                None,
                None,
                Some(vec!["T-99999".to_owned()]),
                false,
            ),
        )
        .unwrap_err();
    assert_eq!(err_foreign.to_string(), err_missing.to_string(), "foreign and missing check errors must be uniform");

    // 2. Non-blocking `--checks` targeting BOTH open & cancelled tasks dispatches IMMEDIATELY on w2,
    //    AND mutation reply strips `checks` (never stored in operation_receipts!).
    let op_new = "op-checks-new";
    let t_check_reply = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            Some(op_new),
            task_new_call(
                "Non-blocking review",
                "Review now",
                Some("w2"),
                None,
                None,
                None,
                Some(vec![t_open.id.clone(), t_cancelled.id.clone()]),
                false,
            ),
        )
        .unwrap(),
    );
    assert_eq!(t_check_reply.state, TaskState::Queued, "--checks must NEVER block dispatch");
    assert!(t_check_reply.checks.is_empty(), "mutation reply must strip checks");

    // Verify stored operation_receipt JSON in SQLite does NOT contain `checks`!
    let receipt = rt.board.ledger().operation_receipt_get(&format!("m:{}", chief.id), op_new).unwrap().unwrap();
    let reply_json = &receipt.reply_json;
    assert!(!reply_json.contains("\"checks\""), "operation_receipt must NOT retain checks: {reply_json}");

    // 3. Explicit Show / TaskShow visibility: Person, Chief, Lead see `checks` (IDs only); Counsel & Worker do NOT.
    let w2_tid = parse_label('T', &t_check_reply.id).unwrap();
    let w2_grant = issue_grant(&rt, &w2, Some(w2_tid), "w2-t");

    for (who, grant) in [("person", None), ("chief", Some(chief_grant.as_str())), ("lead", Some(lead_grant.as_str()))] {
        let shown = expect_task(
            rt.handle(grant, Some("chk"), None, None, BoardCall::TaskShow { task_id: Some(t_check_reply.id.clone()) })
                .unwrap(),
        );
        assert_eq!(
            shown.checks,
            vec![t_open.id.clone(), t_cancelled.id.clone()],
            "{who} should see checks on TaskShow"
        );

        let BoardReply::Board { board: view } =
            rt.handle(grant, Some("chk"), None, None, BoardCall::Show { tasks: None }).unwrap()
        else {
            panic!("expected Board reply");
        };
        let in_board = view.tasks.iter().find(|t| t.id == t_check_reply.id).unwrap();
        assert_eq!(in_board.checks, vec![t_open.id.clone(), t_cancelled.id.clone()], "{who} should see checks on Show");
    }

    for (who, grant) in [("counsel", counsel_grant.as_str()), ("worker", w2_grant.as_str())] {
        let shown = expect_task(
            rt.handle(
                Some(grant),
                Some("chk"),
                None,
                None,
                BoardCall::TaskShow { task_id: Some(t_check_reply.id.clone()) },
            )
            .unwrap(),
        );
        assert!(shown.checks.is_empty(), "{who} must NOT see checks on TaskShow: {shown:?}");

        let BoardReply::Board { board: view } =
            rt.handle(Some(grant), Some("chk"), None, None, BoardCall::Show { tasks: None }).unwrap()
        else {
            panic!("expected Board reply");
        };
        if let Some(in_board) = view.tasks.iter().find(|t| t.id == t_check_reply.id) {
            assert!(in_board.checks.is_empty(), "{who} must NOT see checks on Show: {in_board:?}");
        }
    }

    // 4. Combining `--needs` and `--checks`: waits ONLY on `--needs`, NOT on `--checks`.
    let t_dep = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            task_new_call("Dep", "Blocking dep", Some("lead1"), None, None, None, None, false),
        )
        .unwrap(),
    );
    let t_combo = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            task_new_call(
                "Combo",
                "Needs dep, checks open",
                Some("w3"),
                Some(vec![t_dep.id.clone()]),
                None,
                None,
                Some(vec![t_open.id.clone()]),
                false,
            ),
        )
        .unwrap(),
    );
    assert_eq!(t_combo.state, TaskState::Lined, "must wait on --needs");
    // Finish & check t_dep while t_open is STILL Working -> t_combo dispatches immediately!
    let _ = rt
        .handle(
            Some(&lead_grant),
            Some("chk"),
            None,
            None,
            BoardCall::TaskFinish {
                task_id: Some(t_dep.id.clone()),
                result: "dep done".to_owned(),
                outcome: Some(TaskOutcome::Success),
                memory: None,
            },
        )
        .unwrap();
    let _ = rt
        .handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            BoardCall::TaskCheck { task_id: t_dep.id.clone(), what: "ok".to_owned(), outcome: None, memory: None },
        )
        .unwrap();
    let combo_after = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            BoardCall::TaskShow { task_id: Some(t_combo.id.clone()) },
        )
        .unwrap(),
    );
    assert_eq!(combo_after.state, TaskState::Queued, "must dispatch once --needs is done even while --checks is open");
    assert_eq!(combo_after.checks, vec![t_open.id.clone()]);

    // 5. TaskEdit replaces and clears checks on a queued/unassigned task; mutation replies strip checks.
    let t_backlog = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            task_new_call("Backlog", "Editable", None, None, None, None, Some(vec![t_cancelled.id.clone()]), false),
        )
        .unwrap(),
    );
    let edited = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            Some("op-edit-checks"),
            BoardCall::TaskEdit {
                task_id: t_backlog.id.clone(),
                brief: None,
                needs: None,
                checks: Some(vec![t_open.id.clone()]),
            },
        )
        .unwrap(),
    );
    assert!(edited.checks.is_empty(), "TaskEdit reply must strip checks");
    let edit_receipt =
        rt.board.ledger().operation_receipt_get(&format!("m:{}", chief.id), "op-edit-checks").unwrap().unwrap();
    assert!(!edit_receipt.reply_json.contains("\"checks\""));
    let shown_after_edit = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            BoardCall::TaskShow { task_id: Some(t_backlog.id.clone()) },
        )
        .unwrap(),
    );
    assert_eq!(shown_after_edit.checks, vec![t_open.id.clone()]);

    // Clear checks on t_backlog.
    let _ = rt
        .handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            BoardCall::TaskEdit { task_id: t_backlog.id.clone(), brief: None, needs: None, checks: Some(Vec::new()) },
        )
        .unwrap();
    let shown_cleared = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            BoardCall::TaskShow { task_id: Some(t_backlog.id.clone()) },
        )
        .unwrap(),
    );
    assert!(shown_cleared.checks.is_empty());

    // 6. TaskDelete & TasksDeleteFinished cascade cleanly when referenced by checks.
    let t_done_target = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            task_new_call("Done target", "Finish me", Some("lead1"), None, None, None, None, false),
        )
        .unwrap(),
    );
    let _ = rt
        .handle(
            Some(&lead_grant),
            Some("chk"),
            None,
            None,
            BoardCall::TaskFinish {
                task_id: Some(t_done_target.id.clone()),
                result: "done".to_owned(),
                outcome: Some(TaskOutcome::Success),
                memory: None,
            },
        )
        .unwrap();
    let _ = rt
        .handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            BoardCall::TaskCheck {
                task_id: t_done_target.id.clone(),
                what: "done".to_owned(),
                outcome: None,
                memory: None,
            },
        )
        .unwrap();
    let _ = rt
        .handle(
            Some(&chief_grant),
            Some("chk"),
            None,
            None,
            BoardCall::TaskEdit {
                task_id: t_backlog.id.clone(),
                brief: None,
                needs: None,
                checks: Some(vec![t_cancelled.id.clone(), t_done_target.id.clone()]),
            },
        )
        .unwrap();
    let _ =
        rt.handle(None, Some("chk"), None, None, BoardCall::TaskDelete { task_id: t_cancelled.id.clone() }).unwrap();
    let _ = rt.handle(None, Some("chk"), None, None, BoardCall::TasksDeleteFinished).unwrap();
    let backlog_final = expect_task(
        rt.handle(None, Some("chk"), None, None, BoardCall::TaskShow { task_id: Some(t_backlog.id) }).unwrap(),
    );
    assert!(backlog_final.checks.is_empty(), "deleting check targets must cascade cleanly");
}

#[tokio::test]
async fn oe07_host_enforced_blind_isolation_persistence_fresh_session_and_rechecks() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let (rt, db_path) = {
        let db = tmp.path().join("blind.sqlite3");
        let cfg = BoardConfig {
            ledger_path: db.clone(),
            launches_root: tmp.path().join("launches"),
            cf4: PathBuf::from("/usr/bin/true"),
            env: Env::from_pairs([("HOME", tmp.path().as_os_str().to_os_string())]),
            harnesses: vec![Arc::new(MockHarness("mock")), Arc::new(cf_harness::Claude)],
            leftovers: Leftovers::End,
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };
        let rt = BoardRuntime::open_with(
            Ledger::open(&db).unwrap(),
            Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
            cfg,
            &tmp.path().join("host.sock"),
            Arc::new(PaneRegistry::new()),
            tokio::runtime::Handle::current(),
        )
        .unwrap();
        (rt, db)
    };

    let p = project_with_chief(&rt, tmp.path(), "blindproj");
    let chief = rt.board.ledger().member_by_name(p.id, "chief").unwrap().unwrap();
    let _lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "mock", None, None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let rev1 = member_on(&rt, &p, "rev1", MemberRole::Worker, "claude", None, None);
    let rev_backup = member_on(&rt, &p, "rev-backup", MemberRole::Worker, "mock", None, Some(rev1.id));
    let _counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None, None);

    // A worker configured with explicit `--resume` conversation flag on Claude harness.
    let resume_worker = rt
        .board
        .ledger()
        .member_add(
            &cf_ledger::NewMember {
                project_id: p.id,
                name: "resume-w",
                role: MemberRole::Worker,
                roles: &[],
                tier: Some(Tier::Standard),
                harness: "claude",
                model: None,
                model_name: None,
                effort: None,
                args: &["--resume".to_owned(), "conv-existing-1".to_owned()],
                pass: "p-resume-w",
                backup_of: None,
            },
            NOW,
        )
        .unwrap();

    let chief_grant = issue_grant(&rt, &chief, None, "chief");

    // Seed normal task T-1 (with message m-X and memory M-1) and finish & accept it.
    let t1 = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("blindproj"),
            None,
            None,
            task_new_call("Normal impl", "Build feature X", Some("w1"), None, None, None, None, false),
        )
        .unwrap(),
    );
    let t1_id = parse_label('T', &t1.id).unwrap();
    let w1_grant = issue_grant(&rt, &w1, Some(t1_id), "w1-t1");
    let _ = rt
        .handle(
            Some(&chief_grant),
            Some("blindproj"),
            None,
            None,
            memory_save_call(
                MemoryKind::Finding,
                MemoryTopic::Risk,
                Some("CANARY_MEMORY_SECRET_DO_NOT_LEAK"),
                None,
                None,
            ),
        )
        .unwrap();
    let _ = rt
        .handle(
            Some(&w1_grant),
            Some("blindproj"),
            None,
            None,
            BoardCall::TaskFinish {
                task_id: Some(t1.id.clone()),
                result: "PRIOR_WORKER_RESULT_DO_NOT_LEAK".to_owned(),
                outcome: Some(TaskOutcome::Success),
                memory: None,
            },
        )
        .unwrap();
    let _ = rt
        .handle(
            Some(&chief_grant),
            Some("blindproj"),
            None,
            None,
            BoardCall::TaskAccept { task_id: t1.id.clone(), outcome: None },
        )
        .unwrap();

    let BoardReply::LogPage { messages, .. } = rt
        .handle(
            None,
            Some("blindproj"),
            None,
            None,
            BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: Some(10),
                find: None,
                compact: false,
                message_id: None,
            },
        )
        .unwrap()
    else {
        panic!("expected LogPage");
    };
    let any_msg_id = messages[0].id.clone();

    // 1. Creation guards: reject `--blind` + `--after`, standing/Lead/Counsel targets, and `--resume` harness args.
    assert!(matches!(
        rt.handle(
            Some(&chief_grant),
            Some("blindproj"),
            None,
            None,
            task_new_call("Bad blind after", "Cannot continue", None, None, Some(t1.id.clone()), None, None, true),
        ),
        Err(BoardError::Refused(_))
    ));
    for bad_assignee in ["chief", "lead1", "counsel1", "resume-w"] {
        assert!(
            matches!(
                rt.handle(
                    Some(&chief_grant),
                    Some("blindproj"),
                    None,
                    None,
                    task_new_call(
                        "Bad blind target",
                        "Should refuse",
                        Some(bad_assignee),
                        None,
                        None,
                        None,
                        None,
                        true,
                    ),
                ),
                Err(BoardError::Refused(_))
            ),
            "blind task assignment to {bad_assignee} must be refused"
        );
    }

    // 2. Ordinary non-blind recheck via `--after` (+ `--checks`) succeeds and is NOT labelled blind.
    let recheck = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("blindproj"),
            None,
            None,
            task_new_call(
                "Ordinary recheck",
                "Check follow-up",
                None,
                None,
                Some(t1.id.clone()),
                None,
                Some(vec![t1.id.clone()]),
                false,
            ),
        )
        .unwrap(),
    );
    assert!(!recheck.blind, "ordinary --after recheck must NOT be labelled blind");

    // 3. Create blind task on rev1 with `--checks T-1` (invisible to rev1).
    let blind_task = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("blindproj"),
            None,
            None,
            task_new_call(
                "Independent audit",
                "Audit module M strictly from code.",
                Some("rev1"),
                None,
                None,
                None,
                Some(vec![t1.id.clone()]),
                true,
            ),
        )
        .unwrap(),
    );
    assert!(blind_task.blind);
    assert_eq!(blind_task.state, TaskState::Queued);
    let blind_tid = parse_label('T', &blind_task.id).unwrap();
    let rev1_grant = issue_grant(&rt, &rev1, Some(blind_tid), "rev1-blind");

    // 4. Fresh-session guards: refuse MemberChange adding `--resume` onto rev1 while holding blind task,
    //    refuse assigning an unassigned blind task to `resume-w`, and verify `candidate_conversation` /
    //    `conversation_to_take_up` return None for blind tasks + `try_start` refuses resume args.
    assert!(matches!(
        rt.handle(
            None,
            Some("blindproj"),
            None,
            None,
            BoardCall::MemberChange {
                name: "rev1".to_owned(),
                new_name: None,
                harness: "claude".to_owned(),
                model: None,
                effort: None,
                read: None,
                args: vec!["--resume".to_owned(), "conv-sneaky".to_owned()],
            },
        ),
        Err(BoardError::Refused(_))
    ));
    let unassigned_blind = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("blindproj"),
            None,
            None,
            task_new_call("Unassigned blind", "Neutral brief", None, None, None, None, None, true),
        )
        .unwrap(),
    );
    assert!(matches!(
        rt.handle(
            Some(&chief_grant),
            Some("blindproj"),
            None,
            None,
            BoardCall::TaskAssign { task_id: unassigned_blind.id.clone(), member: "resume-w".to_owned() },
        ),
        Err(BoardError::Refused(_))
    ));
    let rev1_row = rt.board.ledger().member(rev1.id).unwrap().unwrap();
    assert!(rt.candidate_conversation(&rev1_row, Some(blind_tid)).unwrap().is_none());
    let recover_check = ConvCheck::Recover(Some(("old-conv".to_owned(), Some(t1_id))));
    assert!(rt
        .conversation_to_take_up(&p, &rev1_row, Some(blind_tid), tmp.path(), &cf_harness::Claude, &recover_check)
        .unwrap()
        .is_none());
    // Defense-in-depth: even if a blind task were somehow assigned directly in SQLite to a
    // member whose args contain `--resume`, `try_start` STILL refuses to launch it.
    let seeded_blind =
        rt.board.ledger().task_add_with_blind(p.id, "Seeded blind", "Seeded neutral", true, NOW).unwrap();
    rt.board.ledger().task_set_assignee(seeded_blind.id, Some(resume_worker.id), NOW).unwrap();
    rt.board.ledger().task_set_state(seeded_blind.id, TaskState::Queued, NOW).unwrap();
    let resume_blind_key = PaneKey { member: resume_worker.id, task: Some(seeded_blind.id) };
    let err_start = match rt.try_start(&resume_worker, resume_blind_key, None, &ConvCheck::Unchecked) {
        Err(e) => e,
        Ok(_) => panic!("expected try_start to refuse resume_worker on blind task"),
    };
    assert!(err_start.contains("conversation or resume flag"), "unexpected try_start error: {err_start}");
    rt.board.ledger().task_set_state(seeded_blind.id, TaskState::Cancelled, NOW).unwrap();

    // 5. Exhaustive host-enforced blind boundary for rev1: denied calls produce uniform content-free error.
    let denied_calls = vec![
        memory_search_call(Some("CANARY")),
        memory_search_call(None),
        BoardCall::History {
            message_id: None,
            of: None,
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: None,
            participant: None,
            dialogue: false,
        },
        BoardCall::History {
            message_id: Some(any_msg_id.clone()),
            of: None,
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: None,
            participant: None,
            dialogue: false,
        },
        BoardCall::LogPage {
            task_id: None,
            before_id: None,
            limit: None,
            find: None,
            compact: false,
            message_id: Some(any_msg_id),
        },
        BoardCall::Screen { member: "w1".to_owned(), task_id: None },
        BoardCall::ForYou,
        BoardCall::TeamNews { told: None },
        BoardCall::ProjectLookup { dir: tmp.path().to_string_lossy().into_owned() },
        BoardCall::ProjectList,
        BoardCall::SpecsGet,
        BoardCall::SpecsTree,
        BoardCall::SpecsFile { path: "README.md".to_owned() },
        BoardCall::GlobalRulesGet,
        BoardCall::TaskShow { task_id: Some(t1.id.clone()) },
        BoardCall::TaskShow { task_id: Some("T-99999".to_owned()) },
        BoardCall::Say { to: "w1".to_owned(), body: "hey sibling".to_owned(), task_id: None },
        BoardCall::Say { to: t1.id.clone(), body: "hey foreign task".to_owned(), task_id: None },
        BoardCall::Ask { question: "foreign ask".to_owned(), task_id: Some(t1.id.clone()) },
        BoardCall::TaskFinish {
            task_id: Some(t1.id.clone()),
            result: "hijack".to_owned(),
            outcome: None,
            memory: None,
        },
        memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some("foreign save"), Some(&t1.id), None),
    ];
    let mut first_err_msg = None;
    for call in denied_calls {
        let err = rt.handle(Some(&rev1_grant), Some("blindproj"), None, None, call.clone()).unwrap_err();
        let BoardError::NotAllowed(msg) = err else {
            panic!("expected NotAllowed for blind call {call:?}, got {err:?}");
        };
        assert!(!msg.contains("CANARY") && !msg.contains(&t1.id), "error leaked content: {msg}");
        if let Some(ref expected) = first_err_msg {
            assert_eq!(&msg, expected, "blind denial error must be uniform across calls");
        } else {
            first_err_msg = Some(msg);
        }
    }
    // Blind worker cannot supersede Chief's M-1 or withdraw ANY handle (hard-denied with uniform
    // BLIND_DENIED NotAllowed BEFORE lookup or receipt replay, `m-5044` rule #6).
    for probe in [
        memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some("probe M-1"), None, Some("M-1")),
        BoardCall::MemoryWithdraw { handle: "M-1".to_owned() },
    ] {
        let err = rt.handle(Some(&rev1_grant), Some("blindproj"), None, None, probe).unwrap_err();
        let BoardError::NotAllowed(msg) = err else {
            panic!("expected NotAllowed for blind maintenance probe, got {err:?}");
        };
        assert_eq!(Some(msg), first_err_msg, "blind maintenance denial must match uniform BLIND_DENIED");
    }

    // Allowed calls for blind worker: Show (strict neutral blind_board_view), own TaskShow (neutral),
    // Say strictly to own owner (chief), and MemorySave on own blind task.
    let BoardReply::Board { board: blind_view } =
        rt.handle(Some(&rev1_grant), Some("blindproj"), None, None, BoardCall::Show { tasks: None }).unwrap()
    else {
        panic!("expected Board reply");
    };
    assert!(blind_view.members.is_empty(), "blind_board_view must hide all team members");
    assert_eq!(blind_view.change, 0, "blind_board_view must neutralize host-wide change counter");
    assert_eq!(blind_view.tasks.len(), 1);
    let own_v = &blind_view.tasks[0];
    assert_eq!(own_v.id, blind_task.id);
    assert!(own_v.blind);
    assert!(own_v.checks.is_empty());
    assert!(own_v.needs.is_none());
    assert!(own_v.result.is_none());
    assert!(own_v.outcome.is_none());
    assert!(own_v.owner.is_none());

    let own_task_show = expect_task(
        rt.handle(
            Some(&rev1_grant),
            Some("blindproj"),
            None,
            None,
            BoardCall::TaskShow { task_id: Some(blind_task.id.clone()) },
        )
        .unwrap(),
    );
    assert_eq!(&own_task_show, own_v);

    assert!(rt
        .handle(
            Some(&rev1_grant),
            Some("blindproj"),
            None,
            None,
            BoardCall::Say { to: "chief".to_owned(), body: "Clarifying module scope".to_owned(), task_id: None },
        )
        .is_ok());

    // 6. Neutral `given_body` / `moved_brief` across backup failover: backup receives ONLY neutral brief.
    let _ = rt
        .handle(
            Some(&chief_grant),
            Some("blindproj"),
            None,
            None,
            BoardCall::Say {
                to: "rev1".to_owned(),
                body: "SECRET_INTERMEDIATE_NOTE_FROM_REV1".to_owned(),
                task_id: Some(blind_task.id.clone()),
            },
        )
        .unwrap();
    // Detach dummy live slot so MemberToBackup moves immediately without waiting for a fake PTY exit.
    rt.slots().remove(&PaneKey { member: rev1.id, task: Some(blind_tid) });
    let moved_reply = rt
        .handle(
            Some(&chief_grant),
            Some("blindproj"),
            None,
            None,
            BoardCall::MemberToBackup { name: "rev1".to_owned(), now: true },
        )
        .unwrap();
    let BoardReply::MemberSwitched { moves, .. } = moved_reply else {
        panic!("expected MemberSwitched, got {moved_reply:?}");
    };
    assert_eq!(moves.len(), 1);
    assert_eq!(moves[0].outcome, cf_proto::MoveOutcome::Moved, "expected blind task to move to backup: {moves:?}");
    let backup_inbox = rt.board.ledger().unread_for_member(rev_backup.id).unwrap();
    assert!(!backup_inbox.is_empty());
    let backup_body = &backup_inbox[0].body;
    assert!(backup_body.contains("Independent audit"));
    assert!(
        !backup_body.contains("SECRET_INTERMEDIATE_NOTE_FROM_REV1"),
        "moved_brief leaked prior note: {backup_body}"
    );
    assert!(!backup_body.contains(&t1.id), "moved_brief leaked checks target: {backup_body}");

    let backup_grant = issue_grant(&rt, &rev_backup, Some(blind_tid), "backup-blind");
    assert!(matches!(
        rt.handle(Some(&backup_grant), Some("blindproj"), None, None, memory_search_call(None)),
        Err(BoardError::NotAllowed(_))
    ));

    // 7. Persistence across file-backed host restart: drop runtime, reopen same SQLite file, verify
    //    blind isolation STILL holds on `backup_grant`, AND persists during teardown after `TaskFinish`!
    drop(rt);
    let rt2 = BoardRuntime::open_with(
        Ledger::open(&db_path).unwrap(),
        Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
        BoardConfig {
            ledger_path: db_path.clone(),
            launches_root: tmp.path().join("launches"),
            cf4: PathBuf::from("/usr/bin/true"),
            env: Env::from_pairs([("HOME", tmp.path().as_os_str().to_os_string())]),
            harnesses: vec![Arc::new(MockHarness("mock")), Arc::new(cf_harness::Claude)],
            leftovers: Leftovers::End,
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        },
        &tmp.path().join("host.sock"),
        Arc::new(PaneRegistry::new()),
        tokio::runtime::Handle::current(),
    )
    .unwrap();

    // Still isolated immediately after restart (`tasks.blind = 1` persisted in SQLite across boot,
    // fresh run grants issued on the restarted host).
    let chief_grant = issue_grant(&rt2, &chief, None, "chief-restarted");
    let backup_grant = issue_grant(&rt2, &rev_backup, Some(blind_tid), "backup-restarted");
    assert!(matches!(
        rt2.handle(Some(&backup_grant), Some("blindproj"), None, None, memory_search_call(None)),
        Err(BoardError::NotAllowed(_))
    ));
    assert!(matches!(
        rt2.handle(
            Some(&backup_grant),
            Some("blindproj"),
            None,
            None,
            BoardCall::TaskShow { task_id: Some(t1.id.clone()) },
        ),
        Err(BoardError::NotAllowed(_))
    ));

    // Finish the blind task with an explicit memory contribution, then verify fail-closed teardown!
    let _ = rt2
        .handle(
            Some(&backup_grant),
            Some("blindproj"),
            None,
            None,
            BoardCall::TaskFinish {
                task_id: Some(blind_task.id.clone()),
                result: "Independent audit found 0 blockers".to_owned(),
                outcome: Some(TaskOutcome::Success),
                memory: Some(MemoryContribution {
                    kind: MemoryKind::Verification,
                    topic: MemoryTopic::Risk,
                    summary: Some("Independent audit verified module M cleanly".to_owned()),
                    basis: Some(MemoryBasis::Observed),
                    limitation: Some(MemoryLimitation::NoneStated),
                    attempt: None,
                    verdict: Some(MemoryVerdict::Pass),
                    supersedes: None,
                }),
            },
        )
        .unwrap();
    // During teardown (`Done` state, grant not yet revoked), blind isolation MUST stay fail-closed!
    assert!(matches!(
        rt2.handle(Some(&backup_grant), Some("blindproj"), None, None, memory_search_call(None)),
        Err(BoardError::NotAllowed(_))
    ));
    assert!(matches!(
        rt2.handle(
            Some(&backup_grant),
            Some("blindproj"),
            None,
            None,
            BoardCall::History {
                message_id: None,
                of: None,
                page: None,
                find: None,
                tools: false,
                before: None,
                limit: None,
                participant: None,
                dialogue: false,
            },
        ),
        Err(BoardError::NotAllowed(_))
    ));
    // Meanwhile Chief CAN search and see the blind reviewer's saved memory record!
    let (audit_hits, _, _) = search_hits(
        rt2.handle(Some(&chief_grant), Some("blindproj"), None, None, memory_search_call(Some("Independent audit")))
            .unwrap(),
    );
    assert_eq!(audit_hits.len(), 1);
    assert_eq!(audit_hits[0].record.author, "rev-backup");
    assert_eq!(audit_hits[0].record.verdict, Some(MemoryVerdict::Pass));

    // 8. Pre-upgrade `tasks.blind IS NULL` conservatively denies MemorySearch, whereas non-blind
    //    `blind = Some(false)` worker can search normally.
    // Clear `recheck` on w1 first so w1's slot is free for a fresh task.
    let _ = rt2
        .handle(
            Some(&chief_grant),
            Some("blindproj"),
            None,
            None,
            BoardCall::TaskCancel { task_id: recheck.id, reason: None },
        )
        .unwrap();
    let w1_t2 = expect_task(
        rt2.handle(
            Some(&chief_grant),
            Some("blindproj"),
            None,
            None,
            task_new_call("Legacy task", "Pre-upgrade", Some("w1"), None, None, None, None, false),
        )
        .unwrap(),
    );
    let w1_t2_id = parse_label('T', &w1_t2.id).unwrap();
    let w1_t2_grant = issue_grant(&rt2, &w1, Some(w1_t2_id), "w1-t2");
    assert!(rt2.handle(Some(&w1_t2_grant), Some("blindproj"), None, None, memory_search_call(None)).is_ok());
    // Clear `tasks.blind` to `NULL` (simulating pre-upgrade row): MemorySearch MUST now be conservatively denied!
    rt2.board.ledger().task_clear_blind_for_test(w1_t2_id).unwrap();
    assert!(matches!(
        rt2.handle(Some(&w1_t2_grant), Some("blindproj"), None, None, memory_search_call(None)),
        Err(BoardError::NotAllowed(_))
    ));
}

#[tokio::test]
async fn t1500_b1_memory_calls_and_blind_sessions_never_adopt_forged_sessions_or_wake_delivery() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let p = project_with_chief(&rt, tmp.path(), "b1sess");
    let chief = rt.board.ledger().member_by_name(p.id, "chief").unwrap().unwrap();
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None, None);
    let rev1 = member_on(&rt, &p, "rev1", MemberRole::Worker, "claude", None, None);
    let chief_grant = issue_grant(&rt, &chief, None, "chief");

    // 1. Non-blind worker with agent-named live pane: MemorySearch, accepted MemorySave, and
    //    rejected MemorySave carrying forged `session` MUST NEVER persist a session or wake delivery!
    let t_norm = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("b1sess"),
            None,
            None,
            task_new_call("Normal", "Work", Some("w1"), None, None, None, None, false),
        )
        .unwrap(),
    );
    let t_norm_id = parse_label('T', &t_norm.id).unwrap();
    let w1_grant = issue_grant(&rt, &w1, Some(t_norm_id), "w1-norm");
    let w1_key = PaneKey { member: w1.id, task: Some(t_norm_id) };
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&w1_key).unwrap().live.as_mut().unwrap();
        live.named_by_the_agent = Some((Some(t_norm_id), "claude".to_owned()));
        live.session_slot = Some((Some(t_norm_id), "claude".to_owned()));
    }

    let _ = rt
        .handle(Some(&w1_grant), Some("b1sess"), Some("forged-search-session"), None, memory_search_call(None))
        .unwrap();
    // Drain any prior wake permit from task creation before checking that memory calls do NOT wake delivery.
    let _ = tokio::time::timeout(Duration::from_millis(5), rt.wake.notified()).await;
    let wake_search = rt.wake.notified();
    let _ = rt
        .handle(Some(&w1_grant), Some("b1sess"), Some("forged-search-session-2"), None, memory_search_call(None))
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(20), wake_search).await.is_err(),
        "MemorySearch must NEVER wake delivery"
    );
    let wake_save = rt.wake.notified();
    let _ = rt
        .handle(
            Some(&w1_grant),
            Some("b1sess"),
            Some("forged-save-session"),
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some("Accepted save"), None, None),
        )
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(20), wake_save).await.is_err(),
        "accepted MemorySave must NEVER wake delivery"
    );
    let wake_rejected = rt.wake.notified();
    let _ = rt
        .handle(
            Some(&w1_grant),
            Some("b1sess"),
            Some("forged-rejected-save-session"),
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Risk, Some("password=leaked_secret_99"), None, None),
        )
        .unwrap_err();
    assert!(
        tokio::time::timeout(Duration::from_millis(20), wake_rejected).await.is_err(),
        "rejected MemorySave must NEVER wake delivery"
    );
    assert_eq!(
        rt.board.ledger().conversation_of(w1.id, Some(t_norm_id)).unwrap(),
        None,
        "MemorySearch and accepted/rejected MemorySave must NEVER persist session state"
    );

    // 1b. Bound member line (`handle_member`) on MemorySearch and rejected MemorySave with forged
    //     `session` MUST ALSO never persist a session or wake delivery.
    #[cfg(unix)]
    {
        let bound_tmp = tempfile::tempdir().unwrap();
        let team = super::member_link::fixture::Team::new(bound_tmp.path());
        let chief_pane = team.spawn("chief", MemberRole::Chief);
        let (scope, conn) = team.ready(&chief_pane);
        let _ = tokio::time::timeout(Duration::from_millis(5), team.rt.wake.notified()).await;
        let wake_bound_search = team.rt.wake.notified();
        let _ = team
            .rt
            .handle_member(
                &scope,
                Some(&chief_pane.pass),
                None,
                Some("forged-bound-search"),
                None,
                memory_search_call(None),
            )
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(20), wake_bound_search).await.is_err(),
            "bound MemorySearch must NEVER wake delivery"
        );
        let wake_bound_rej = team.rt.wake.notified();
        let _ = team
            .rt
            .handle_member(
                &scope,
                Some(&chief_pane.pass),
                None,
                Some("forged-bound-rejected-save"),
                None,
                memory_save_call(MemoryKind::Finding, MemoryTopic::Risk, Some("DB_PASSWORD=leaked99"), None, None),
            )
            .unwrap_err();
        assert!(
            tokio::time::timeout(Duration::from_millis(20), wake_bound_rej).await.is_err(),
            "bound rejected MemorySave must NEVER wake delivery"
        );
        assert_eq!(
            team.rt.board.ledger().conversation_of(chief_pane.key.member, None).unwrap(),
            None,
            "bound MemorySearch / rejected MemorySave must NEVER persist session state"
        );
        conn.close();
        team.rt.panes.kill_all();
    }

    // 2. Blind worker: forged `session` on Started, Show, Inbox, and TaskFinish + direct
    //    `keep_the_agents_session` call MUST NEVER persist any session into `conversations`!
    let t_blind = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("b1sess"),
            None,
            None,
            task_new_call("Blind", "Neutral criteria", Some("rev1"), None, None, None, None, true),
        )
        .unwrap(),
    );
    let t_blind_id = parse_label('T', &t_blind.id).unwrap();
    let rev1_grant = issue_grant(&rt, &rev1, Some(t_blind_id), "rev1-blind");
    let rev1_key = PaneKey { member: rev1.id, task: Some(t_blind_id) };
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&rev1_key).unwrap().live.as_mut().unwrap();
        live.named_by_the_agent = Some((Some(t_blind_id), "claude".to_owned()));
        live.session_slot = Some((Some(t_blind_id), "claude".to_owned()));
    }

    for call in [BoardCall::Started, BoardCall::Show { tasks: None }, BoardCall::Inbox] {
        let _ = rt.handle(Some(&rev1_grant), Some("b1sess"), Some("forged-blind-session"), None, call).unwrap();
    }
    rt.keep_the_agents_session(
        &rev1,
        rev1_key,
        SessionToKeep {
            named: (Some(t_blind_id), "claude".to_owned()),
            runs: RunsOn { model: None, model_name: None, effort: None, args: Vec::new() },
            used: false,
            replaced_new: false,
        },
        "direct-forged-blind-session",
        &ConvCheck::Unchecked,
    );
    assert_eq!(
        rt.board.ledger().conversation_of(rev1.id, Some(t_blind_id)).unwrap(),
        None,
        "blind tasks must NEVER adopt client-supplied sessions"
    );

    // 3. Forged/unmarked session in SQLite `conversations` MUST NOT be taken up by `lifecycle.rs`
    //    (forces `Conversation::New`); ONLY a host-marked fresh session for `(project, member, task)`
    //    is eligible for `TakeUp`, and `ConvCheck::Recover` ALWAYS forces `Conversation::New`!
    let rev1_row = rt.board.ledger().member(rev1.id).unwrap().unwrap();
    rt.board.ledger().conversation_set(rev1.id, Some(t_blind_id), "claude", "external-forged-uuid", NOW).unwrap();
    assert!(
        rt.candidate_conversation(&rev1_row, Some(t_blind_id)).unwrap().is_none(),
        "unmarked external session in conversations must NOT be candidate for blind TakeUp"
    );
    assert!(
        rt.conversation_to_take_up(
            &p,
            &rev1_row,
            Some(t_blind_id),
            tmp.path(),
            &cf_harness::Claude,
            &ConvCheck::Checked("external-forged-uuid".to_owned(), true),
        )
        .unwrap()
        .is_none(),
        "unmarked external session must force Conversation::New"
    );

    // Host-marked fresh blind session for this exact `(project, member, task)` IS accepted on normal
    // restart (`ConvCheck::Checked`), while `ConvCheck::Recover` STILL forces `Conversation::New`!
    let host_fresh = Uuid::new_v4().to_string();
    rt.board.ledger().conversation_set(rev1.id, Some(t_blind_id), "claude", &host_fresh, NOW + 1).unwrap();
    rt.board.ledger().blind_session_mark(p.id, rev1.id, t_blind_id, "claude", &host_fresh).unwrap();
    assert_eq!(
        rt.candidate_conversation(&rev1_row, Some(t_blind_id)).unwrap(),
        Some((host_fresh.clone(), None)),
        "host-marked fresh blind session should be recognized for exact (project, member, task)"
    );
    assert!(rt
        .conversation_to_take_up(
            &p,
            &rev1_row,
            Some(t_blind_id),
            tmp.path(),
            &cf_harness::Claude,
            &ConvCheck::Checked(host_fresh.clone(), true),
        )
        .unwrap()
        .is_some());
    assert!(
        rt.conversation_to_take_up(
            &p,
            &rev1_row,
            Some(t_blind_id),
            tmp.path(),
            &cf_harness::Claude,
            &ConvCheck::Recover(Some((host_fresh, None))),
        )
        .unwrap()
        .is_none(),
        "ConvCheck::Recover on a blind task must ALWAYS force Conversation::New"
    );

    // 4. End-to-end `try_start` on a recording harness confirms a blind task with a forged/unmarked
    //    session in `conversations` OR under `ConvCheck::Recover` ALWAYS receives `Conversation::New`
    //    (NEVER `Conversation::TakeUp`)!
    struct RecordingHarness(Arc<Mutex<Vec<String>>>);
    impl Harness for RecordingHarness {
        fn id(&self) -> &'static str {
            "rec"
        }
        fn flags(&self) -> &'static [Flag] {
            &[]
        }
        fn launch(&self, launch: &MemberLaunch<'_>) -> LaunchSpec {
            let label = match launch.conversation {
                Some(cf_harness::Conversation::New { name }) => format!("new:{name}"),
                Some(cf_harness::Conversation::TakeUp { name }) => format!("takeup:{name}"),
                None => "none".to_owned(),
            };
            self.0.lock().unwrap().push(label);
            LaunchSpec {
                program: noop_program(),
                args: noop_args(),
                env: Vec::new(),
                files: Vec::new(),
                door: DeliveryDoor::TypedLine { enter_after_ms: 250 },
                status: StatusSource { settle_ms: 400, first_turn_within_ms: 0, passive_permission_block: None },
                briefed: true,
                conversation: Named::AsAsked,
            }
        }
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let rt_rec = make_runtime_with(tmp.path(), Arc::clone(&clock), vec![Arc::new(RecordingHarness(Arc::clone(&seen)))]);
    let p_rec = project_of(&rt_rec, tmp.path(), "recproj");
    let _c_rec = member_on(&rt_rec, &p_rec, "chief", MemberRole::Chief, "rec", None, None);
    let r_rec = member_on(&rt_rec, &p_rec, "rev", MemberRole::Worker, "rec", None, None);
    let tb_rec = rt_rec.board.ledger().task_add_with_blind(p_rec.id, "Blind rec", "Neutral", true, NOW).unwrap();
    rt_rec.board.ledger().task_set_assignee(tb_rec.id, Some(r_rec.id), NOW).unwrap();
    rt_rec.board.ledger().task_set_state(tb_rec.id, TaskState::Queued, NOW).unwrap();
    // Inject unmarked foreign session into `conversations`: `try_start` MUST pass `Conversation::New`!
    rt_rec.board.ledger().conversation_set(r_rec.id, Some(tb_rec.id), "rec", "forged-session-id", NOW).unwrap();
    let rec_key = PaneKey { member: r_rec.id, task: Some(tb_rec.id) };
    let _ = rt_rec
        .try_start(&r_rec, rec_key, None, &ConvCheck::Checked("forged-session-id".to_owned(), true))
        .unwrap_or_else(|e| panic!("try_start failed: {e}"));
    // And under `ConvCheck::Recover` even after marking a legitimate host session: STILL `Conversation::New`!
    rt_rec.board.ledger().blind_session_mark(p_rec.id, r_rec.id, tb_rec.id, "rec", "host-created-id").unwrap();
    rt_rec.board.ledger().conversation_set(r_rec.id, Some(tb_rec.id), "rec", "host-created-id", NOW + 1).unwrap();
    let _ = rt_rec
        .try_start(&r_rec, rec_key, None, &ConvCheck::Recover(Some(("host-created-id".to_owned(), None))))
        .unwrap_or_else(|e| panic!("try_start failed: {e}"));
    let recorded = seen.lock().unwrap().clone();
    assert_eq!(recorded.len(), 2);
    assert!(
        recorded.iter().all(|entry| entry.starts_with("new:")),
        "blind try_start must force Conversation::New on forged session and ConvCheck::Recover: {recorded:?}"
    );
    rt_rec.panes.kill_all();
}

#[tokio::test]
async fn t1500_b2_blind_task_finish_reply_receipt_and_replay_return_strict_neutral_view() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let p = project_with_chief(&rt, tmp.path(), "b2fin");
    let chief = rt.board.ledger().member_by_name(p.id, "chief").unwrap().unwrap();
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "mock", None, None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let rev1 = member_on(&rt, &p, "rev1", MemberRole::Worker, "mock", None, None);
    let rev_backup = member_on(&rt, &p, "rev-backup", MemberRole::Worker, "mock", None, Some(rev1.id));

    let chief_grant = issue_grant(&rt, &chief, None, "chief");
    let lead_grant = issue_grant(&rt, &lead, None, "lead");

    // Feature + finished prerequisite task so blind task has `parent_feature_id`, `needs`, `checks`,
    // and prior backup movement.
    let feat = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("b2fin"),
            None,
            None,
            task_new_call("Parent Feature", "Feature brief", Some("lead1"), None, None, None, None, false),
        )
        .unwrap(),
    );
    let dep = expect_task(
        rt.handle(
            Some(&lead_grant),
            Some("b2fin"),
            None,
            None,
            task_new_call("Prereq Dep", "Build it", Some("w1"), None, None, Some(feat.id.clone()), None, false),
        )
        .unwrap(),
    );
    let dep_id = parse_label('T', &dep.id).unwrap();
    let w1_grant = issue_grant(&rt, &w1, Some(dep_id), "w1-dep");
    let _ = rt
        .handle(
            Some(&w1_grant),
            Some("b2fin"),
            None,
            None,
            BoardCall::TaskFinish {
                task_id: Some(dep.id.clone()),
                result: "dep finished".to_owned(),
                outcome: Some(TaskOutcome::Success),
                memory: None,
            },
        )
        .unwrap();
    let _ = rt
        .handle(
            Some(&lead_grant),
            Some("b2fin"),
            None,
            None,
            BoardCall::TaskAccept { task_id: dep.id.clone(), outcome: None },
        )
        .unwrap();

    let blind = expect_task(
        rt.handle(
            Some(&lead_grant),
            Some("b2fin"),
            None,
            None,
            task_new_call(
                "Blind review",
                "Check code strictly from criteria.",
                Some("rev1"),
                Some(vec![dep.id.clone()]),
                None,
                Some(feat.id.clone()),
                Some(vec![dep.id.clone()]),
                true,
            ),
        )
        .unwrap(),
    );
    let blind_id = parse_label('T', &blind.id).unwrap();
    // Move to backup so it also carries prior backup movement history.
    let _ = rt
        .handle(
            Some(&chief_grant),
            Some("b2fin"),
            None,
            None,
            BoardCall::MemberToBackup { name: "rev1".to_owned(), now: true },
        )
        .unwrap();
    let backup_grant = issue_grant(&rt, &rev_backup, Some(blind_id), "backup-fin");

    let finish_call = BoardCall::TaskFinish {
        task_id: Some(blind.id.clone()),
        result: "SECRET_BLIND_FINISH_RESULT_DO_NOT_LEAK".to_owned(),
        outcome: Some(TaskOutcome::Partial),
        memory: None,
    };
    let op_id = "op-blind-finish-neutral";
    let first_reply = rt.handle(Some(&backup_grant), Some("b2fin"), None, Some(op_id), finish_call.clone()).unwrap();
    let replay_reply = rt.handle(Some(&backup_grant), Some("b2fin"), None, Some(op_id), finish_call).unwrap();
    assert_eq!(first_reply, replay_reply, "op_id replay must return identical neutral reply");

    let finished = expect_task(first_reply);
    assert!(finished.blind);
    assert_eq!(finished.id, blind.id);
    assert_eq!(finished.state, TaskState::Done);
    assert!(finished.needs.is_none(), "needs leaked in blind TaskFinish: {finished:?}");
    assert!(finished.parent_feature_id.is_none(), "parent_feature_id leaked: {finished:?}");
    assert!(finished.checks.is_empty(), "checks leaked: {finished:?}");
    assert!(finished.refusal.is_none(), "refusal leaked: {finished:?}");
    assert!(finished.outcome.is_none(), "outcome leaked: {finished:?}");
    assert!(finished.result.is_none(), "result leaked: {finished:?}");
    assert!(finished.owner.is_none(), "owner leaked: {finished:?}");

    // Inspect stored SQLite operation_receipts JSON directly: zero leaked fields or IDs!
    let receipt =
        rt.board.ledger().operation_receipt_get(&format!("m:{}:t:{blind_id}", rev_backup.id), op_id).unwrap().unwrap();
    let raw_json = &receipt.reply_json;
    for forbidden in [
        "\"needs\"",
        "\"parentFeatureId\"",
        "\"checks\"",
        "\"refusal\"",
        "\"outcome\"",
        "SECRET_BLIND_FINISH_RESULT",
        &feat.id,
        &dep.id,
    ] {
        assert!(!raw_json.contains(forbidden), "stored blind TaskFinish receipt leaked {forbidden}: {raw_json}");
    }
}

#[tokio::test]
async fn t1500_b7_resume_arg_validation_on_routed_resting_backup_deferred_dispatch_and_off_turn_stop() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let p = project_with_chief(&rt, tmp.path(), "b7run");
    let chief = rt.board.ledger().member_by_name(p.id, "chief").unwrap().unwrap();
    let chief_grant = issue_grant(&rt, &chief, None, "chief");

    // 1. Routed blind task to a tier whose sole holder (`resume-only`) has `--resume` MUST refuse
    //    and roll back cleanly (zero stranded task in SQLite!).
    let _resume_only = rt
        .board
        .ledger()
        .member_add(
            &cf_ledger::NewMember {
                project_id: p.id,
                name: "resume-only",
                role: MemberRole::Worker,
                roles: &[],
                tier: Some(Tier::Light),
                harness: "claude",
                model: None,
                model_name: None,
                effort: None,
                args: &["--resume".to_owned(), "conv-existing".to_owned()],
                pass: "p-b7-resume-only",
                backup_of: None,
            },
            NOW,
        )
        .unwrap();
    let count_before = rt.board.ledger().tasks(p.id).unwrap().len();
    assert!(matches!(
        rt.handle(
            Some(&chief_grant),
            Some("b7run"),
            None,
            None,
            BoardCall::TaskNew {
                title: "Routed blind on resume".to_owned(),
                brief: "Neutral".to_owned(),
                assignee: None,
                tier: Some(Tier::Light),
                role: Some(MemberRole::Worker),
                needs: None,
                after: None,
                for_feature: None,
                checks: None,
                blind: true,
            },
        ),
        Err(BoardError::Refused(_))
    ));
    assert_eq!(
        rt.board.ledger().tasks(p.id).unwrap().len(),
        count_before,
        "failed routed blind TaskNew must roll back"
    );

    // 2. Resting primary (`w1`, clean) whose backup (`w1-backup`) has `--resume`:
    //    BOTH direct `TaskNew --to w1 --blind` AND routed `TaskNew --tier standard --blind` MUST
    //    refuse and roll back cleanly (never leaving a stranded blind task!).
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None, None);
    let _w1_backup = rt
        .board
        .ledger()
        .member_add(
            &cf_ledger::NewMember {
                project_id: p.id,
                name: "w1-backup",
                role: MemberRole::Worker,
                roles: &[],
                tier: None,
                harness: "claude",
                model: None,
                model_name: None,
                effort: None,
                args: &["--resume".to_owned(), "conv-backup".to_owned()],
                pass: "p-b7-w1-backup",
                backup_of: Some(w1.id),
            },
            NOW,
        )
        .unwrap();
    rt.board.ledger().member_cooldown_set(w1.id, NOW + 60_000, "resting").unwrap();
    let count_before = rt.board.ledger().tasks(p.id).unwrap().len();
    assert!(matches!(
        rt.handle(
            Some(&chief_grant),
            Some("b7run"),
            None,
            None,
            task_new_call("Direct resting blind", "Neutral", Some("w1"), None, None, None, None, true),
        ),
        Err(BoardError::Refused(_))
    ));
    assert_eq!(rt.board.ledger().tasks(p.id).unwrap().len(), count_before, "direct resting blind must roll back");
    assert!(matches!(
        rt.handle(
            Some(&chief_grant),
            Some("b7run"),
            None,
            None,
            BoardCall::TaskNew {
                title: "Routed resting blind".to_owned(),
                brief: "Neutral".to_owned(),
                assignee: None,
                tier: Some(Tier::Standard),
                role: Some(MemberRole::Worker),
                needs: None,
                after: None,
                for_feature: None,
                checks: None,
                blind: true,
            },
        ),
        Err(BoardError::Refused(_))
    ));
    assert_eq!(rt.board.ledger().tasks(p.id).unwrap().len(), count_before, "routed resting blind must roll back");
    rt.board.ledger().member_cooldown_clear(w1.id).unwrap();

    // 3. Tightened `MemberChange` refuses adding `--resume` onto a member OR its backup while an
    //    unassigned lined routed blind task targets their slot; and deferred `give_project_in_line`
    //    skips a resume-flagged runner instead of stranding the lined blind task!
    let w2 = rt
        .board
        .ledger()
        .member_add(
            &cf_ledger::NewMember {
                project_id: p.id,
                name: "w2",
                role: MemberRole::Worker,
                roles: &[],
                tier: Some(Tier::Complex),
                harness: "claude",
                model: None,
                model_name: None,
                effort: None,
                args: &[],
                pass: "p-b7-w2",
                backup_of: None,
            },
            NOW,
        )
        .unwrap();
    let _w2_backup = member_on(&rt, &p, "w2-backup", MemberRole::Worker, "claude", None, Some(w2.id));
    // Occupy `w2` with a normal task so the next routed blind task lines up unassigned on Complex.
    let busy_task = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("b7run"),
            None,
            None,
            task_new_call("Busy", "Keep w2 occupied", Some("w2"), None, None, None, None, false),
        )
        .unwrap(),
    );
    let lined_blind = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("b7run"),
            None,
            None,
            BoardCall::TaskNew {
                title: "Lined routed blind".to_owned(),
                brief: "Neutral".to_owned(),
                assignee: None,
                tier: Some(Tier::Complex),
                role: Some(MemberRole::Worker),
                needs: None,
                after: None,
                for_feature: None,
                checks: None,
                blind: true,
            },
        )
        .unwrap(),
    );
    assert_eq!(lined_blind.state, TaskState::Lined);
    let lined_blind_id = parse_label('T', &lined_blind.id).unwrap();

    for target_name in ["w2", "w2-backup"] {
        assert!(
            matches!(
                rt.handle(
                    None,
                    Some("b7run"),
                    None,
                    None,
                    BoardCall::MemberChange {
                        name: target_name.to_owned(),
                        new_name: None,
                        harness: "claude".to_owned(),
                        model: None,
                        effort: None,
                        read: None,
                        args: vec!["--resume".to_owned(), "conv-sneaky".to_owned()],
                    },
                ),
                Err(BoardError::Refused(_))
            ),
            "MemberChange adding --resume on {target_name} while lined routed blind targets its slot must refuse"
        );
    }

    // Even if `w2`'s args were mutated directly in SQLite before its slot frees, deferred dispatch
    // (`give_project_in_line`) MUST skip `w2` and leave the blind task cleanly `Lined` (not stranded!).
    rt.board
        .ledger()
        .member_change(w2.id, "claude", None, None, None, &["--resume".to_owned(), "conv-direct".to_owned()])
        .unwrap();
    let _ = rt
        .handle(
            Some(&chief_grant),
            Some("b7run"),
            None,
            None,
            BoardCall::TaskCancel { task_id: busy_task.id, reason: None },
        )
        .unwrap();
    let _ = rt.board.give_project_in_line(p.id).unwrap();
    let after_dispatch = rt.board.ledger().task(lined_blind_id).unwrap().unwrap();
    assert_eq!(
        after_dispatch.state,
        TaskState::Lined,
        "deferred dispatch must skip resume-flagged runner for blind task"
    );
    assert_eq!(after_dispatch.assignee, None);

    // 4. Off-turn stop race: if a blind task is staged to move from `w1` to clean `w3` (exhausted
    //    or held), and `w3` gains `--resume` before final commit, the atomic commit MUST refuse!
    let w3 = member_on(&rt, &p, "w3", MemberRole::Worker, "claude", None, None);
    let blind_ex = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("b7run"),
            None,
            None,
            task_new_call("Exhausted blind", "Neutral", Some("w1"), None, None, None, None, true),
        )
        .unwrap(),
    );
    let blind_ex_id = parse_label('T', &blind_ex.id).unwrap();
    assert!(rt
        .board
        .tell_of(
            w1.id,
            Some(blind_ex_id),
            &cf_engine::Trouble::NotReached {
                why: "notified, but no turn started",
                gave_up: cf_engine::delivery::GaveUp::Stuck,
            },
        )
        .unwrap());
    // Simulate `w3` gaining `--resume` before the final commit of `move_exhausted_task`!
    rt.board
        .ledger()
        .member_change(w3.id, "claude", None, None, None, &["--resume".to_owned(), "conv-race".to_owned()])
        .unwrap();
    let race_err = rt
        .board
        .move_exhausted_task(
            &Caller::Person,
            &p,
            blind_ex_id,
            "w3",
            cf_engine::ExhaustedDispatch::Telling(cf_engine::delivery::GaveUp::Stuck),
            cf_engine::ExhaustedStage::None,
        )
        .unwrap_err();
    assert!(
        matches!(&race_err, BoardError::Refused(why) if why.contains("conversation or resume flag")),
        "atomic commit must refuse blind move onto resume-flagged target: {race_err:?}"
    );
    assert_eq!(
        rt.board.ledger().task(blind_ex_id).unwrap().unwrap().assignee,
        Some(w1.id),
        "blind task must remain untouched on original holder after refused race"
    );
}

#[tokio::test]
async fn t1506_b7_blind_provider_refusal_claude_resume_backup_holds_without_moving() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "b7refusal");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "claude", None, None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None, None);
    let w1_backup = rt
        .board
        .ledger()
        .member_add(
            &cf_ledger::NewMember {
                project_id: p.id,
                name: "w1-backup",
                role: MemberRole::Worker,
                roles: &[],
                tier: Some(Tier::Standard),
                harness: "claude",
                model: None,
                model_name: None,
                effort: None,
                args: &["--resume".to_owned(), "conv-preconfigured".to_owned()],
                pass: "p-b7r-backup",
                backup_of: Some(w1.id),
            },
            NOW,
        )
        .unwrap();
    let chief_grant = issue_grant(&rt, &chief, None, "b7r-chief");

    let blind = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("b7refusal"),
            None,
            None,
            task_new_call("Blind refusal check", "Neutral blind brief.", Some("w1"), None, None, None, None, true),
        )
        .unwrap(),
    );
    let blind_id = parse_label('T', &blind.id).unwrap();
    let ledger = rt.board.ledger();

    // 1. Initial `refusal_backup` selection refuses a preconfigured `--resume` backup on a blind task.
    let w1_fresh = ledger.member(w1.id).unwrap().unwrap();
    assert_eq!(
        rt.board.refusal_backup(&w1_fresh, blind_id).unwrap(),
        Err(cf_ledger::HeldWhy::BackupHeld(cf_ledger::BackupHold::Other)),
        "refusal_backup must reject preconfigured --resume backup on blind tasks"
    );

    // 2. Even if a moving refusal stage was already created (e.g. backup gained `--resume` mid-stop),
    //    `move_refused_task_with_said` after a proven stop MUST NOT mark the refusal `Moved`: it must
    //    convert it to `Held`, notify the coordinator, leave assignee unchanged, and send zero messages
    //    to the backup.
    let run = cf_ledger::StopRun {
        member_id: w1.id,
        task_id: Some(blind_id),
        pane_id: "pane-blind-refusal".to_owned(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    let stage = ledger
        .atomic::<_, cf_ledger::LedgerError>(|| {
            let stage = ledger.pending_handoff_stage(
                cf_ledger::HandoffRequest {
                    task_id: blind_id,
                    from_member: w1.id,
                    to_member: w1_backup.id,
                    why: "quota reached",
                    asked_by: Party::Board,
                    run: cf_ledger::HandoffRun::Begin(&run),
                    reservation: None,
                },
                None,
                None,
                NOW,
            )?;
            ledger.refusal_record(&cf_ledger::Refusal {
                member_id: w1.id,
                task_id: Some(blind_id),
                kind: cf_ledger::RefusalKind::Usage,
                heading: "quota reached".to_owned(),
                at_ms: NOW,
                provider_reset_ms: None,
                coverage: cf_ledger::RefusalCoverage::Moving,
                to_member_id: Some(w1_backup.id),
                told: false,
                stage_id: Some(stage),
            })?;
            Ok(stage)
        })
        .unwrap();
    assert!(ledger.record_stop_proof(&run, NOW + 10).unwrap());

    let chief_unread_before = ledger.unread_for_member(chief.id).unwrap().len();
    let moved = rt.board.move_refused_task_with_said(blind_id, stage, Some("quota exceeded")).unwrap();
    assert!(moved.is_none(), "blind refusal must not move onto --resume backup");
    assert_eq!(ledger.task(blind_id).unwrap().unwrap().assignee, Some(w1.id), "assignee must remain unchanged");
    assert!(ledger.task_held(blind_id).unwrap(), "task must be held");
    assert_eq!(
        ledger.task_refusal(blind_id).unwrap().unwrap().coverage,
        cf_ledger::RefusalCoverage::Held(cf_ledger::HeldWhy::BackupHeld(cf_ledger::BackupHold::Other)),
        "refusal coverage must be Held, never Moved"
    );
    assert!(ledger.pending_handoff_get(blind_id).unwrap().is_none(), "handoff stage must be cleanly consumed");
    assert_eq!(
        ledger.unread_for_member(chief.id).unwrap().len(),
        chief_unread_before + 1,
        "coordinator must receive refusal hold notice"
    );
    assert!(ledger.unread_for_member(w1_backup.id).unwrap().is_empty(), "backup must receive zero messages");
}

/// `T-1507` (B5 no-echo): malformed string values for ALL W2B handle/task-id fields sent directly
/// to the host (`memory_search.{id,task_id}`, `memory_save.{supersedes,task_id}`,
/// `task_new.checks`, `task_edit.checks`) must return fixed no-echo errors without leaking raw
/// caller strings.
#[tokio::test]
async fn t1507_b5_host_w2b_string_handle_and_id_errors_never_echo_canaries() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_of(&rt, tmp.path(), "b5echo");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "claude", None, None);
    let chief_grant = issue_grant(&rt, &chief, None, "b5echo-chief");
    let existing = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("b5echo"),
            None,
            None,
            BoardCall::TaskNew {
                title: "Seed".to_owned(),
                brief: "Seed brief".to_owned(),
                assignee: None,
                tier: None,
                role: None,
                needs: None,
                after: None,
                for_feature: None,
                checks: None,
                blind: false,
            },
        )
        .unwrap(),
    );

    let canary = "VALUE_CANARY";
    let bad_calls = [
        BoardCall::MemorySearch {
            query: None,
            task_id: None,
            kind: None,
            topic: None,
            handle: Some(canary.to_owned()),
            history: false,
            limit: None,
        },
        BoardCall::MemorySearch {
            query: None,
            task_id: Some(canary.to_owned()),
            kind: None,
            topic: None,
            handle: None,
            history: false,
            limit: None,
        },
        BoardCall::MemorySave {
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Risk,
            summary: Some("safe note".to_owned()),
            basis: None,
            limitation: None,
            attempt: None,
            verdict: None,
            task_id: None,
            supersedes: Some(canary.to_owned()),
        },
        BoardCall::MemorySave {
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Risk,
            summary: Some("safe note".to_owned()),
            basis: None,
            limitation: None,
            attempt: None,
            verdict: None,
            task_id: Some(canary.to_owned()),
            supersedes: None,
        },
        BoardCall::MemoryWithdraw { handle: canary.to_owned() },
        BoardCall::TaskFinish {
            task_id: Some(existing.id.clone()),
            result: "done".to_owned(),
            outcome: None,
            memory: Some(MemoryContribution {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Risk,
                summary: Some("safe note".to_owned()),
                basis: None,
                limitation: None,
                attempt: None,
                verdict: None,
                supersedes: Some(canary.to_owned()),
            }),
        },
        BoardCall::TaskCheck {
            task_id: existing.id.clone(),
            what: "checked".to_owned(),
            outcome: None,
            memory: Some(MemoryContribution {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Risk,
                summary: Some("safe note".to_owned()),
                basis: None,
                limitation: None,
                attempt: None,
                verdict: None,
                supersedes: Some(canary.to_owned()),
            }),
        },
        BoardCall::TaskNew {
            title: "Check".to_owned(),
            brief: "Brief".to_owned(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: None,
            for_feature: None,
            checks: Some(vec![canary.to_owned()]),
            blind: false,
        },
        BoardCall::TaskEdit { task_id: existing.id, brief: None, needs: None, checks: Some(vec![canary.to_owned()]) },
    ];

    for (idx, call) in bad_calls.into_iter().enumerate() {
        let err = rt
            .handle(Some(&chief_grant), Some("b5echo"), None, None, call)
            .expect_err(&format!("malformed call {idx} must fail"));
        let msg = err.to_string();
        assert!(!msg.contains(canary), "host error {idx} leaked canary {canary:?}: {msg}");
    }
}

/// `[OE-11]` execution-safe deduplication invariants over real `BoardRuntime`:
/// 1. Exact `op_id` retry of `MemorySave`, `MemoryWithdraw`, `TaskFinish(memory)`, and
///    `TaskCheck(memory)` replays the exact same `M-n`/ack with zero duplicate rows.
/// 2. Rework re-run on the same `T-n` with identical author, task, summary, and verdict creates a
///    DISTINCT `M-n`.
/// 3. Independent verification with identical summary and verdict creates a DISTINCT `M-n`.
/// 4. Changed outcome, verdict, or limitation creates a DISTINCT `M-n`.
/// 5. Missing/uncertain `op_id` (`None`) creates DISTINCT `M-n` records (never collapses).
#[tokio::test]
async fn oe11_five_execution_safe_deduplication_invariants_over_board_runtime() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let p = project_with_chief(&rt, tmp.path(), "dedup");
    let chief = rt.board.ledger().member_by_name(p.id, "chief").unwrap().unwrap();
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "mock", None, None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let rev1 = member_on(&rt, &p, "rev1", MemberRole::Reviewer, "mock", None, None);
    let chief_grant = issue_grant(&rt, &chief, None, "dedup-chief");
    let lead_grant = issue_grant(&rt, &lead, None, "dedup-lead");

    // Invariant 1: Exact `op_id` retry of MemorySave, MemoryWithdraw, TaskFinish(memory), TaskCheck(memory).
    let save_call =
        memory_save_call(MemoryKind::Decision, MemoryTopic::Choice, Some("Use deterministic op_id replay"), None, None);
    let s1 =
        saved_ack(rt.handle(Some(&chief_grant), Some("dedup"), None, Some("op-save-1"), save_call.clone()).unwrap());
    clock.advance(25);
    let s2 = saved_ack(rt.handle(Some(&chief_grant), Some("dedup"), None, Some("op-save-1"), save_call).unwrap());
    assert_eq!(s1, s2, "MemorySave op_id retry must return identical ack");
    assert_eq!(rt.board.ledger().memory_list_project(p.id).unwrap().len(), 1);

    let wd_call = BoardCall::MemoryWithdraw { handle: s1.handle.clone() };
    let w_ack1 =
        withdrawn_ack(rt.handle(Some(&chief_grant), Some("dedup"), None, Some("op-wd-1"), wd_call.clone()).unwrap());
    clock.advance(25);
    let w_ack2 = withdrawn_ack(rt.handle(Some(&chief_grant), Some("dedup"), None, Some("op-wd-1"), wd_call).unwrap());
    assert_eq!(w_ack1, w_ack2, "MemoryWithdraw op_id retry must return identical ack instead of already-withdrawn");

    // Invariant 2: Rework re-run on same T-n with IDENTICAL author, task, summary, and verdict -> DISTINCT M-n!
    let feat = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("dedup"),
            None,
            None,
            task_new_call("Feature", "Build", Some("lead1"), None, None, None, None, false),
        )
        .unwrap(),
    );
    let t1 = expect_task(
        rt.handle(
            Some(&lead_grant),
            Some("dedup"),
            None,
            None,
            task_new_call("Run check", "Verify cache", Some("w1"), None, None, None, None, false),
        )
        .unwrap(),
    );
    let t1_id = parse_label('T', &t1.id).unwrap();
    let w1_grant = issue_grant(&rt, &w1, Some(t1_id), "dedup-w1");

    let identical_contrib = MemoryContribution {
        kind: MemoryKind::Verification,
        topic: MemoryTopic::Test,
        summary: Some("Cache suite verified on staging".to_owned()),
        basis: Some(MemoryBasis::Observed),
        limitation: Some(MemoryLimitation::Sample),
        attempt: None,
        verdict: Some(MemoryVerdict::Pass),
        supersedes: None,
    };
    let fin_call_1 = BoardCall::TaskFinish {
        task_id: Some(t1.id.clone()),
        result: "Run 1 complete".to_owned(),
        outcome: Some(TaskOutcome::Success),
        memory: Some(identical_contrib.clone()),
    };
    let fin_r1 = rt.handle(Some(&w1_grant), Some("dedup"), None, Some("op-fin-1"), fin_call_1.clone()).unwrap();
    let fin_r1_retry = rt.handle(Some(&w1_grant), Some("dedup"), None, Some("op-fin-1"), fin_call_1).unwrap();
    assert_eq!(fin_r1, fin_r1_retry, "TaskFinish(memory) op_id retry must replay cleanly");
    let count_after_run1 = rt.board.ledger().memory_list_project(p.id).unwrap().len();

    // Send T-1 back for rework and finish AGAIN with identical author, task, summary, and verdict!
    let _ = rt
        .handle(
            Some(&lead_grant),
            Some("dedup"),
            None,
            None,
            BoardCall::TaskRework { task_id: t1.id.clone(), note: "Re-run after config change".to_owned() },
        )
        .unwrap();
    clock.advance(25);
    let _ = rt
        .handle(
            Some(&w1_grant),
            Some("dedup"),
            None,
            Some("op-fin-2"),
            BoardCall::TaskFinish {
                task_id: Some(t1.id.clone()),
                result: "Run 2 complete".to_owned(),
                outcome: Some(TaskOutcome::Success),
                memory: Some(identical_contrib.clone()),
            },
        )
        .unwrap();
    let rows_after_rework = rt.board.ledger().memory_list_project(p.id).unwrap();
    assert_eq!(rows_after_rework.len(), count_after_run1 + 1, "rework re-run must create a DISTINCT M-n");
    assert_ne!(rows_after_rework[0].seq, rows_after_rework[1].seq);
    assert_eq!(rows_after_rework[0].source_task_id, Some(t1_id));
    assert_eq!(rows_after_rework[1].source_task_id, Some(t1_id));
    assert_eq!(rows_after_rework[0].author_id, rows_after_rework[1].author_id);
    assert_eq!(rows_after_rework[0].summary, rows_after_rework[1].summary);
    assert_eq!(rows_after_rework[0].verdict, rows_after_rework[1].verdict);

    // Finish feature + TaskCheck(memory) op_id retry.
    let _ = rt
        .handle(Some(&lead_grant), Some("dedup"), None, None, BoardCall::TaskAccept { task_id: t1.id, outcome: None })
        .unwrap();
    let _ = rt
        .handle(
            Some(&lead_grant),
            Some("dedup"),
            None,
            None,
            BoardCall::TaskFinish {
                task_id: Some(feat.id.clone()),
                result: "Feature done".to_owned(),
                outcome: Some(TaskOutcome::Success),
                memory: None,
            },
        )
        .unwrap();
    let count_before_chk = rt.board.ledger().memory_list_project(p.id).unwrap().len();
    let chk_call = BoardCall::TaskCheck {
        task_id: feat.id.clone(),
        what: "Verified feature".to_owned(),
        outcome: Some(TaskOutcome::Success),
        memory: Some(identical_contrib.clone()),
    };
    let chk1 = rt.handle(Some(&chief_grant), Some("dedup"), None, Some("op-chk-1"), chk_call.clone()).unwrap();
    let chk2 = rt.handle(Some(&chief_grant), Some("dedup"), None, Some("op-chk-1"), chk_call).unwrap();
    assert_eq!(chk1, chk2, "TaskCheck(memory) op_id retry must replay cleanly");
    assert_eq!(rt.board.ledger().memory_list_project(p.id).unwrap().len(), count_before_chk + 1);

    // Invariant 3: Independent verification (distinct reviewer on its own task, identical summary & verdict) -> DISTINCT M-n!
    let t_rev = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("dedup"),
            None,
            None,
            task_new_call(
                "Independent verify",
                "Verify cache independently",
                Some("rev1"),
                None,
                None,
                None,
                None,
                false,
            ),
        )
        .unwrap(),
    );
    let t_rev_id = parse_label('T', &t_rev.id).unwrap();
    let rev1_grant = issue_grant(&rt, &rev1, Some(t_rev_id), "dedup-rev1");
    let count_before_indep = rt.board.ledger().memory_list_project(p.id).unwrap().len();
    clock.advance(25);
    let _ = rt
        .handle(
            Some(&rev1_grant),
            Some("dedup"),
            None,
            Some("op-indep-1"),
            BoardCall::TaskFinish {
                task_id: Some(t_rev.id),
                result: "Independent check passed".to_owned(),
                outcome: Some(TaskOutcome::Success),
                memory: Some(identical_contrib.clone()),
            },
        )
        .unwrap();
    assert_eq!(
        rt.board.ledger().memory_list_project(p.id).unwrap().len(),
        count_before_indep + 1,
        "independent verification must create a DISTINCT M-n"
    );

    // Invariant 4: Changed outcome/verdict/limitation with identical summary -> DISTINCT M-n each!
    let v_pass = saved_ack(
        rt.handle(
            Some(&chief_grant),
            Some("dedup"),
            None,
            Some("op-var-1"),
            BoardCall::MemorySave {
                kind: MemoryKind::Verification,
                topic: MemoryTopic::Test,
                summary: Some("Same verification summary".to_owned()),
                basis: Some(MemoryBasis::Observed),
                limitation: Some(MemoryLimitation::Sample),
                attempt: None,
                verdict: Some(MemoryVerdict::Pass),
                task_id: None,
                supersedes: None,
            },
        )
        .unwrap(),
    );
    let v_fail = saved_ack(
        rt.handle(
            Some(&chief_grant),
            Some("dedup"),
            None,
            Some("op-var-2"),
            BoardCall::MemorySave {
                kind: MemoryKind::Verification,
                topic: MemoryTopic::Test,
                summary: Some("Same verification summary".to_owned()),
                basis: Some(MemoryBasis::Observed),
                limitation: Some(MemoryLimitation::Sample),
                attempt: None,
                verdict: Some(MemoryVerdict::Fail),
                task_id: None,
                supersedes: None,
            },
        )
        .unwrap(),
    );
    let v_env = saved_ack(
        rt.handle(
            Some(&chief_grant),
            Some("dedup"),
            None,
            Some("op-var-3"),
            BoardCall::MemorySave {
                kind: MemoryKind::Verification,
                topic: MemoryTopic::Test,
                summary: Some("Same verification summary".to_owned()),
                basis: Some(MemoryBasis::Observed),
                limitation: Some(MemoryLimitation::Environment),
                attempt: None,
                verdict: Some(MemoryVerdict::Pass),
                task_id: None,
                supersedes: None,
            },
        )
        .unwrap(),
    );
    assert_ne!(v_pass.handle, v_fail.handle);
    assert_ne!(v_pass.handle, v_env.handle);
    assert_ne!(v_fail.handle, v_env.handle);
    // Also TaskCheck with changed outcome (`Partial` vs earlier `Success`) -> DISTINCT M-n!
    let count_before_chk_outcome = rt.board.ledger().memory_list_project(p.id).unwrap().len();
    let _ = rt
        .handle(
            Some(&chief_grant),
            Some("dedup"),
            None,
            Some("op-chk-partial"),
            BoardCall::TaskCheck {
                task_id: feat.id,
                what: "Re-checked with partial outcome".to_owned(),
                outcome: Some(TaskOutcome::Partial),
                memory: Some(identical_contrib),
            },
        )
        .unwrap();
    assert_eq!(rt.board.ledger().memory_list_project(p.id).unwrap().len(), count_before_chk_outcome + 1);

    // Invariant 5: Missing / uncertain `op_id` (`None`) creates DISTINCT M-n records!
    let no_op_1 = saved_ack(
        rt.handle(
            Some(&chief_grant),
            Some("dedup"),
            None,
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some("Unkeyed observation"), None, None),
        )
        .unwrap(),
    );
    let no_op_2 = saved_ack(
        rt.handle(
            Some(&chief_grant),
            Some("dedup"),
            None,
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some("Unkeyed observation"), None, None),
        )
        .unwrap(),
    );
    assert_ne!(no_op_1.handle, no_op_2.handle, "calls without op_id must never silently collapse");
}

/// `[OE-11]` host-level `--blind` oracle-free refusal for `MemoryWithdraw`,
/// `MemorySave { supersedes: Some(_) }`, and `TaskFinish { memory: Some(supersedes) }` BEFORE any
/// lookup or receipt replay, plus incarnation-scoped `op_id` receipt isolation and non-disruptive
/// delivery/session behavior for `MemoryWithdraw`.
#[tokio::test]
async fn oe11_host_blind_pre_receipt_denial_and_withdraw_incarnation_receipt_isolation() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let p = project_with_chief(&rt, tmp.path(), "oe11host");
    let chief = rt.board.ledger().member_by_name(p.id, "chief").unwrap().unwrap();
    let rev1 = member_on(&rt, &p, "rev1", MemberRole::Reviewer, "claude", None, None);
    let chief_grant = issue_grant(&rt, &chief, None, "oe11-chief");

    // Seed Chief's M-1 and create a blind task for rev1.
    let m1 = saved_ack(
        rt.handle(
            Some(&chief_grant),
            Some("oe11host"),
            None,
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Risk, Some("Chief baseline finding"), None, None),
        )
        .unwrap(),
    );
    assert_eq!(m1.handle, "M-1");

    let blind = expect_task(
        rt.handle(
            Some(&chief_grant),
            Some("oe11host"),
            None,
            None,
            task_new_call("Blind audit", "Inspect neutrally", Some("rev1"), None, None, None, None, true),
        )
        .unwrap(),
    );
    let blind_tid = parse_label('T', &blind.id).unwrap();
    let rev1_grant = issue_grant(&rt, &rev1, Some(blind_tid), "oe11-rev1-blind");

    // Blind caller saves its own fresh note with `op-blind-fresh` (committing a receipt for that op_id).
    // Its ack handle MUST be masked (`M-blind`) on BOTH initial save AND `op_id` replay so blind
    // callers cannot infer project `MAX(seq)+1`, while non-blind search still sees the real `M-2` row!
    let m2 = saved_ack(
        rt.handle(
            Some(&rev1_grant),
            Some("oe11host"),
            None,
            Some("op-blind-fresh"),
            memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some("Blind own note"), None, None),
        )
        .unwrap(),
    );
    assert_eq!(m2.handle, "M-blind", "blind memory_save must mask sequential handle");
    let m2_replay = saved_ack(
        rt.handle(
            Some(&rev1_grant),
            Some("oe11host"),
            None,
            Some("op-blind-fresh"),
            memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some("Blind own note"), None, None),
        )
        .unwrap(),
    );
    assert_eq!(m2_replay.handle, "M-blind", "blind memory_save op_id replay must also stay masked");

    // Seed a historical pre-upgrade unmasked receipt (`"handle":"M-77"`) into `operation_receipts`
    // and replay it as the blind worker: reply-time masking MUST still return `"M-blind"` (`T-1660` #7)!
    let blind_scope = cf_ledger::project_incarnation_receipt_scope(&p, &format!("m:{}:t:{blind_tid}", rev1.id));
    let stored_receipt = rt
        .board
        .ledger()
        .operation_receipt_get(&blind_scope, "op-blind-fresh")
        .unwrap()
        .expect("fresh blind receipt must be persisted");
    let legacy_unmasked_json = stored_receipt.reply_json.replace("\"M-blind\"", "\"M-77\"");
    assert!(legacy_unmasked_json.contains("\"M-77\""), "{legacy_unmasked_json}");
    rt.board
        .ledger()
        .operation_receipt_put(
            &blind_scope,
            "op-blind-legacy-unmasked",
            &stored_receipt.request_digest,
            &legacy_unmasked_json,
            NOW,
        )
        .unwrap();
    let legacy_replay = saved_ack(
        rt.handle(
            Some(&rev1_grant),
            Some("oe11host"),
            None,
            Some("op-blind-legacy-unmasked"),
            memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some("Blind own note"), None, None),
        )
        .unwrap(),
    );
    assert_eq!(
        legacy_replay.handle, "M-blind",
        "historical unmasked blind receipt must be masked to M-blind at reply time"
    );

    // Non-blind Chief search still observes the real stored sequential handle `M-2`!
    let (chief_hits, _, _) = search_hits(
        rt.handle(
            Some(&chief_grant),
            Some("oe11host"),
            None,
            None,
            BoardCall::MemorySearch {
                query: Some("Blind own note".to_owned()),
                task_id: None,
                kind: None,
                topic: None,
                handle: None,
                history: false,
                limit: None,
            },
        )
        .unwrap(),
    );
    assert_eq!(chief_hits.len(), 1);
    assert_eq!(chief_hits[0].record.handle, "M-2");

    // Blind `Show` MUST return neutralized `change: 0` even after host activity increments `changes`,
    // and blind `BrowserDiagnose` MUST return uniform `NotAllowed(BLIND_DENIED)` regardless of URL
    // or sign-in state (zero sign-in-state oracle!).
    let BoardReply::Board { board: chief_view } =
        rt.handle(Some(&chief_grant), Some("oe11host"), None, None, BoardCall::Show { tasks: None }).unwrap()
    else {
        panic!("expected Board reply");
    };
    assert!(chief_view.change > 0, "non-blind view should observe host activity counter");
    let BoardReply::Board { board: blind_show } =
        rt.handle(Some(&rev1_grant), Some("oe11host"), None, None, BoardCall::Show { tasks: None }).unwrap()
    else {
        panic!("expected Board reply");
    };
    assert_eq!(blind_show.change, 0, "blind Show must neutralize host-wide change counter");

    let diag_no_url = rt
        .handle(
            Some(&rev1_grant),
            Some("oe11host"),
            None,
            None,
            BoardCall::BrowserDiagnose {
                target: cf_proto::BrowserTarget::Isolated,
                kind: cf_proto::BrowserDiagnosticKind::LighthousePerformanceSeo,
                url: None,
            },
        )
        .expect_err("blind BrowserDiagnose without URL must be uniformly denied");
    let diag_with_url = rt
        .handle(
            Some(&rev1_grant),
            Some("oe11host"),
            None,
            None,
            BoardCall::BrowserDiagnose {
                target: cf_proto::BrowserTarget::Isolated,
                kind: cf_proto::BrowserDiagnosticKind::InternalTraceMetrics,
                url: Some("http://127.0.0.1:4000".to_owned()),
            },
        )
        .expect_err("blind BrowserDiagnose with URL must be uniformly denied");
    assert!(matches!(diag_no_url, BoardError::NotAllowed(_)), "{diag_no_url:?}");
    assert_eq!(diag_no_url.to_string(), diag_with_url.to_string());

    // Every blind maintenance call — across M-1 (other), M-2 (own!), M-99999 (missing), and a
    // malformed canary — MUST return the EXACT SAME uniform `NotAllowed(BLIND_DENIED)` BEFORE
    // handle parsing, DB lookup, OR receipt replay (even when reusing `op-blind-fresh`!).
    let mut blind_calls = Vec::new();
    for handle in ["M-1", "M-2", "M-99999", "MALFORMED_BLIND_CANARY"] {
        blind_calls.push(BoardCall::MemoryWithdraw { handle: handle.to_owned() });
        blind_calls.push(memory_save_call(
            MemoryKind::Finding,
            MemoryTopic::Gap,
            Some("Blind supersede attempt"),
            None,
            Some(handle),
        ));
        blind_calls.push(BoardCall::TaskFinish {
            task_id: Some(blind.id.clone()),
            result: "Blind finish with supersedes".to_owned(),
            outcome: Some(TaskOutcome::Success),
            memory: Some(MemoryContribution {
                kind: MemoryKind::Verification,
                topic: MemoryTopic::Test,
                summary: Some("Blind finish supersede".to_owned()),
                basis: Some(MemoryBasis::Observed),
                limitation: None,
                attempt: None,
                verdict: Some(MemoryVerdict::Pass),
                supersedes: Some(handle.to_owned()),
            }),
        });
    }
    let mut expected_blind_msg: Option<String> = None;
    for (idx, call) in blind_calls.into_iter().enumerate() {
        let err = rt
            .handle(Some(&rev1_grant), Some("oe11host"), None, Some("op-blind-fresh"), call)
            .expect_err(&format!("blind maintenance call {idx} must be denied"));
        let BoardError::NotAllowed(msg) = err else {
            panic!("call {idx}: expected NotAllowed before lookup/receipt replay, got {err:?}");
        };
        assert!(!msg.contains("MALFORMED_BLIND_CANARY"), "leaked canary: {msg}");
        if let Some(ref exp) = expected_blind_msg {
            assert_eq!(&msg, exp, "blind denial message diverged on call {idx}");
        } else {
            expected_blind_msg = Some(msg);
        }
    }
    // Blind task and M-2 remain completely untouched.
    assert_eq!(rt.board.ledger().task(blind_tid).unwrap().unwrap().state, TaskState::Queued);
    let m2_rec = rt.board.ledger().memory_get_by_seq(p.id, 2).unwrap().unwrap();
    assert!(m2_rec.withdrawn_at_ms.is_none() && m2_rec.superseded_by_seq.is_none());

    // Non-disruptive `MemoryWithdraw`: never wakes delivery, never persists sessions, never bumps
    // `board.change`, never rearms `failed_starts`.
    let chief_key = PaneKey::own(chief.id);
    {
        let mut slots = rt.slots();
        let slot = slots.entry(chief_key).or_default();
        slot.failed_starts = 3;
        if let Some(live) = slot.live.as_mut() {
            live.named_by_the_agent = Some((None, "claude".to_owned()));
            live.session_slot = Some((None, "claude".to_owned()));
        }
    }
    let _ = tokio::time::timeout(Duration::from_millis(5), rt.wake.notified()).await;
    let change_before = rt.view(&p, &Caller::Person).unwrap().change;
    let wake_wd = rt.wake.notified();
    let wd_ack = withdrawn_ack(
        rt.handle(
            Some(&chief_grant),
            Some("oe11host"),
            Some("forged-withdraw-session"),
            Some("op-quiet-wd"),
            BoardCall::MemoryWithdraw { handle: "M-1".to_owned() },
        )
        .unwrap(),
    );
    assert_eq!(wd_ack.handle, "M-1");
    assert!(
        tokio::time::timeout(Duration::from_millis(20), wake_wd).await.is_err(),
        "MemoryWithdraw must NEVER wake delivery"
    );
    assert_eq!(rt.view(&p, &Caller::Person).unwrap().change, change_before, "MemoryWithdraw must not bump change");
    assert_eq!(rt.slots().get(&chief_key).unwrap().failed_starts, 3, "MemoryWithdraw must not rearm failed_starts");
    assert_eq!(
        rt.board.ledger().conversation_of(chief.id, None).unwrap(),
        None,
        "MemoryWithdraw must NEVER persist session state"
    );

    // Incarnation-scoped `op_id` receipt isolation for `MemoryWithdraw`:
    // 1. Same-`op_id` retry succeeds idempotently within the same incarnation.
    // 2. Deleting and recreating the project with the EXACT same slug never replays the old receipt.
    let reuse_dir = tmp.path().join("wd-reuse");
    std::fs::create_dir_all(&reuse_dir).unwrap();
    let reuse_path = reuse_dir.to_string_lossy().into_owned();
    let _p1 = rt.board.ledger().project_add("wd-reuse", "WD Reuse 1", &reuse_path, clock.now_ms()).unwrap();
    let _ = saved_ack(
        rt.handle(
            None,
            Some("wd-reuse"),
            None,
            None,
            memory_save_call(MemoryKind::Decision, MemoryTopic::Choice, Some("Incarnation 1 entry"), None, None),
        )
        .unwrap(),
    );
    clock.advance(100);
    let inc1_wd1 = withdrawn_ack(
        rt.handle(
            None,
            Some("wd-reuse"),
            None,
            Some("op-wd-inc"),
            BoardCall::MemoryWithdraw { handle: "M-1".to_owned() },
        )
        .unwrap(),
    );
    clock.advance(50);
    let inc1_wd2 = withdrawn_ack(
        rt.handle(
            None,
            Some("wd-reuse"),
            None,
            Some("op-wd-inc"),
            BoardCall::MemoryWithdraw { handle: "M-1".to_owned() },
        )
        .unwrap(),
    );
    assert_eq!(inc1_wd1, inc1_wd2, "same-incarnation op_id retry on MemoryWithdraw must replay cleanly");

    // Remove and recreate project with the exact same slug.
    let _ = rt.handle(None, Some("wd-reuse"), None, None, BoardCall::ProjectRemove).unwrap();
    clock.advance(500);
    let p2 = rt.board.ledger().project_add("wd-reuse", "WD Reuse 2", &reuse_path, clock.now_ms()).unwrap();
    let _ = saved_ack(
        rt.handle(
            None,
            Some("wd-reuse"),
            None,
            None,
            memory_save_call(MemoryKind::Finding, MemoryTopic::Gap, Some("Incarnation 2 entry"), None, None),
        )
        .unwrap(),
    );
    clock.advance(500);
    let inc2_wd = withdrawn_ack(
        rt.handle(
            None,
            Some("wd-reuse"),
            None,
            Some("op-wd-inc"),
            BoardCall::MemoryWithdraw { handle: "M-1".to_owned() },
        )
        .unwrap(),
    );
    assert_eq!(inc2_wd.handle, "M-1");
    assert_ne!(
        inc2_wd.withdrawn_at_ms, inc1_wd1.withdrawn_at_ms,
        "recreated project must execute fresh MemoryWithdraw instead of replaying old incarnation receipt"
    );
    let p2_m1 = rt.board.ledger().memory_get_by_seq(p2.id, 1).unwrap().unwrap();
    assert_eq!(p2_m1.withdrawn_at_ms, Some(inc2_wd.withdrawn_at_ms));
}
