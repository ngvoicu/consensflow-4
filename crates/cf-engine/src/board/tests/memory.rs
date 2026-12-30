use super::*;
use crate::board::memory::{normalize_search_text, tokenize_query, validate_memory_summary};
use cf_base::time::Clock as _;
use cf_proto::memory::{
    MemoryBasis, MemoryContribution, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic,
    MemoryVerdict, MEMORY_SUMMARY_MAX_BYTES,
};
use cf_proto::TaskOutcome;

#[test]
fn pure_rust_diacritic_case_normalizer_and_tokenizer_work_without_external_crates() {
    // Composed and decomposed diacritics fold identically.
    assert_eq!(normalize_search_text("Café  Résume\u{0301}"), "cafe resume");
    assert_eq!(normalize_search_text("Ștefan și țară în ăsta"), "stefan si tara in asta");
    assert_eq!(
        normalize_search_text("Straße / STRASSE / ÜBER / Łódź / œuvre / æon"),
        "strasse / strasse / uber / lodz / oeuvre / aeon"
    );
    assert_eq!(normalize_search_text("İstanbul ıslak ğüşöç"), "istanbul islak gusoc");
    // Non-Latin scripts preserved (lowercased where cased).
    assert_eq!(normalize_search_text("Привет Мир Ελληνικά 日本語"), "привет мир ελληνικα 日本語");

    // Tokenizer preserves hyphenated/underscored IDs & enum words and deduplicates in order.
    assert_eq!(
        tokenize_query("  T-17, M-3, model-free, not_run! Model-Free "),
        vec!["t-17", "m-3", "model-free", "not_run"]
    );
}

#[test]
fn summary_hygiene_accepts_normal_notes_and_rejects_secrets_quota_controls_without_echoing() {
    // Normal engineering and non-code plain-text notes are accepted cleanly.
    let ok_cases = [
        "The approved edition uses metric units.",
        "  Multi-line\n\twhitespace   is collapsed cleanly.  ",
        "Auth token rotation uses 15-minute expiry and Argon2 password hashing.",
        "Use Bearer auth middleware on protected API routes.",
        "Rate limiter unit tests pass for 100 req/s cap.",
        "Café résumé — Ștefan verified chapter 4 layout.",
    ];
    for note in ok_cases {
        let cleaned = validate_memory_summary(note).unwrap_or_else(|e| panic!("should accept {note:?}: {e}"));
        assert!(!cleaned.is_empty());
        assert!(!cleaned.contains('\n'));
    }

    // Exact 1,024 UTF-8 bytes accepted; 1,025 rejected (multi-byte UTF-8 boundary too).
    let exact_ascii = "a".repeat(MEMORY_SUMMARY_MAX_BYTES);
    assert_eq!(validate_memory_summary(&exact_ascii).unwrap().len(), MEMORY_SUMMARY_MAX_BYTES);
    assert!(validate_memory_summary(&"a".repeat(MEMORY_SUMMARY_MAX_BYTES + 1)).is_err());
    let exact_utf8 = "é".repeat(MEMORY_SUMMARY_MAX_BYTES / 2); // 512 * 2 = 1024 bytes
    assert_eq!(validate_memory_summary(&exact_utf8).unwrap().len(), MEMORY_SUMMARY_MAX_BYTES);
    assert!(validate_memory_summary(&format!("{exact_utf8}a")).is_err());

    // Empty-after-trim and control characters rejected.
    for bad in ["", "   \r\n\t ", "bad\u{0000}nul", "ansi\u{001b}[31mred", "bell\u{0007}char"] {
        assert!(validate_memory_summary(bad).is_err(), "expected rejection for {bad:?}");
    }

    // Secrets / credentials & provider quota/diagnostics dumps rejected WITHOUT echoing rejected text!
    let sensitive_cases = [
        ("Bearer eySecretToken998877", "eySecretToken998877"),
        ("Authorization: Bearer tok1", "tok1"),
        ("-----BEGIN RSA PRIVATE KEY----- MIIEowIBAAK", "MIIEowIBAAK"),
        ("CF4_PASS=super-secret-grant-99", "super-secret-grant-99"),
        ("CF4_MEMBER=w1-secret-env", "w1-secret-env"),
        ("sk-proj-secretKey1234567890", "secretKey1234567890"),
        ("ghp_a1b2c3d4e5f6g7h8i9j0", "a1b2c3d4e5f6g7h8i9j0"),
        ("github_pat_11ABCDEF1234567890", "11ABCDEF1234567890"),
        ("AKIAIOSFODNN7EXAMPLE", "AKIAIOSFODNN7EXAMPLE"),
        ("xoxb-123456789-secret", "123456789-secret"),
        ("xoxp-987654321-secret", "987654321-secret"),
        ("AIzaSyA1234567890abcdef", "AIzaSyA1234567890abcdef"),
        ("glpat-abcdefghij123456", "abcdefghij123456"),
        ("npm_abcdef1234567890", "npm_abcdef1234567890"),
        ("pypi-AgEIcHlwaS5vcmcsecret", "AgEIcHlwaS5vcmcsecret"),
        ("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sigValue99", "eyJhbGciOiJIUzI1NiJ9"),
        ("api_key=my_live_key_999", "my_live_key_999"),
        ("{\"secret\": \"hunter2_secret\"}", "hunter2_secret"),
        ("password: MySecretPassword!", "MySecretPassword!"),
        ("password: hunter2", "hunter2"),
        ("token: s3cr3t_val99", "s3cr3t_val99"),
        ("api_key: deadbeef01234567", "deadbeef01234567"),
        ("secret: Ab3Xy9ZpQ2", "Ab3Xy9ZpQ2"),
        ("Authorization: Basic dXNlcjpwYXNz", "dXNlcjpwYXNz"),
        ("Authorization: Token abcd1234efgh", "abcd1234efgh"),
        ("token: \"mysecretvalue\"", "mysecretvalue"),
        ("token=tok_value_42", "tok_value_42"),
        ("CF4_PASS=my_cf4_pass_99", "my_cf4_pass_99"),
        ("CF4_MEMBER=rg-secret-grant-77", "rg-secret-grant-77"),
        ("rg-12345678-90ab-cdef-1234-567890abcdef", "12345678-90ab-cdef"),
        ("leaked token s-abcdef12-3456-7890-abcd-ef1234567890 in log", "abcdef12-3456-7890"),
        ("{\"CF4_MEMBER\": \"rg-quoted-grant-11\"}", "rg-quoted-grant-11"),
        ("{\"CF4_PASS\": \"quoted-pass-22\"}", "quoted-pass-22"),
        ("DB_PASSWORD=super_db_pw_33", "super_db_pw_33"),
        ("REDIS_PASSWD=redis_pw_44", "redis_pw_44"),
        ("JWT_SECRET=jwt_signing_55", "jwt_signing_55"),
        ("GITHUB_TOKEN=gh_tok_66", "gh_tok_66"),
        ("STRIPE_API_KEY=stripe_live_77", "stripe_live_77"),
        ("APP_APIKEY=app_key_88", "app_key_88"),
        ("SIGNING_PRIVATE_KEY=priv_key_99", "priv_key_99"),
        ("AWS_SECRET_ACCESS_KEY=aws_acc_00", "aws_acc_00"),
        ("{\"DB_PASSWORD\": \"quoted_db_pw_12\"}", "quoted_db_pw_12"),
        ("https://alice:s3cr3tpass@example.com/repo", "s3cr3tpass"),
        (
            "Docs at https://docs.example.com/guide and db at postgres://admin:secondurlsecret99@db.local/app",
            "secondurlsecret99",
        ),
        ("Error: insufficient_quota on account-xyz", "account-xyz"),
        ("Got HTTP 429 Too Many Requests from provider-z", "provider-z"),
        ("quota reached; resets in about 1 h 5 min (acct-7)", "acct-7"),
        ("Account out of credit balance detail-88", "detail-88"),
        ("CF4_SOCKET=/tmp/private-cf4.sock", "private-cf4.sock"),
    ];
    for (payload, sentinel) in sensitive_cases {
        let err = validate_memory_summary(payload).expect_err(&format!("expected rejection for {payload:?}"));
        let msg = err.to_string();
        assert!(!msg.contains(sentinel), "error leaked sensitive sentinel {sentinel:?}: {msg}");
    }

    // Normal engineering prose mentioning password/token/secret/authorization MUST be accepted!
    let prose_cases = [
        "password: hashed with argon2id before persistence",
        "token: expired sessions return 401 and force re-login",
        "secret: rotated weekly via KMS without downtime",
        "password: Use Argon2id for new user accounts",
        "token: GitHub OAuth refresh flow handles clock skew",
        "token: auth_middleware validates session expiry",
        "authorization: RBAC checks run before controller handlers",
    ];
    for prose in prose_cases {
        assert!(validate_memory_summary(prose).is_ok(), "expected normal engineering prose to be accepted: {prose:?}");
    }
}

#[test]
fn t1506_b5_utf8_multibyte_separators_and_rfc3986_url_authority_passwords() {
    // Finding 2: Multibyte UTF-8 characters directly preceding `:` or `=` must NEVER panic and
    // safe prose must be accepted cleanly.
    let utf8_ok = [
        "latency ≤10ms: verified",
        "résumé=ok",
        "café: verified with ≤5ms p99",
        "{\"résumé\": \"ok\"}",
        "temp≥20°C=nominal and ratio≈1.5:1",
    ];
    for ok in utf8_ok {
        let cleaned = validate_memory_summary(ok).unwrap_or_else(|e| panic!("should accept {ok:?}: {e}"));
        assert_eq!(cleaned, ok);
    }

    // Multibyte UTF-8 adjacent to actual secrets must reject cleanly with zero panic and no echo.
    let utf8_secrets = [
        ("résumé DB_PASSWORD=secret123", "secret123"),
        ("notes ≤5ms: {\"DB_PASSWORD\": \"secret_utf8_json_456\"}", "secret_utf8_json_456"),
        ("résumé≤API_KEY=utf8_adjacent_789", "utf8_adjacent_789"),
    ];
    for (bad, canary) in utf8_secrets {
        let err = validate_memory_summary(bad).expect_err(&format!("expected rejection for {bad:?}"));
        let msg = err.to_string();
        assert!(!msg.contains(canary), "error must NOT echo secret canary {canary:?}: {msg}");
    }

    // Finding 4: URL authority credentials containing RFC 3986 `)` or `'` in passwords MUST be
    // rejected across all `://` URLs with zero echo, while safe parenthesized/quoted URLs pass.
    let url_secrets = [
        ("docs at https://docs.example.com and db postgres://alice:pa)ss@db.local/app", "pa)ss"),
        ("see https://docs.example.com and https://alice:pa'ss@db.local/app", "pa'ss"),
        ("(see postgres://alice:pa)ss@db.local)", "pa)ss"),
        ("'https://alice:pa'ss@db.local'", "pa'ss"),
        ("postgres://alice:p@ss)word@db.local/app", "p@ss)word"),
    ];
    for (bad, canary) in url_secrets {
        let err = validate_memory_summary(bad).expect_err(&format!("expected URL credential rejection for {bad:?}"));
        let msg = err.to_string();
        assert!(!msg.contains(canary), "error must NOT echo URL password canary {canary:?}: {msg}");
    }

    let safe_urls = [
        "(see https://docs.example.com/guide)",
        "Reference: (https://docs.example.com:8443/api) and 'https://example.org/docs'",
        "See https://user@example.com/path without password",
        "Path marker https://docs.example.com/a:b@c stays outside authority",
    ];
    for ok in safe_urls {
        assert!(validate_memory_summary(ok).is_ok(), "safe URL prose should be accepted: {ok:?}");
    }
}

#[test]
fn memory_permissions_counsel_archive_supersession_and_immutable_author_snapshot() {
    let l = team();
    let you = Caller::Person;
    l.board.member_add(&you, &l.project, "counsel1", MemberRole::Counsel, "pi", None, &[], "pass-c1").unwrap();
    let counsel = l.board.caller(Some("pass-c1")).unwrap();

    let f1 = l.board.task_new(&l.chief, &l.project, "Other", "Build").unwrap();
    let t1 = l.board.task_new_given(&Caller::Person, &l.project, "Task 1", "Do task 1.", "w1").unwrap();
    l.board.inbox(&l.w1, &l.project).unwrap();
    let w1_scoped = l.board.caller(Some(&format!("pass-w1/{}", t1.id))).unwrap();

    let save_finding = |caller: &Caller, task_id: Option<i64>, summary: Option<&str>, sup: Option<i64>| {
        l.board.memory_save(
            caller,
            &l.project,
            &MemorySaveInput {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Gap,
                summary,
                basis: Some(MemoryBasis::Observed),
                limitation: Some(MemoryLimitation::Sample),
                attempt: None,
                verdict: None,
                task_id,
                supersedes_seq: sup,
            },
        )
    };

    // 1. Counsel cannot save task memory.
    assert!(matches!(save_finding(&counsel, Some(t1.id), Some("Note."), None), Err(BoardError::NotAllowed(_))));

    // 2. Person and Chief may save project-wide or task-scoped; ack NEVER carries summary.
    let m1 = save_finding(&you, None, Some("Project-wide editorial rule."), None).unwrap();
    assert_eq!((m1.handle.as_str(), m1.scope, m1.source_task_id.as_deref()), ("M-1", MemoryScope::Project, None));
    let m2 = save_finding(&l.chief, None, Some("Chief project note."), None).unwrap();
    assert_eq!((m2.handle.as_str(), m2.scope), ("M-2", MemoryScope::Project));

    let m3 = save_finding(&you, Some(f1.id), Some("Task note."), None).unwrap();
    assert_eq!((m3.handle.as_str(), m3.scope, m3.source_task_id), ("M-3", MemoryScope::Task, Some(task_label(f1.id))));
    let m4 = save_finding(&l.chief, Some(t1.id), Some("Chief task note."), None).unwrap();
    assert_eq!((m4.handle.as_str(), m4.source_task_id), ("M-4", Some(task_label(t1.id))));

    // 4. Scoped taking worker defaults to its scoped task, refuses foreign/other task.
    let m5 = save_finding(&w1_scoped, None, Some("Worker scoped finding."), None).unwrap();
    assert_eq!((m5.handle.as_str(), m5.source_task_id), ("M-5", Some(task_label(t1.id))));
    assert!(save_finding(&w1_scoped, Some(f1.id), Some("Wrong task."), None).is_err());
    assert!(save_finding(&w1_scoped, Some(999_999), Some("Missing task."), None).is_err());

    // 5. Counsel CAN search active project memory.
    let counsel_res = l
        .board
        .memory_search(&counsel, &l.project, &MemorySearchQuery { query: Some("editorial"), ..Default::default() })
        .unwrap();
    assert_eq!(counsel_res.hits.len(), 1);
    assert_eq!(counsel_res.hits[0].record.handle, "M-1");
    assert_eq!(counsel_res.hits[0].record.author, "you");
    assert_eq!(counsel_res.hits[0].record.author_role, "person");

    // 6. Supersession: worker cannot supersede another author's M-1; worker CAN supersede own M-5;
    //    double-supersession of M-5 fails; Person CAN supersede any record (M-2).
    assert!(save_finding(&w1_scoped, None, Some("Override person."), Some(1)).is_err());
    let m6 = save_finding(&w1_scoped, None, Some("Updated worker finding."), Some(5)).unwrap();
    assert_eq!((m6.handle.as_str(), m6.supersedes.as_deref()), ("M-6", Some("M-5")));
    assert!(save_finding(&w1_scoped, None, Some("Second supersede."), Some(5)).is_err());
    let m7 = save_finding(&you, None, Some("Person supersedes chief."), Some(2)).unwrap();
    assert_eq!((m7.handle.as_str(), m7.supersedes.as_deref()), ("M-7", Some("M-2")));

    // 7. Immutable historical author snapshot: renaming `w1` does NOT relabel M-5 / M-6!
    l.board
        .member_change_runs_named(
            &you,
            &l.project,
            "w1",
            Some("w1-renamed"),
            &Runs { harness: "pi", model: None, effort: None, model_name: None, args: &[] },
        )
        .unwrap();
    let after_rename = l
        .board
        .memory_search(&you, &l.project, &MemorySearchQuery { handle_seq: Some(6), ..Default::default() })
        .unwrap();
    assert_eq!(after_rename.hits.len(), 1);
    assert_eq!(after_rename.hits[0].record.author, "w1");
    assert_eq!(after_rename.hits[0].record.author_role, "worker");

    // 8. Archived project: refuses ALL saves (even Person) and ALL agent searches; allows Person search.
    let archived = l.board.project_archive(&you, &l.project).unwrap();
    assert!(archived.archived);
    assert!(l
        .board
        .memory_save(
            &you,
            &archived,
            &MemorySaveInput {
                kind: MemoryKind::Decision,
                topic: MemoryTopic::Choice,
                summary: Some("Should fail."),
                basis: None,
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: None,
                supersedes_seq: None,
            },
        )
        .is_err());
    assert!(matches!(
        l.board.memory_search(&counsel, &archived, &MemorySearchQuery::default()),
        Err(BoardError::NotAllowed(_))
    ));
    assert!(matches!(
        l.board.memory_search(&l.chief, &archived, &MemorySearchQuery::default()),
        Err(BoardError::NotAllowed(_))
    ));
    let person_archived = l.board.memory_search(&you, &archived, &MemorySearchQuery::default()).unwrap();
    assert!(!person_archived.hits.is_empty());
}

#[test]
fn counsel_and_coordinator_save_project_memory_searchable_by_workers_and_attached_only_by_link() {
    let t = demo();
    let (board, project) = (&t.board, &t.project);
    let task = given(&t);
    board.inbox(&t.worker, project).unwrap();
    let input = MemorySaveInput {
        kind: MemoryKind::Decision,
        topic: MemoryTopic::Choice,
        summary: Some("Shared guidance"),
        basis: None,
        limitation: None,
        attempt: None,
        verdict: None,
        task_id: None,
        supersedes_seq: None,
    };
    let authors = [("advice", false), ("lead", true)].map(|(name, coordinator)| {
        let seat = MemberSpec { is_consensus_coordinator: coordinator, ..spec(name, MemberRole::Counsel) };
        board.member_hire(&Caller::Person, project, &seat, None, name, None).unwrap();
        let caller = board.caller(Some(name)).unwrap();
        let member = member_of(&caller);
        assert!(member.role.is_counsel());
        assert_eq!(member.is_consensus_coordinator, coordinator);
        for invalid in [
            MemorySaveInput { task_id: Some(task.id), ..input },
            MemorySaveInput { kind: MemoryKind::Verification, verdict: Some(MemoryVerdict::Pass), ..input },
        ] {
            assert!(matches!(board.memory_save(&caller, project, &invalid), Err(BoardError::NotAllowed(_))));
        }
        let ack = board.memory_save(&caller, project, &input).unwrap();
        assert_eq!((ack.scope, ack.source_task_id), (MemoryScope::Project, None));
        let seq = cf_proto::parse_memory_label(&ack.handle).unwrap();
        let row = board.ledger().memory_get_by_seq(project.id, seq).unwrap().unwrap();
        assert_eq!((row.author_id, row.author_role.as_str()), (Some(member.id), "counsel"));
        (caller, seq)
    });
    let query = MemorySearchQuery { query: Some("guidance"), ..Default::default() };
    let hits = board.memory_search(&t.worker, project, &query).unwrap().hits;
    assert_eq!(hits.len(), 2);
    let context = || board.task_spec_context(project, task.id, text::Channel::Mcp).unwrap();
    assert_eq!(context(), None);
    let guide = NativeSpecCreateInput {
        slug: "guide",
        title: "Guide",
        priority: cf_proto::NativeSpecPriority::Medium,
        objective: "",
        body_md: "",
        milestones: &[],
        criteria: &[],
    };
    board.native_spec_create(&t.chief, project, &guide).unwrap();
    board.native_spec_link_task(&t.chief, project, guide.slug, task.id).unwrap();
    assert!(!context().unwrap().contains("Shared guidance"));
    for (author, seq) in &authors {
        assert!(board.native_spec_link_memory(author, project, guide.slug, *seq).is_err());
        board.native_spec_link_memory(&t.chief, project, guide.slug, *seq).unwrap();
    }
    assert_eq!(context().unwrap().matches("Shared guidance").count(), 2);
    let other = NativeSpecCreateInput { slug: "checklist", ..guide };
    board.native_spec_create(&t.chief, project, &other).unwrap();
    for (author, seq) in &authors {
        board.native_spec_link_memory(&t.chief, project, other.slug, *seq).unwrap();
        let revised =
            board.memory_save(author, project, &MemorySaveInput { supersedes_seq: Some(*seq), ..input }).unwrap();
        assert_eq!(revised.detached_specs, ["checklist", "guide"]);
        let new_seq = cf_proto::parse_memory_label(&revised.handle).unwrap();
        // Only the explicit new link needs attention on withdrawal.
        board.native_spec_link_memory(&t.chief, project, other.slug, new_seq).unwrap();
        let withdrawn = board.memory_withdraw(author, project, new_seq).unwrap();
        assert_eq!(withdrawn.detached_specs, ["checklist"]);
    }
    assert!(!context().unwrap().contains("Shared guidance"));
    board.ledger().task_set_blind(task.id, true).unwrap();
    assert_eq!(context(), None);
    assert!(board.memory_search(&t.worker, project, &query).is_err());
}

#[test]
fn plain_finish_reports_standalone_task_memory_only_to_the_owner() {
    let t = team();
    let task = t.board.task_new_given(&Caller::Person, &t.project, "Build", "Build it.", "w1").unwrap();
    t.board.inbox(&t.w1, &t.project).unwrap();
    let worker = t.board.caller(Some(&format!("pass-w1/{}", task.id))).unwrap();
    let input = MemorySaveInput {
        kind: MemoryKind::Finding,
        topic: MemoryTopic::Change,
        summary: Some("Build detail"),
        basis: None,
        limitation: None,
        attempt: None,
        verdict: None,
        task_id: Some(task.id),
        supersedes_seq: None,
    };
    t.board.memory_save(&worker, &t.project, &input).unwrap();
    let done = t.board.task_finish(&worker, None, "Built.").unwrap();
    assert_eq!(done.result.as_deref(), Some("Built."));
    let notice =
        t.board.inbox(&t.chief, &t.project).unwrap().into_iter().find(|m| m.kind == MessageKind::Result).unwrap();
    assert_eq!(notice.body, format!("T-{} is done: Built.\nSaved memory: M-1", task.id));
}

#[test]
fn atomic_task_finish_memory_contributions_validate_before_mutating() {
    let l = team();
    let t1 = l.board.task_new_given(&Caller::Person, &l.project, "Verify auth", "Run auth suite.", "w1").unwrap();
    l.board.inbox(&l.w1, &l.project).unwrap();
    let w1_scoped = l.board.caller(Some(&format!("pass-w1/{}", t1.id))).unwrap();

    // Invalid memory (secret in summary) aborts `task_finish` with ZERO task state change!
    let bad_mem = MemoryContribution {
        kind: MemoryKind::Verification,
        topic: MemoryTopic::Test,
        summary: Some("Passed with sk-live1234567890".to_owned()),
        basis: Some(MemoryBasis::Observed),
        limitation: Some(MemoryLimitation::Sample),
        attempt: None,
        verdict: Some(MemoryVerdict::Pass),
        supersedes: None,
    };
    assert!(l
        .board
        .task_finish_with_memory(&w1_scoped, None, "Suite ran.", Some(TaskOutcome::Success), Some(&bad_mem))
        .is_err());
    let still_working = l.board.reread(t1.id).unwrap();
    assert_eq!(still_working.state, TaskState::Working);
    assert!(still_working.result.is_none());
    assert!(l.board.ledger().memory_list_project(l.project.id).unwrap().is_empty());

    // Valid memory (Success execution outcome + Fail verification verdict kept strictly separate!).
    let good_mem = MemoryContribution {
        kind: MemoryKind::Verification,
        topic: MemoryTopic::Test,
        summary: Some("Auth regression caught token expiry bug.".to_owned()),
        basis: Some(MemoryBasis::Observed),
        limitation: Some(MemoryLimitation::Sample),
        attempt: None,
        verdict: Some(MemoryVerdict::Fail),
        supersedes: None,
    };
    let done = l
        .board
        .task_finish_with_memory(
            &w1_scoped,
            None,
            "Reproduced expiry failure.",
            Some(TaskOutcome::Success),
            Some(&good_mem),
        )
        .unwrap();
    assert_eq!(done.state, TaskState::Done);
    assert_eq!(done.outcome, Some(TaskOutcome::Success));
    let rows = l.board.ledger().memory_list_project(l.project.id).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].origin, MemoryOrigin::Finish);
    assert_eq!(rows[0].task_outcome, Some(TaskOutcome::Success));
    assert_eq!(rows[0].verdict, Some(MemoryVerdict::Fail));
    assert_eq!(rows[0].basis, MemoryBasis::Observed);
    assert_eq!(rows[0].source_task_id, Some(t1.id));
    assert_eq!(done.result.as_deref(), Some("Reproduced expiry failure."));
    let notice =
        l.board.inbox(&l.chief, &l.project).unwrap().into_iter().find(|m| m.kind == MessageKind::Result).unwrap();
    assert_eq!(notice.body, format!("T-{} is done: Reproduced expiry failure.\nSaved memory: M-1", t1.id));

    l.board.accepted(t1.id).unwrap();
    assert_eq!(l.board.ledger().memory_list_project(l.project.id).unwrap().len(), 1);
}

#[test]
fn memory_search_same_folder_isolation_diacritic_partial_ranking_and_history_filter() {
    let clock = Arc::new(ManualClock::at(10_000));
    let board = Board::new(Ledger::in_memory().unwrap(), clock.clone());
    let you = Caller::Person;
    // Two distinct boards sharing the EXACT same folder `/work/shared`.
    let a = started(&board, "/work/shared", Some("Board A"), "pass-a-chief");
    let b = started(&board, "/work/shared", Some("Board B"), "pass-b-chief");
    let a_chief = board.caller(Some("pass-a-chief")).unwrap();
    let b_chief = board.caller(Some("pass-b-chief")).unwrap();
    let a_t1 = board.task_new(&a_chief, &a, "Task A1", "Work A1").unwrap();
    let a_t_cancel = board.task_new(&a_chief, &a, "Cancelled A", "Dropped").unwrap();
    let b_t1 = board.task_new(&b_chief, &b, "Task B1", "Work B1").unwrap();

    let add = |proj: &Project, caller: &Caller, task_id: Option<i64>, summary: &str, sup: Option<i64>| {
        clock.advance(10);
        board
            .memory_save(
                caller,
                proj,
                &MemorySaveInput {
                    kind: MemoryKind::Finding,
                    topic: MemoryTopic::Change,
                    summary: Some(summary),
                    basis: Some(MemoryBasis::Observed),
                    limitation: Some(MemoryLimitation::NoneStated),
                    attempt: None,
                    verdict: None,
                    task_id,
                    supersedes_seq: sup,
                },
            )
            .unwrap()
    };

    // Seed project A with:
    // M-1: partial match (1/3 terms: "metric")
    add(&a, &you, None, "Standard metric conversion checked.", None);
    // M-2: partial match (2/3 terms: "metric", "units")
    add(&a, &you, Some(a_t1.id), "Metric units apply to chapter one.", None);
    // M-3: all-term split match (3/3 terms: "cafe", "metric", "units", with diacritics)
    add(&a, &you, None, "Units for café tables use metric scale.", None);
    // M-4: full normalized phrase match ("cafe metric units", with diacritics & case)
    add(&a, &you, None, "Adopted CAFÉ METRIC UNITS across the whole guide.", None);
    // M-5: superseded entry (excluded by default, shown with history: true)
    let m5 = add(&a, &you, None, "Superseded cafe metric units draft.", None);
    assert_eq!(m5.handle, "M-5");
    add(&a, &you, None, "Replacement note without query terms.", Some(5));
    // M-7: cancelled source task entry (excluded by default, shown with history: true)
    add(&a, &you, Some(a_t_cancel.id), "Cancelled cafe metric units note.", None);
    board.task_cancel(&a_chief, &a, a_t_cancel.id, Some("not needed")).unwrap();

    let query = MemorySearchQuery { query: Some("cafe metric units"), ..Default::default() };
    let before = board.memory_search(&a_chief, &a, &query).unwrap();
    let handles_before: Vec<&str> = before.hits.iter().map(|h| h.record.handle.as_str()).collect();
    // Exact ranking: M-4 (phrase) > M-3 (all-term split) > M-2 (2/3 partial) > M-1 (1/3 partial).
    // Superseded M-5 and cancelled M-7 excluded by default.
    assert_eq!(handles_before, vec!["M-4", "M-3", "M-2", "M-1"]);
    assert_eq!(before.hits[0].matched_terms, vec!["cafe", "metric", "units"]);
    assert_eq!(before.hits[1].matched_terms, vec!["cafe", "metric", "units"]);
    assert_eq!(before.hits[2].matched_terms, vec!["metric", "units"]);
    assert_eq!(before.hits[3].matched_terms, vec!["metric"]);

    // Inject 30 highly relevant notes into project B (same folder!) — project A's results,
    // order, counts, and matched_terms MUST stay 100% identical!
    for i in 0..30 {
        add(&b, &b_chief, Some(b_t1.id), &format!("Cafe metric units copy #{i} in board B."), None);
    }
    let after = board.memory_search(&a_chief, &a, &query).unwrap();
    assert_eq!(after, before, "adding notes to same-folder project B must never affect project A");
    assert_eq!(board.ledger().task_memory_seqs(a.id, a_t1.id).unwrap(), [2]);
    assert!(board.ledger().task_memory_seqs(a.id, a_t_cancel.id).unwrap().is_empty());
    assert!(board.ledger().task_memory_seqs(a.id, b_t1.id).unwrap().is_empty());

    // Foreign task_id filter in project A yields empty result (no cross-project leak).
    let foreign =
        board.memory_search(&a_chief, &a, &MemorySearchQuery { task_id: Some(b_t1.id), ..Default::default() }).unwrap();
    assert!(foreign.hits.is_empty() && foreign.total_matched == 0);

    // `history: true` includes superseded M-5 and cancelled M-7.
    let with_history = board
        .memory_search(
            &a_chief,
            &a,
            &MemorySearchQuery {
                query: Some("cafe metric units"),
                history: true,
                limit: Some(10),
                ..Default::default()
            },
        )
        .unwrap();
    let hist_handles: Vec<&str> = with_history.hits.iter().map(|h| h.record.handle.as_str()).collect();
    assert!(hist_handles.contains(&"M-5"));
    assert!(hist_handles.contains(&"M-7"));
    let m7_hit = with_history.hits.iter().find(|h| h.record.handle == "M-7").unwrap();
    assert!(m7_hit.record.source_cancelled);
    let m5_hit = with_history.hits.iter().find(|h| h.record.handle == "M-5").unwrap();
    assert_eq!(m5_hit.record.superseded_by.as_deref(), Some("M-6"));

    // Limit defaults to 5 and hard-caps at 20.
    let b_default = board.memory_search(&b_chief, &b, &MemorySearchQuery::default()).unwrap();
    assert_eq!(b_default.hits.len(), 5);
    assert_eq!(b_default.total_matched, 30);
    assert!(b_default.truncated);
    let b_capped =
        board.memory_search(&b_chief, &b, &MemorySearchQuery { limit: Some(99), ..Default::default() }).unwrap();
    assert_eq!(b_capped.hits.len(), 20);
    assert_eq!(b_capped.total_matched, 30);
    assert!(b_capped.truncated);
}

#[test]
fn non_blocking_checks_and_persisted_blind_isolation_across_dispatch_and_reassignment() {
    let clock = Arc::new(ManualClock::at(1_000));
    let board = Board::new(Ledger::in_memory().unwrap(), clock);
    let you = Caller::Person;
    let project = started(&board, "/work/blind-demo", Some("Main"), "pass-chief");
    let other = started(&board, "/work/other", Some("Other"), "pass-other-chief");
    board
        .member_add_tiered(&you, &project, "w1", MemberRole::Worker, Some(Tier::Standard), "pi", None, &[], "pass-w1")
        .unwrap();
    board
        .member_add_tiered(&you, &project, "r1", MemberRole::Reviewer, Some(Tier::Complex), "pi", None, &[], "pass-r1")
        .unwrap();
    board
        .member_add_tiered(&you, &project, "r2", MemberRole::Reviewer, Some(Tier::Complex), "pi", None, &[], "pass-r2")
        .unwrap();
    let chief = board.caller(Some("pass-chief")).unwrap();
    let other_chief = board.caller(Some("pass-other-chief")).unwrap();

    // Unfinished target task t_work, plus foreign task in `other`.
    let t_work = board.task_new_given(&Caller::Person, &project, "Implement parser", "Build parser.", "w1").unwrap();
    assert_eq!(t_work.blind, Some(false));
    let t_foreign = board.task_new(&other_chief, &other, "Foreign", "Other board.").unwrap();

    // 1. Non-blocking `--checks`: unfinished target does NOT block dispatch; max 8 enforced;
    //    foreign & self-reference rejected; edit replaces & clears without touching dependencies.
    let mut nine_targets = Vec::new();
    for i in 0..9 {
        nine_targets.push(board.task_new(&chief, &project, &format!("Target {i}"), "b").unwrap().id);
    }
    assert!(board
        .task_new_with_options(
            &chief,
            &project,
            "Too many checks",
            "b",
            TaskNewOptions { checks: &nine_targets, ..Default::default() },
        )
        .is_err());
    assert!(board
        .task_new_with_options(
            &chief,
            &project,
            "Foreign check",
            "b",
            TaskNewOptions { checks: &[t_foreign.id], ..Default::default() },
        )
        .is_err());

    let backlog = board
        .task_new_with_options(
            &chief,
            &project,
            "Backlog checker",
            "Neutral criteria.",
            TaskNewOptions { checks: &[t_work.id, t_work.id, nine_targets[0]], ..Default::default() },
        )
        .unwrap();
    assert_eq!(board.ledger().task_checks_of(backlog.id).unwrap(), vec![t_work.id, nine_targets[0]]);
    // Self-check refused on edit; replacing and clearing checks works without touching needs.
    assert!(board.task_edit_with_checks(&chief, &project, backlog.id, None, None, Some(&[backlog.id])).is_err());
    board.task_edit_with_checks(&chief, &project, backlog.id, None, None, Some(&[t_work.id])).unwrap();
    assert_eq!(board.ledger().task_checks_of(backlog.id).unwrap(), vec![t_work.id]);
    board.task_edit_with_checks(&chief, &project, backlog.id, None, None, Some(&[])).unwrap();
    assert!(board.ledger().task_checks_of(backlog.id).unwrap().is_empty());

    // 2. Blind task creation constraints:
    //    - Rejects `--after`
    assert!(board
        .task_new_after_with_options(
            &chief,
            &project,
            "Bad blind after",
            "b",
            t_work.id,
            None,
            TaskNewOptions { blind: true, ..Default::default() },
        )
        .is_err());
    //    - Rejects standing route or named assignee
    assert!(board
        .task_new_routed_with_options(
            &chief,
            &project,
            "Bad blind chief route",
            "b",
            MemberRole::Chief,
            None,
            TaskNewOptions { blind: true, ..Default::default() },
        )
        .is_err());
    assert!(board
        .task_new_given_with_options(
            &Caller::Person,
            &project,
            "Bad blind chief named",
            "b",
            "chief",
            None,
            TaskNewOptions { blind: true, ..Default::default() },
        )
        .is_err());
    //    - Rejects `task_assign` moving a blind backlog task to the Chief
    let blind_backlog = board
        .task_new_with_options(
            &chief,
            &project,
            "Blind backlog",
            "Check neutral criteria.",
            TaskNewOptions { blind: true, ..Default::default() },
        )
        .unwrap();
    assert_eq!(blind_backlog.blind, Some(true));
    assert!(board.may_assign(&Caller::Person, &project, blind_backlog.id, "chief").is_err());

    // 3. Blind task with non-blocking `--checks` on UNFINISHED `t_work` dispatches immediately!
    let blind = board
        .task_new_given_with_options(
            &Caller::Person,
            &project,
            "Independent review",
            "Verify parser edge cases against spec.",
            "r1",
            None,
            TaskNewOptions { checks: &[t_work.id], blind: true, ..Default::default() },
        )
        .unwrap();
    assert_eq!(blind.state, TaskState::Queued, "non-blocking checks must NEVER block dispatch");
    assert_eq!(blind.blind, Some(true));
    assert_eq!(board.ledger().task_checks_of(blind.id).unwrap(), vec![t_work.id]);

    // Seed a project memory entry with a secret-like sentinel word.
    board
        .memory_save(
            &chief,
            &project,
            &MemorySaveInput {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Risk,
                summary: Some("PRIOR_VERDICT_SENTINEL found during dev."),
                basis: None,
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: Some(t_work.id),
                supersedes_seq: None,
            },
        )
        .unwrap();

    let expected_neutral = text::task_body(&task_label(blind.id), &blind.title, &blind.brief);
    let r1_scoped = board.caller(Some(&format!("pass-r1/{}", blind.id))).unwrap();
    let r1_msgs = board.inbox(&r1_scoped, &project).unwrap();
    assert_eq!(r1_msgs.len(), 1);
    assert_eq!(r1_msgs[0].body, expected_neutral, "blind dispatch must emit ONLY the neutral brief");

    // Blind caller checks: is_blind_caller == true, memory_reads_blocked == true, memory_search denied.
    assert!(board.is_blind_caller(&r1_scoped).unwrap());
    assert!(board.memory_reads_blocked(&r1_scoped).unwrap());
    assert!(matches!(
        board.memory_search(
            &r1_scoped,
            &project,
            &MemorySearchQuery { query: Some("PRIOR_VERDICT_SENTINEL"), ..Default::default() }
        ),
        Err(BoardError::NotAllowed(_))
    ));

    // Blind caller CAN save fresh non-superseding memory on its own blind task (`M-2`),
    // and gets uniform oracle-free `NotAllowed` on superseding OR withdrawing ANY handle —
    // including `M-1` (chief's), its own `M-2`, and nonexistent `M-99999` (`m-5044` rule #6)!
    let own_mem = board
        .memory_save(
            &r1_scoped,
            &project,
            &MemorySaveInput {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Gap,
                summary: Some("Own blind observation."),
                basis: Some(MemoryBasis::Observed),
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: None,
                supersedes_seq: None,
            },
        )
        .unwrap();
    assert_eq!(own_mem.handle, "M-blind");
    let chief_found = board
        .memory_search(
            &chief,
            &project,
            &MemorySearchQuery { query: Some("Own blind observation"), ..Default::default() },
        )
        .unwrap();
    assert_eq!(chief_found.hits.len(), 1);
    assert_eq!(chief_found.hits[0].record.handle, "M-2");

    let mut blind_maint_msgs = Vec::new();
    for seq in [1, 2, 99_999] {
        let sup_err = board
            .memory_save(
                &r1_scoped,
                &project,
                &MemorySaveInput {
                    kind: MemoryKind::Finding,
                    topic: MemoryTopic::Gap,
                    summary: Some("Probe supersede."),
                    basis: Some(MemoryBasis::Observed),
                    limitation: None,
                    attempt: None,
                    verdict: None,
                    task_id: None,
                    supersedes_seq: Some(seq),
                },
            )
            .unwrap_err();
        let BoardError::NotAllowed(sup_msg) = sup_err else {
            panic!("expected NotAllowed for blind supersede M-{seq}, got {sup_err:?}");
        };
        blind_maint_msgs.push(sup_msg);

        let wd_err = board.memory_withdraw(&r1_scoped, &project, seq).unwrap_err();
        let BoardError::NotAllowed(wd_msg) = wd_err else {
            panic!("expected NotAllowed for blind withdraw M-{seq}, got {wd_err:?}");
        };
        blind_maint_msgs.push(wd_msg);
    }
    assert!(
        blind_maint_msgs.windows(2).all(|w| w[0] == w[1]),
        "blind supersede/withdraw errors must be identical (zero oracle): {blind_maint_msgs:?}"
    );
    let m2_row = board.ledger().memory_get_by_seq(project.id, 2).unwrap().unwrap();
    assert!(m2_row.superseded_by_seq.is_none() && m2_row.withdrawn_at_ms.is_none());

    // Blind projections: own task strips checks/result/outcome/refusal; other task is refused!
    let own_view = board.task_view_for_caller(&r1_scoped, &project, &board.reread(blind.id).unwrap()).unwrap();
    assert!(own_view.blind);
    assert!(own_view.checks.is_empty());
    assert!(own_view.result.is_none());
    assert!(matches!(board.task_view_for_caller(&r1_scoped, &project, &t_work), Err(BoardError::NotAllowed(_))));
    let blind_board = board.blind_board_view(&project, &r1_scoped, &board.reread(blind.id).unwrap()).unwrap();
    assert_eq!(blind_board.tasks.len(), 1);
    assert_eq!(blind_board.tasks[0].id, task_label(blind.id));
    assert!(blind_board.members.is_empty());
    assert_eq!(blind_board.change, 0, "blind_board_view must neutralize host-wide change counter");

    // Coordinator DOES see `checks` on `task_view_for_caller`.
    let chief_view = board.task_view_for_caller(&chief, &project, &board.reread(blind.id).unwrap()).unwrap();
    assert_eq!(chief_view.checks, vec![task_label(t_work.id)]);
    assert!(chief_view.blind);

    // 4. Failover to backup BEFORE finish: `given_body`, `moved_brief`, and `standing_task` MUST
    //    emit ONLY the neutral brief (NEVER prior worker questions/answers or move text!), and
    //    after finish `rework` on a blind task is explicitly REFUSED (`audit-oe-01-02.md` §B.6).
    let q = board.ask(&r1_scoped, None, "PRIOR_WORKER_QUESTION_SENTINEL?").unwrap();
    board.answer(&chief, &project, q.id, "PRIOR_ANSWER_SENTINEL").unwrap();
    board.inbox(&r1_scoped, &project).unwrap();

    // `given_body` and `standing_task` on blind task omit prior Q&A.
    let blind_live = board.reread(blind.id).unwrap();
    let gb = board.given_body(&blind_live).unwrap();
    assert_eq!(gb, expected_neutral, "given_body on blind task must emit ONLY neutral brief");
    let st = board.standing_task(member_of(&r1_scoped), &[], text::Channel::Cli).unwrap().unwrap();
    assert!(st.contains("Verify parser edge cases against spec."));
    assert!(!st.contains("PRIOR_WORKER_QUESTION_SENTINEL"), "standing_task leaked question: {st}");
    assert!(!st.contains("PRIOR_ANSWER_SENTINEL"), "standing_task leaked answer: {st}");

    // A confirmed handoff must carry only the neutral blind brief.
    let moved_to = board.ledger().member_by_name(project.id, "r2").unwrap().unwrap();
    let run = blocks::run_of(&board, member_of(&r1_scoped).id, blind.id, "review");
    let stage = blocks::held_and_staged(&board, &run, moved_to.id, Party::Person);
    board.move_held_task(&you, &project, &run, moved_to.id, stage, None).unwrap();
    let moved_msgs = board.ledger().unread_for_member(moved_to.id).unwrap();
    assert_eq!(moved_msgs.len(), 1);
    assert_eq!(moved_msgs[0].body, expected_neutral, "moved_brief on blind task must emit ONLY neutral brief");

    // Once finished, `rework` on a blind task MUST be refused (open a separate informed task instead).
    let recipient = board.caller(Some(&format!("{}/{}", moved_to.pass, blind.id))).unwrap();
    let inbox_first = board.inbox(&recipient, &project).unwrap();
    assert_eq!(inbox_first.len(), 1);
    assert_eq!(inbox_first[0].body, expected_neutral);
    board.task_finish(&recipient, None, "PRIOR_REPORT_SENTINEL").unwrap();
    let rework_err = board.rework(&chief, &project, blind.id, "PRIOR_REWORK_NOTE_SENTINEL").unwrap_err();
    assert!(
        matches!(&rework_err, BoardError::Refused(why) if why.contains("blind task") && why.contains("separate informed task")),
        "rework on blind task must be refused cleanly: {rework_err:?}"
    );

    // Unclassified pre-upgrade task (`blind == None`) ALSO blocks `memory_reads_blocked` & `memory_search`!
    board.ledger().task_set_state(t_work.id, TaskState::Working, 2_000).unwrap();
    let w1_scoped = board.caller(Some(&format!("pass-w1/{}", t_work.id))).unwrap();
    // Informed task (`blind == Some(false)`) CAN search memory.
    assert!(!board.memory_reads_blocked(&w1_scoped).unwrap());
    assert!(board.memory_search(&w1_scoped, &project, &MemorySearchQuery::default()).is_ok());
    // Simulating an unclassified pre-upgrade row (`blind = NULL`): `is_blind_caller` is false,
    // `memory_reads_blocked` is true, and `memory_search` is rejected!
    board.ledger().task_clear_blind_for_test(t_work.id).unwrap();
    assert_eq!(board.ledger().task(t_work.id).unwrap().unwrap().blind, None);
    assert!(!board.is_blind_caller(&w1_scoped).unwrap());
    assert!(board.memory_reads_blocked(&w1_scoped).unwrap());
    assert!(matches!(
        board.memory_search(&w1_scoped, &project, &MemorySearchQuery::default()),
        Err(BoardError::NotAllowed(_))
    ));
}

#[test]
fn blind_caller_stays_fail_closed_during_terminal_teardown_after_done_finished_and_cancelled() {
    let l = team();
    let (board, project, chief) = (&l.board, &l.project, &l.chief);
    let you = Caller::Person;
    board
        .member_add_runs(
            &you,
            project,
            "r1",
            MemberRole::Reviewer,
            Some(Tier::Standard),
            &Runs { harness: "pi", model: None, effort: None, model_name: None, args: &[] },
            "pass-r1",
        )
        .unwrap();
    let other = board.task_new_given(&Caller::Person, project, "Other", "Other brief.", "w1").unwrap();
    let blind = board
        .task_new_given_with_options(
            &Caller::Person,
            project,
            "Blind review",
            "Neutral criteria.",
            "r1",
            None,
            TaskNewOptions { blind: true, ..Default::default() },
        )
        .unwrap();
    let r1_scoped = board.caller(Some(&format!("pass-r1/{}", blind.id))).unwrap();
    board.inbox(&r1_scoped, project).unwrap();

    // Finish the blind task (`Done`): scoped terminal MUST STILL be treated as blind!
    board.task_finish(&r1_scoped, None, "Finished blind review.").unwrap();
    assert_eq!(board.reread(blind.id).unwrap().state, TaskState::Done);
    assert_eq!(board.blind_caller_task(&r1_scoped).unwrap().map(|t| t.id), Some(blind.id));
    assert!(board.is_blind_caller(&r1_scoped).unwrap());
    assert!(matches!(board.task_view_for_caller(&r1_scoped, project, &other), Err(BoardError::NotAllowed(_))));
    assert!(matches!(
        board.memory_search(&r1_scoped, project, &MemorySearchQuery::default()),
        Err(BoardError::NotAllowed(_))
    ));

    // Accept the blind task (`Finished`): scoped terminal MUST STILL be treated as blind!
    board.accepted(blind.id).unwrap();
    assert_eq!(board.reread(blind.id).unwrap().state, TaskState::Finished);
    assert_eq!(board.blind_caller_task(&r1_scoped).unwrap().map(|t| t.id), Some(blind.id));
    assert!(matches!(board.task_view_for_caller(&r1_scoped, project, &other), Err(BoardError::NotAllowed(_))));

    // Cancel a second blind task (`Cancelled`): scoped terminal MUST STILL be treated as blind!
    let blind2 = board
        .task_new_given_with_options(
            &Caller::Person,
            project,
            "Blind review 2",
            "Neutral criteria 2.",
            "r1",
            None,
            TaskNewOptions { blind: true, ..Default::default() },
        )
        .unwrap();
    let r1_scoped2 = board.caller(Some(&format!("pass-r1/{}", blind2.id))).unwrap();
    board.task_cancel(chief, project, blind2.id, Some("Cancelled")).unwrap();
    assert_eq!(board.reread(blind2.id).unwrap().state, TaskState::Cancelled);
    assert_eq!(board.blind_caller_task(&r1_scoped2).unwrap().map(|t| t.id), Some(blind2.id));
    assert!(matches!(board.task_view_for_caller(&r1_scoped2, project, &other), Err(BoardError::NotAllowed(_))));
}

#[test]
fn t1500_b3_blind_exhausted_reassignment_never_folds_notes_and_rework_refused() {
    let l = team();
    let (board, project, chief) = (&l.board, &l.project, &l.chief);

    let neutral_brief = "Audit module X strictly from code.";
    let blind = board
        .task_new_given_with_options(
            &Caller::Person,
            project,
            "Blind audit",
            neutral_brief,
            "w1",
            None,
            TaskNewOptions { blind: true, ..Default::default() },
        )
        .unwrap();
    // Add an unread follow-up note addressed to the previous holder (`w1`) on the blind task
    // before `w1` reads it, mark delivery exhausted, and reassign via `move_exhausted_task` to `w2`.
    board.say_about(chief, project, "w1", "SECRET_PRIOR_HOLDER_FOLLOWUP_DO_NOT_FOLD", Some(blind.id)).unwrap();
    assert!(board
        .tell_of(
            member_of(&l.w1).id,
            Some(blind.id),
            &Trouble::NotReached { why: "notified, but no turn started", gave_up: GaveUp::Stuck },
        )
        .unwrap());
    let moved = board
        .move_exhausted_task(
            &Caller::Person,
            project,
            blind.id,
            "w2",
            ExhaustedDispatch::Telling(GaveUp::Stuck),
            ExhaustedStage::None,
        )
        .unwrap();
    assert_eq!(moved.brief, neutral_brief, "exhausted blind move must NOT fold follow-up notes into task.brief");
    assert!(!moved.brief.contains("SECRET_PRIOR_HOLDER_FOLLOWUP_DO_NOT_FOLD"));

    let w2_scoped = board.caller(Some(&format!("pass-w2/{}", blind.id))).unwrap();
    let expected = text::task_body(&task_label(blind.id), "Blind audit", neutral_brief);
    let first_inbox = board.inbox(&w2_scoped, project).unwrap();
    assert_eq!(first_inbox.len(), 1);
    assert_eq!(first_inbox[0].body, expected);
    assert!(!first_inbox[0].body.contains("SECRET_PRIOR_HOLDER_FOLLOWUP_DO_NOT_FOLD"));

    // Repeated inbox & standing_task MUST also stay strictly neutral.
    let second_inbox = board.inbox(&w2_scoped, project).unwrap();
    assert!(second_inbox.is_empty());
    let standing = board.standing_task(member_of(&w2_scoped), &[], text::Channel::Cli).unwrap().unwrap();
    assert!(standing.contains(neutral_brief));
    assert!(!standing.contains("SECRET_PRIOR_HOLDER_FOLLOWUP_DO_NOT_FOLD"));

    // Finishing and attempting `rework` on the blind task MUST be refused.
    board.task_finish(&w2_scoped, None, "Done blind audit.").unwrap();
    let err = board.rework(chief, project, blind.id, "Fix based on prior conclusions").unwrap_err();
    assert!(
        matches!(&err, BoardError::Refused(why) if why.contains("blind task") && why.contains("separate informed task")),
        "expected blind rework refusal, got {err:?}"
    );
}

#[test]
fn t1500_b8_hidden_checks_never_influence_worker_or_counsel_memory_search_ranking() {
    let l = team();
    let (board, project, chief) = (&l.board, &l.project, &l.chief);
    let you = Caller::Person;
    board.member_add(&you, project, "counsel1", MemberRole::Counsel, "pi", None, &[], "pass-c1").unwrap();
    let counsel = board.caller(Some("pass-c1")).unwrap();

    // Two tasks with identical lexical match; M-2 is newer than M-1.
    let t_a = board.task_new_given(&Caller::Person, project, "Task A", "A", "w1").unwrap();
    board.inbox(&l.w1, project).unwrap();
    board.task_finish(&board.caller(Some(&format!("pass-w1/{}", t_a.id))).unwrap(), None, "A done").unwrap();
    board.accepted(t_a.id).unwrap();

    let t_b = board.task_new_given(&Caller::Person, project, "Task B", "B", "w1").unwrap();
    board.inbox(&l.w1, project).unwrap();
    board.task_finish(&board.caller(Some(&format!("pass-w1/{}", t_b.id))).unwrap(), None, "B done").unwrap();
    board.accepted(t_b.id).unwrap();

    board
        .memory_save(
            chief,
            project,
            &MemorySaveInput {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Risk,
                summary: Some("cache retry strategy invariant"),
                basis: Some(MemoryBasis::Observed),
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: Some(t_a.id),
                supersedes_seq: None,
            },
        )
        .unwrap();
    board
        .memory_save(
            chief,
            project,
            &MemorySaveInput {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Risk,
                summary: Some("cache retry strategy invariant"),
                basis: Some(MemoryBasis::Observed),
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: Some(t_b.id),
                supersedes_seq: None,
            },
        )
        .unwrap();

    // Non-blind worker task `t_w` on w2 WITHOUT checks first.
    let t_w = board.task_new_given(&Caller::Person, project, "Worker task", "Inspect", "w2").unwrap();
    let w2_scoped = board.caller(Some(&format!("pass-w2/{}", t_w.id))).unwrap();
    let query = MemorySearchQuery { query: Some("cache retry strategy"), ..Default::default() };

    let worker_before = board.memory_search(&w2_scoped, project, &query).unwrap();
    let counsel_before = board.memory_search(&counsel, project, &query).unwrap();
    fn handles_of(res: &MemorySearchResult) -> Vec<&str> {
        res.hits.iter().map(|h| h.record.handle.as_str()).collect()
    }
    assert_eq!(handles_of(&worker_before), vec!["M-2", "M-1"]);
    assert_eq!(handles_of(&counsel_before), vec!["M-2", "M-1"]);

    // Attach hidden coordinator-only `checks: [t_a]` onto `t_w`: worker & Counsel search results
    // and exact ordering MUST remain 100% identical (no ranking side-channel!).
    board.ledger().task_checks_set(project.id, t_w.id, &[t_a.id]).unwrap();
    let worker_after = board.memory_search(&w2_scoped, project, &query).unwrap();
    let counsel_after = board.memory_search(&counsel, project, &query).unwrap();
    assert_eq!(worker_after, worker_before, "hidden task_checks must NOT alter worker search order");
    assert_eq!(counsel_after, counsel_before, "hidden task_checks must NOT alter Counsel search order");

    // Explicit task filters still restrict the source, even for the Chief.
    let filtered = board.memory_search(chief, project, &MemorySearchQuery { task_id: Some(t_w.id), ..query }).unwrap();
    assert!(filtered.hits.is_empty());
}

#[test]
fn t1500_p10_p11_exact_handle_hyphen_space_equivalence_and_history_set() {
    let l = team();
    let (board, project, chief) = (&l.board, &l.project, &l.chief);

    // 1. Hyphenated / underscored / spaced term equivalence (Polish 10).
    let m1 = board
        .memory_save(
            chief,
            project,
            &MemorySaveInput {
                kind: MemoryKind::Decision,
                topic: MemoryTopic::Choice,
                summary: Some("Uses model free ranking without external inference"),
                basis: Some(MemoryBasis::Observed),
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: None,
                supersedes_seq: None,
            },
        )
        .unwrap();
    let m2 = board
        .memory_save(
            chief,
            project,
            &MemorySaveInput {
                kind: MemoryKind::Decision,
                topic: MemoryTopic::Choice,
                summary: Some("Uses model-free scoring with diacritic folding"),
                basis: Some(MemoryBasis::Observed),
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: None,
                supersedes_seq: None,
            },
        )
        .unwrap();
    assert_eq!((m1.handle.as_str(), m2.handle.as_str()), ("M-1", "M-2"));

    for q in ["model-free", "model free", "model_free"] {
        let res =
            board.memory_search(chief, project, &MemorySearchQuery { query: Some(q), ..Default::default() }).unwrap();
        let handles: Vec<&str> = res.hits.iter().map(|h| h.record.handle.as_str()).collect();
        assert_eq!(handles, vec!["M-2", "M-1"], "query {q:?} must match both spaced and hyphenated summaries");
    }

    // Exact handle lookup fast-path.
    let by_handle =
        board.memory_search(chief, project, &MemorySearchQuery { handle_seq: Some(1), ..Default::default() }).unwrap();
    assert_eq!(by_handle.hits.len(), 1);
    assert_eq!(by_handle.hits[0].record.handle, "M-1");
    let missing_handle = board
        .memory_search(chief, project, &MemorySearchQuery { handle_seq: Some(999), ..Default::default() })
        .unwrap();
    assert!(missing_handle.hits.is_empty());

    // 2. `--history` exact set (Polish 11): default excludes superseded & cancelled-task memory;
    //    `history: true` returns current + superseded + cancelled memory ONLY (never raw board chatter).
    let t_cancel = board.task_new_given(&Caller::Person, project, "Will cancel", "Brief", "w1").unwrap();
    board
        .memory_save(
            chief,
            project,
            &MemorySaveInput {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Gap,
                summary: Some("Cancelled task finding"),
                basis: None,
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: Some(t_cancel.id),
                supersedes_seq: None,
            },
        )
        .unwrap();
    board.task_cancel(chief, project, t_cancel.id, Some("Dropped")).unwrap();
    board
        .memory_save(
            chief,
            project,
            &MemorySaveInput {
                kind: MemoryKind::Decision,
                topic: MemoryTopic::Choice,
                summary: Some("Supersedes M-1"),
                basis: None,
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: None,
                supersedes_seq: Some(1),
            },
        )
        .unwrap();
    // Write raw board chatter: must NEVER appear in `history: true` memory search!
    board.say(chief, project, "person", "RAW_BOARD_CHATTER_NEVER_IN_MEMORY").unwrap();

    let current = board.memory_search(chief, project, &MemorySearchQuery::default()).unwrap();
    let current_handles: Vec<&str> = current.hits.iter().map(|h| h.record.handle.as_str()).collect();
    assert_eq!(current_handles, vec!["M-4", "M-2"]);

    let with_history =
        board.memory_search(chief, project, &MemorySearchQuery { history: true, ..Default::default() }).unwrap();
    let history_handles: Vec<&str> = with_history.hits.iter().map(|h| h.record.handle.as_str()).collect();
    // Project-scoped records (M-4, M-2, M-1: relation_tier 1) rank ahead of task-scoped M-3 (tier 0).
    assert_eq!(history_handles, vec!["M-4", "M-2", "M-1", "M-3"]);
    assert!(with_history.hits.iter().all(|h| h.record.summary.as_deref() != Some("RAW_BOARD_CHATTER_NEVER_IN_MEMORY")));
}

#[test]
fn oe10_cancelled_task_single_and_bulk_delete_preserve_source_cancelled_while_completed_stays_visible() {
    let clock = Arc::new(ManualClock::at(50_000));
    let board = Board::new(Ledger::in_memory().unwrap(), clock.clone());
    let you = Caller::Person;
    let project = started(&board, "/work/oe10", Some("OE10"), "pass-chief");
    board
        .member_add_tiered(&you, &project, "w1", MemberRole::Worker, Some(Tier::Standard), "pi", None, &[], "pass-w1")
        .unwrap();
    let chief = board.caller(Some("pass-chief")).unwrap();
    let w1 = board.caller(Some("pass-w1")).unwrap();

    let save_for = |task_id: i64, summary: &str, sup: Option<i64>| {
        clock.advance(10);
        board
            .memory_save(
                &chief,
                &project,
                &MemorySaveInput {
                    kind: MemoryKind::Finding,
                    topic: MemoryTopic::Change,
                    summary: Some(summary),
                    basis: Some(MemoryBasis::Observed),
                    limitation: Some(MemoryLimitation::NoneStated),
                    attempt: None,
                    verdict: None,
                    task_id: Some(task_id),
                    supersedes_seq: sup,
                },
            )
            .unwrap()
    };

    // 1. Cancelled task deleted via single `task_delete`.
    let t_cancel_single = board.task_new(&chief, &project, "Cancel single", "b").unwrap();
    let m_cancel_single = save_for(t_cancel_single.id, "oe10 cancelled single finding", None);
    board.task_cancel(&chief, &project, t_cancel_single.id, Some("dropped")).unwrap();
    board.task_delete(&you, &project, t_cancel_single.id).unwrap();

    // 2. Cancelled task deleted via bulk `tasks_delete_finished`.
    let t_cancel_bulk = board.task_new(&chief, &project, "Cancel bulk", "b").unwrap();
    let m_cancel_bulk = save_for(t_cancel_bulk.id, "oe10 cancelled bulk finding", None);
    board.task_cancel(&chief, &project, t_cancel_bulk.id, Some("dropped")).unwrap();

    // 3. Completed task deleted via single `task_delete` and another via bulk `tasks_delete_finished`.
    let t_done_single = board.task_new_given(&Caller::Person, &project, "Done single", "b", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    let m_done_single = save_for(t_done_single.id, "oe10 completed single finding", None);
    let m_done_old = save_for(t_done_single.id, "oe10 completed superseded finding", None);
    let m_done_new = save_for(t_done_single.id, "oe10 completed replacement finding", Some(4));
    assert_eq!((m_done_old.handle.as_str(), m_done_new.handle.as_str()), ("M-4", "M-5"));
    board.task_finish(&board.caller(Some(&format!("pass-w1/{}", t_done_single.id))).unwrap(), None, "done").unwrap();
    board.accepted(t_done_single.id).unwrap();
    board.task_delete(&you, &project, t_done_single.id).unwrap();

    let t_done_bulk = board.task_new_given(&Caller::Person, &project, "Done bulk", "b", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    let m_done_bulk = save_for(t_done_bulk.id, "oe10 completed bulk finding", None);
    board.task_finish(&board.caller(Some(&format!("pass-w1/{}", t_done_bulk.id))).unwrap(), None, "done").unwrap();
    board.accepted(t_done_bulk.id).unwrap();

    let (deleted_ids, kept) = board.tasks_delete_finished(&you, &project).unwrap();
    assert!(deleted_ids.contains(&t_cancel_bulk.id) && deleted_ids.contains(&t_done_bulk.id));
    assert!(kept.is_empty());

    // Default search: cancelled-then-deleted (single + bulk) and superseded are EXCLUDED;
    // completed-then-deleted (single + bulk) and replacement STAY VISIBLE with source_removed=true, source_cancelled=false.
    let def = board
        .memory_search(
            &chief,
            &project,
            &MemorySearchQuery { query: Some("oe10"), limit: Some(20), ..Default::default() },
        )
        .unwrap();
    let def_handles: Vec<&str> = def.hits.iter().map(|h| h.record.handle.as_str()).collect();
    assert!(def_handles.contains(&m_done_single.handle.as_str()));
    assert!(def_handles.contains(&m_done_new.handle.as_str()));
    assert!(def_handles.contains(&m_done_bulk.handle.as_str()));
    assert!(!def_handles.contains(&m_cancel_single.handle.as_str()));
    assert!(!def_handles.contains(&m_cancel_bulk.handle.as_str()));
    assert!(!def_handles.contains(&m_done_old.handle.as_str()));
    for hit in &def.hits {
        assert_eq!(hit.record.source_task_id, None);
        assert!(hit.record.source_removed);
        assert!(!hit.record.source_cancelled);
    }

    // History search: includes ALL 6 entries with exact flags preserved!
    let hist = board
        .memory_search(
            &chief,
            &project,
            &MemorySearchQuery { query: Some("oe10"), history: true, limit: Some(20), ..Default::default() },
        )
        .unwrap();
    assert_eq!(hist.hits.len(), 6);
    for handle in [&m_cancel_single.handle, &m_cancel_bulk.handle] {
        let rec = &hist.hits.iter().find(|h| &h.record.handle == handle).unwrap().record;
        assert_eq!(rec.source_task_id, None, "{handle} must be detached");
        assert!(rec.source_removed, "{handle} must mark source_removed");
        assert!(rec.source_cancelled, "{handle} must preserve source_cancelled after delete");
    }
    let sup_rec = &hist.hits.iter().find(|h| h.record.handle == m_done_old.handle).unwrap().record;
    assert_eq!(sup_rec.superseded_by.as_deref(), Some(m_done_new.handle.as_str()));
    assert_eq!(sup_rec.superseded_by_author.as_deref(), Some("chief"));
    assert_eq!(sup_rec.superseded_by_role.as_deref(), Some("chief"));
}

#[test]
fn oe11_m5044_unified_permission_matrix_for_supersede_and_withdraw_across_all_roles() {
    let clock = Arc::new(ManualClock::at(100_000));
    let board = Board::new(Ledger::in_memory().unwrap(), clock.clone());
    let you = Caller::Person;
    let project = started(&board, "/work/oe11-matrix", Some("Matrix"), "pass-chief");

    // Add standing seats + every taking role (including legacy Advisor directly via ledger).
    for (name, role, tier, harness) in [
        ("counsel1", MemberRole::Counsel, None, "pi"),
        ("w1", MemberRole::Worker, Some(Tier::Standard), "pi"),
        ("w2", MemberRole::Worker, Some(Tier::Complex), "pi"),
        ("fe1", MemberRole::Frontend, Some(Tier::Standard), "pi"),
        ("arch1", MemberRole::Architect, Some(Tier::Standard), "pi"),
        ("rev1", MemberRole::Reviewer, Some(Tier::Standard), "pi"),
        ("test1", MemberRole::Tester, Some(Tier::Standard), "pi"),
        ("des1", MemberRole::Designer, Some(Tier::Complex), "pi"),
    ] {
        board.member_add_tiered(&you, &project, name, role, tier, harness, None, &[], &format!("pass-{name}")).unwrap();
    }
    let adv_member = board
        .ledger()
        .member_add(
            &NewMember {
                project_id: project.id,
                name: "adv1",
                role: MemberRole::Advisor,
                roles: &[],
                tier: Some(Tier::Light),
                harness: "pi",
                model: None,
                model_name: None,
                effort: None,
                args: &[],
                pass: "pass-adv1",
            },
            1_000,
        )
        .unwrap();

    let chief = board.caller(Some("pass-chief")).unwrap();
    let counsel = board.caller(Some("pass-counsel1")).unwrap();
    let w1 = board.caller(Some("pass-w1")).unwrap();

    let save = |caller: &Caller, task_id: Option<i64>, summary: &str, sup: Option<i64>| {
        clock.advance(10);
        board.memory_save(
            caller,
            &project,
            &MemorySaveInput {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Gap,
                summary: Some(summary),
                basis: Some(MemoryBasis::Observed),
                limitation: Some(MemoryLimitation::NoneStated),
                attempt: None,
                verdict: None,
                task_id,
                supersedes_seq: sup,
            },
        )
    };
    let seq_of = |handle: &str| cf_proto::parse_memory_label(handle).unwrap();

    let f1 = board.task_new(&chief, &project, "First", "b").unwrap();
    let chief_task = board.task_new_given(&Caller::Person, &project, "Chief task", "b", "w2").unwrap();
    board.inbox(&board.caller(Some("pass-w2")).unwrap(), &project).unwrap();
    let w2_chief_scoped = board.caller(Some(&format!("pass-w2/{}", chief_task.id))).unwrap();

    // Seed entries for every author/scope category.
    let m_owner_proj = save(&you, None, "Owner project rule", None).unwrap();
    let m_owner_on_f1 = save(&you, Some(f1.id), "Owner note on f1", None).unwrap();
    let m_chief_proj = save(&chief, None, "Chief project rule", None).unwrap();
    let m_w2_on_chief_task = save(&w2_chief_scoped, None, "Worker note on Chief task", None).unwrap();

    // A historical team contribution retains its author snapshot after member deletion.
    let historical = || {
        board
            .ledger()
            .memory_add(&cf_ledger::NewMemoryRecord {
                project_id: project.id,
                author_id: None,
                author_name: "former-member",
                author_role: "retired-role",
                created_at_ms: {
                    clock.advance(10);
                    clock.now_ms()
                },
                origin: MemoryOrigin::Save,
                scope: MemoryScope::Task,
                source_task_id: Some(f1.id),
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Gap,
                summary: Some("Historical record on f1"),
                limitation: MemoryLimitation::Unknown,
                basis: MemoryBasis::Reported,
                task_outcome: None,
                attempt: None,
                verdict: None,
                supersedes_id: None,
            })
            .unwrap()
    };

    // Detached entry (from a completed task that was deleted -> source_task_id == None).
    let sub_del = board.task_new_given(&Caller::Person, &project, "Temp sub", "b", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    let w1_del_scoped = board.caller(Some(&format!("pass-w1/{}", sub_del.id))).unwrap();
    let m_detached_w1 = save(&w1_del_scoped, None, "Detached w1 note", None).unwrap();
    board.task_finish(&w1_del_scoped, None, "done").unwrap();
    board.inbox(&chief, &project).unwrap();
    board.accepted(sub_del.id).unwrap();
    board.task_delete(&you, &project, sub_del.id).unwrap();

    // 1. Counsel and Coordinator may maintain their own entries only. Missing and unauthorized
    // handles have the same refusal, even for an entry a manager already withdrew.
    let seat = MemberSpec { is_consensus_coordinator: true, ..spec("lead", MemberRole::Counsel) };
    board.member_hire(&you, &project, &seat, None, "pass-lead", None).unwrap();
    let lead = board.caller(Some("pass-lead")).unwrap();
    for (author, other) in [(&counsel, &lead), (&lead, &counsel)] {
        let own = save(author, None, "Own note", None).unwrap();
        let revised = save(author, None, "Revision", Some(seq_of(&own.handle))).unwrap();
        assert_eq!(revised.supersedes, Some(own.handle));
        let seq = seq_of(&revised.handle);
        let withdrawn = board.memory_withdraw(author, &project, seq).unwrap();
        assert_eq!(withdrawn.withdrawn_by_name, member_of(author).name);
        let sibling = save(other, None, "Sibling note", None).unwrap();
        let denied_sup = |seq| save(author, None, "Override", Some(seq)).unwrap_err().to_string();
        let denied_wd = |seq| board.memory_withdraw(author, &project, seq).unwrap_err().to_string();
        for entry in [&m_owner_proj, &m_chief_proj, &m_w2_on_chief_task, &sibling] {
            let seq = seq_of(&entry.handle);
            assert_eq!(denied_sup(seq), denied_sup(99_999));
            assert_eq!(denied_wd(seq), denied_wd(99_999));
        }
        for manager in [&you, &chief] {
            let note = save(author, None, "Correction needed", None).unwrap();
            save(manager, None, "Corrected", Some(seq_of(&note.handle))).unwrap();
            let note = save(author, None, "Outdated", None).unwrap();
            let seq = seq_of(&note.handle);
            board.memory_withdraw(manager, &project, seq).unwrap();
            assert_eq!(board.memory_withdraw(other, &project, seq).unwrap_err().to_string(), denied_wd(99_999));
        }
    }

    // 2. Chief: CAN supersede & withdraw team-authored entries (Chief, Worker, detached), NEVER Owner-authored!
    let chief_denied_owner_sup =
        save(&chief, None, "Chief override owner", Some(seq_of(&m_owner_proj.handle))).unwrap_err();
    let chief_denied_missing_sup = save(&chief, None, "Chief missing", Some(99_999)).unwrap_err();
    assert!(matches!(chief_denied_owner_sup, BoardError::Refused(_)));
    assert_eq!(chief_denied_owner_sup.to_string(), chief_denied_missing_sup.to_string(), "uniform refusal");

    let chief_denied_owner_wd = board.memory_withdraw(&chief, &project, seq_of(&m_owner_proj.handle)).unwrap_err();
    let chief_denied_missing_wd = board.memory_withdraw(&chief, &project, 99_999).unwrap_err();
    assert!(matches!(chief_denied_owner_wd, BoardError::Refused(_)));
    assert_eq!(chief_denied_owner_wd.to_string(), chief_denied_missing_wd.to_string(), "uniform refusal");
    assert!(matches!(
        board.memory_withdraw(&chief, &project, seq_of(&m_owner_on_f1.handle)),
        Err(BoardError::Refused(_))
    ));

    let previous = historical();
    assert!(save(&chief, None, "Revised finding", Some(previous.seq)).is_ok());
    let chief_sup = save(&chief, None, "Chief supersedes detached w1", Some(seq_of(&m_detached_w1.handle))).unwrap();
    assert_eq!(chief_sup.supersedes.as_deref(), Some(m_detached_w1.handle.as_str()));
    let previous = historical();
    let chief_wd = board.memory_withdraw(&chief, &project, previous.seq).unwrap();
    assert_eq!(
        (chief_wd.handle.as_str(), chief_wd.withdrawn_by_name.as_str(), chief_wd.withdrawn_by_role.as_str()),
        (format!("M-{}", previous.seq).as_str(), "chief", "chief")
    );

    // The Chief can maintain contributions from every task-taking role, including legacy Advisor.
    for (name, role_word) in [
        ("w1", "worker"),
        ("fe1", "frontend"),
        ("arch1", "architect"),
        ("rev1", "reviewer"),
        ("test1", "tester"),
        ("des1", "designer"),
    ] {
        let sub = board.task_new_given(&Caller::Person, &project, &format!("Sub {name}"), "b", name).unwrap();
        let mem_caller = board.caller(Some(&format!("pass-{name}"))).unwrap();
        board.inbox(&mem_caller, &project).unwrap();
        let scoped = board.caller(Some(&format!("pass-{name}/{}", sub.id))).unwrap();
        let rec_sup = save(&scoped, None, &format!("{role_word} note to supersede"), None).unwrap();
        let rec_wd = save(&scoped, None, &format!("{role_word} note to withdraw"), None).unwrap();

        let sup_ack =
            save(&chief, Some(sub.id), &format!("Chief supersedes {role_word}"), Some(seq_of(&rec_sup.handle)))
                .unwrap();
        assert_eq!(sup_ack.supersedes.as_deref(), Some(rec_sup.handle.as_str()));
        let wd_ack = board.memory_withdraw(&chief, &project, seq_of(&rec_wd.handle)).unwrap();
        assert_eq!(wd_ack.handle, rec_wd.handle);
        assert_eq!(wd_ack.withdrawn_by_name, "chief");
        assert_eq!(wd_ack.withdrawn_by_role, "chief");
        board.task_finish(&scoped, None, "done").unwrap();
        board.inbox(&chief, &project).unwrap();
        board.accepted(sub.id).unwrap();
    }
    let sub_adv = board.task_new(&chief, &project, "Sub adv", "b").unwrap();
    let adv_rec_sup = board
        .ledger()
        .memory_add(&cf_ledger::NewMemoryRecord {
            project_id: project.id,
            author_id: Some(adv_member.id),
            author_name: "adv1",
            author_role: "advisor",
            created_at_ms: {
                clock.advance(10);
                clock.now_ms()
            },
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Task,
            source_task_id: Some(sub_adv.id),
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Risk,
            summary: Some("Legacy advisor note to supersede"),
            limitation: MemoryLimitation::Unknown,
            basis: MemoryBasis::Reported,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: None,
        })
        .unwrap();
    let adv_rec_wd = board
        .ledger()
        .memory_add(&cf_ledger::NewMemoryRecord {
            project_id: project.id,
            author_id: Some(adv_member.id),
            author_name: "adv1",
            author_role: "advisor",
            created_at_ms: {
                clock.advance(10);
                clock.now_ms()
            },
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Task,
            source_task_id: Some(sub_adv.id),
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Risk,
            summary: Some("Legacy advisor note to withdraw"),
            limitation: MemoryLimitation::Unknown,
            basis: MemoryBasis::Reported,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: None,
        })
        .unwrap();
    assert!(save(&chief, Some(sub_adv.id), "Chief supersedes legacy advisor", Some(adv_rec_sup.seq)).is_ok());
    assert!(board.memory_withdraw(&chief, &project, adv_rec_wd.seq).is_ok());

    // 4. Taking contributor: own entry in currently scoped task ONLY!
    let t_a = board.task_new_given(&Caller::Person, &project, "Worker task A", "b", "w1").unwrap();
    let w1_a = board.caller(Some(&format!("pass-w1/{}", t_a.id))).unwrap();
    let m_w1_a_sup = save(&w1_a, None, "w1 own on A (sup)", None).unwrap();
    let m_w1_a_wd = save(&w1_a, None, "w1 own on A (wd)", None).unwrap();
    let m_chief_on_a = save(&chief, Some(t_a.id), "chief note on A", None).unwrap();

    // w1 CAN supersede & withdraw own entries on current task A.
    assert!(save(&w1_a, None, "w1 updates own on A", Some(seq_of(&m_w1_a_sup.handle))).is_ok());
    assert!(board.memory_withdraw(&w1_a, &project, seq_of(&m_w1_a_wd.handle)).is_ok());
    // w1 CANNOT touch Chief's entry on same task A, project-scoped entry, detached entry, or own entry from another task.
    let m_w1_a_keep = save(&w1_a, None, "w1 kept on A", None).unwrap();
    for seq in [
        seq_of(&m_chief_on_a.handle),
        seq_of(&m_chief_proj.handle),
        seq_of(&m_detached_w1.handle),
        seq_of(&m_w2_on_chief_task.handle),
    ] {
        assert!(matches!(save(&w1_a, None, "w1 forbidden sup", Some(seq)), Err(BoardError::Refused(_))));
        assert!(matches!(board.memory_withdraw(&w1_a, &project, seq), Err(BoardError::Refused(_))));
    }
    // Finish & accept A, start B -> w1 scoped to B CANNOT touch own entry from earlier task A!
    board.task_finish(&w1_a, None, "A done").unwrap();
    board.accepted(t_a.id).unwrap();
    let t_b = board.task_new_given(&Caller::Person, &project, "Worker task B", "b", "w1").unwrap();
    let w1_b = board.caller(Some(&format!("pass-w1/{}", t_b.id))).unwrap();
    assert!(matches!(
        save(&w1_b, None, "cross-task sup", Some(seq_of(&m_w1_a_keep.handle))),
        Err(BoardError::Refused(_))
    ));
    assert!(matches!(board.memory_withdraw(&w1_b, &project, seq_of(&m_w1_a_keep.handle)), Err(BoardError::Refused(_))));
    // Unclassified pre-upgrade task (`blind == None`) fails closed with NotAllowed.
    board.ledger().task_clear_blind_for_test(t_b.id).unwrap();
    assert!(matches!(
        board.memory_withdraw(&w1_b, &project, seq_of(&m_w1_a_keep.handle)),
        Err(BoardError::NotAllowed(_))
    ));

    // 5. Owner (`Caller::Person`): can supersede & withdraw ANY entry (including Owner, Chief, Worker);
    //    archived project refuses BOTH save/supersede AND withdraw even for Person!
    let p_sup = save(&you, None, "Person supersedes owner note", Some(seq_of(&m_owner_proj.handle))).unwrap();
    assert_eq!(p_sup.supersedes.as_deref(), Some(m_owner_proj.handle.as_str()));
    let p_wd = board.memory_withdraw(&you, &project, seq_of(&m_chief_proj.handle)).unwrap();
    assert_eq!((p_wd.withdrawn_by_name.as_str(), p_wd.withdrawn_by_role.as_str()), ("you", "person"));

    let archived = board.project_archive(&you, &project).unwrap();
    assert!(matches!(
        board.memory_withdraw(&you, &archived, seq_of(&m_owner_on_f1.handle)),
        Err(BoardError::Refused(_))
    ));
    assert!(matches!(
        board.memory_save(
            &you,
            &archived,
            &MemorySaveInput {
                kind: MemoryKind::Decision,
                topic: MemoryTopic::Choice,
                summary: Some("Archived sup"),
                basis: None,
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: None,
                supersedes_seq: Some(seq_of(&m_owner_on_f1.handle)),
            },
        ),
        Err(BoardError::Refused(_))
    ));
}

#[test]
fn oe11_atomic_task_finish_supersedes_conflicts_and_immutable_identities() {
    let clock = Arc::new(ManualClock::at(200_000));
    let board = Board::new(Ledger::in_memory().unwrap(), clock.clone());
    let you = Caller::Person;
    let project = started(&board, "/work/oe11-atomic", Some("Atomic"), "pass-chief");
    board
        .member_add_tiered(&you, &project, "w1", MemberRole::Worker, Some(Tier::Standard), "pi", None, &[], "pass-w1")
        .unwrap();
    let chief = board.caller(Some("pass-chief")).unwrap();
    let w1 = board.caller(Some("pass-w1")).unwrap();

    let sub1 = board.task_new_given(&Caller::Person, &project, "Sub 1", "Work", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    let w1_scoped = board.caller(Some(&format!("pass-w1/{}", sub1.id))).unwrap();

    let save = |caller: &Caller, task_id: Option<i64>, summary: &str| {
        clock.advance(10);
        board
            .memory_save(
                caller,
                &project,
                &MemorySaveInput {
                    kind: MemoryKind::Finding,
                    topic: MemoryTopic::Risk,
                    summary: Some(summary),
                    basis: Some(MemoryBasis::Observed),
                    limitation: Some(MemoryLimitation::Sample),
                    attempt: None,
                    verdict: None,
                    task_id,
                    supersedes_seq: None,
                },
            )
            .unwrap()
    };

    let m_owner = save(&you, None, "Owner baseline");
    let m_chief = save(&chief, Some(sub1.id), "Chief note");
    let m_w1_own = save(&w1_scoped, None, "Initial worker finding");
    let m_w1_withdrawn = save(&w1_scoped, None, "Withdrawn worker finding");
    board.memory_withdraw(&w1_scoped, &project, cf_proto::parse_memory_label(&m_w1_withdrawn.handle).unwrap()).unwrap();

    // 1. Atomic `task_finish` rollback on invalid/no-echo, unauthorized, and already-withdrawn supersedes.
    let contrib = |sup: &str, summary: &str| MemoryContribution {
        kind: MemoryKind::Verification,
        topic: MemoryTopic::Test,
        summary: Some(summary.to_owned()),
        basis: Some(MemoryBasis::Observed),
        limitation: Some(MemoryLimitation::NoneStated),
        attempt: None,
        verdict: Some(MemoryVerdict::Pass),
        supersedes: Some(sup.to_owned()),
    };
    let count_before = board.ledger().memory_list_project(project.id).unwrap().len();
    for (bad_sup, canary) in [
        ("SECRET_BAD_HANDLE_CANARY", Some("SECRET_BAD_HANDLE_CANARY")),
        (&m_chief.handle, None),
        (&m_w1_withdrawn.handle, None),
    ] {
        let err = board
            .task_finish_with_memory(
                &w1_scoped,
                None,
                "Done",
                Some(TaskOutcome::Success),
                Some(&contrib(bad_sup, "Finish")),
            )
            .unwrap_err();
        assert!(matches!(err, BoardError::Refused(_)), "expected Refused for {bad_sup}, got {err:?}");
        if let Some(c) = canary {
            assert!(!err.to_string().contains(c), "error echoed raw handle: {err}");
        }
        assert_eq!(board.reread(sub1.id).unwrap().state, TaskState::Working);
        assert!(board.reread(sub1.id).unwrap().result.is_none());
        assert_eq!(board.ledger().memory_list_project(project.id).unwrap().len(), count_before);
    }

    // Valid worker `task_finish` superseding own `m_w1_own` succeeds atomically!
    clock.advance(10);
    let done_sub = board
        .task_finish_with_memory(
            &w1_scoped,
            None,
            "Sub1 verified",
            Some(TaskOutcome::Success),
            Some(&contrib(&m_w1_own.handle, "Final worker verification")),
        )
        .unwrap();
    assert_eq!(done_sub.state, TaskState::Done);
    // Omit the project note (1), superseded finding (3) and withdrawn finding (4).
    let notice = board.inbox(&chief, &project).unwrap().into_iter().find(|m| m.kind == MessageKind::Result).unwrap();
    assert_eq!(notice.body, format!("T-{} is done: Sub1 verified\nSaved memory: M-2, M-5", sub1.id));
    board.accepted(sub1.id).unwrap();

    // 3. State conflict matrix: double-withdraw, double-supersede, supersede-after-withdraw, withdraw-after-supersede!
    let m_target_wd = save(&chief, None, "Will withdraw");
    let seq_wd = cf_proto::parse_memory_label(&m_target_wd.handle).unwrap();
    let wd_ack = board.memory_withdraw(&you, &project, seq_wd).unwrap();
    assert_eq!((wd_ack.withdrawn_by_name.as_str(), wd_ack.withdrawn_by_role.as_str()), ("you", "person"));
    // Double-withdraw -> Refused("...already been withdrawn").
    let err_wd2 = board.memory_withdraw(&you, &project, seq_wd).unwrap_err();
    assert!(matches!(&err_wd2, BoardError::Refused(m) if m.contains("already been withdrawn")), "{err_wd2:?}");
    // Supersede-after-withdraw -> Refused("...already been withdrawn").
    let err_sup_after_wd = board
        .memory_save(
            &you,
            &project,
            &MemorySaveInput {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Risk,
                summary: Some("Late supersede"),
                basis: None,
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: None,
                supersedes_seq: Some(seq_wd),
            },
        )
        .unwrap_err();
    assert!(
        matches!(&err_sup_after_wd, BoardError::Refused(m) if m.contains("already been withdrawn")),
        "{err_sup_after_wd:?}"
    );

    // Withdraw-after-supersede & double-supersede -> Refused("...already been superseded").
    let seq_sup = cf_proto::parse_memory_label(&m_w1_own.handle).unwrap();
    let err_wd_after_sup = board.memory_withdraw(&you, &project, seq_sup).unwrap_err();
    assert!(
        matches!(&err_wd_after_sup, BoardError::Refused(m) if m.contains("already been superseded")),
        "{err_wd_after_sup:?}"
    );
    let err_sup2 = board
        .memory_save(
            &you,
            &project,
            &MemorySaveInput {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Risk,
                summary: Some("Double supersede"),
                basis: None,
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: None,
                supersedes_seq: Some(seq_sup),
            },
        )
        .unwrap_err();
    assert!(matches!(&err_sup2, BoardError::Refused(m) if m.contains("already been superseded")), "{err_sup2:?}");

    // Unauthorized caller probing already-withdrawn Owner record MUST NOT learn it was withdrawn!
    let owner_seq = cf_proto::parse_memory_label(&m_owner.handle).unwrap();
    board.memory_withdraw(&you, &project, owner_seq).unwrap();
    let chief_probe_wd = board.memory_withdraw(&chief, &project, owner_seq).unwrap_err();
    assert!(
        matches!(&chief_probe_wd, BoardError::Refused(m) if !m.contains("already been withdrawn")),
        "unauthorized caller must not learn withdrawn state: {chief_probe_wd:?}"
    );

    // 4. Preserved immutable original author + modifier identity (even after renaming members)!
    board.ledger().member_rename(member_of(&w1).id, "w1-new").unwrap();
    let hist = board
        .memory_search(&you, &project, &MemorySearchQuery { history: true, limit: Some(20), ..Default::default() })
        .unwrap();
    let original = &hist.hits.iter().find(|h| h.record.handle == m_w1_own.handle).unwrap().record;
    assert_eq!((original.author.as_str(), original.author_role.as_str()), ("w1", "worker"));
    assert_eq!(original.superseded_by_author.as_deref(), Some("w1"));
    assert_eq!(original.superseded_by_role.as_deref(), Some("worker"));

    let wd_by_owner = &hist.hits.iter().find(|h| h.record.handle == m_target_wd.handle).unwrap().record;
    assert_eq!((wd_by_owner.author.as_str(), wd_by_owner.author_role.as_str()), ("chief", "chief"));
    assert_eq!(wd_by_owner.summary.as_deref(), Some("Will withdraw"));
    assert!(wd_by_owner.withdrawn_at_ms.is_some());
    assert_eq!(wd_by_owner.withdrawn_by_name.as_deref(), Some("you"));
    assert_eq!(wd_by_owner.withdrawn_by_role.as_deref(), Some("person"));

    // Default search excludes ALL withdrawn and superseded records.
    let current =
        board.memory_search(&you, &project, &MemorySearchQuery { limit: Some(20), ..Default::default() }).unwrap();
    assert!(current.hits.iter().all(|h| h.record.withdrawn_at_ms.is_none() && h.record.superseded_by.is_none()));
}
