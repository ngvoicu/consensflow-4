use super::*;
use cf_proto::memory::{
    MemoryBasis, MemoryContribution, MemoryFreshness, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope,
    MemoryTopic, MemoryVerdict, MEMORY_SUMMARY_MAX_BYTES,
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
    let l = leads();
    let you = Caller::Person;
    l.board.member_add(&you, &l.project, "counsel1", MemberRole::Counsel, "pi", None, &[], "pass-c1").unwrap();
    l.board.member_add(&you, &l.project, "lead2", MemberRole::Lead, "pi", None, &[], "pass-lead2").unwrap();
    let counsel = l.board.caller(Some("pass-c1")).unwrap();
    let lead2 = l.board.caller(Some("pass-lead2")).unwrap();

    // Create two features: f1 on lead1, f2 on lead2, plus worker task t1 under f1.
    let f1 = give_feature(&l.board, &l.chief, &l.project, &l.lead, "Feature 1", "Build F1.");
    let f2 = give_feature(&l.board, &l.chief, &l.project, &lead2, "Feature 2", "Build F2.");
    let t1 = l.board.task_new_given(&l.lead, &l.project, "Subtask 1", "Do sub1.", "w1").unwrap();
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

    // 1. Counsel is hard-refused from saving project or task memory.
    assert!(matches!(save_finding(&counsel, None, Some("Note."), None), Err(BoardError::NotAllowed(_))));
    assert!(matches!(save_finding(&counsel, Some(t1.id), Some("Note."), None), Err(BoardError::NotAllowed(_))));

    // 2. Person and Chief may save project-wide or task-scoped; ack NEVER carries summary.
    let m1 = save_finding(&you, None, Some("Project-wide editorial rule."), None).unwrap();
    assert_eq!((m1.handle.as_str(), m1.scope, m1.source_task_id.as_deref()), ("M-1", MemoryScope::Project, None));
    let m2 = save_finding(&l.chief, None, Some("Chief project note."), None).unwrap();
    assert_eq!((m2.handle.as_str(), m2.scope), ("M-2", MemoryScope::Project));

    // 3. Lead defaults to its sole open feature, may save on task under its feature,
    //    and CANNOT save on another lead's feature.
    let m3 = save_finding(&l.lead, None, Some("Lead default feature note."), None).unwrap();
    assert_eq!((m3.handle.as_str(), m3.scope, m3.source_task_id), ("M-3", MemoryScope::Task, Some(task_label(f1.id))));
    let m4 = save_finding(&l.lead, Some(t1.id), Some("Lead subtask note."), None).unwrap();
    assert_eq!((m4.handle.as_str(), m4.source_task_id), ("M-4", Some(task_label(t1.id))));
    assert!(save_finding(&l.lead, Some(f2.id), Some("Other lead."), None).is_err());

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
    assert_eq!(counsel_res.hits[0].record.freshness, MemoryFreshness::Unknown);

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
fn atomic_task_finish_and_task_check_memory_contributions_validate_before_mutating() {
    let l = leads();
    let f1 = give_feature(&l.board, &l.chief, &l.project, &l.lead, "Auth Feature", "Ship auth.");
    let t1 = l.board.task_new_given(&l.lead, &l.project, "Verify auth", "Run auth suite.", "w1").unwrap();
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

    // Lead finishes feature without memory -> zero extra memory rows written.
    l.board.inbox(&l.lead, &l.project).unwrap();
    l.board.accepted(t1.id).unwrap();
    l.board.task_finish(&l.lead, Some(f1.id), "Feature finished.").unwrap();
    assert_eq!(l.board.ledger().memory_list_project(l.project.id).unwrap().len(), 1);

    // Invalid memory on `task_check` (missing verdict on Verification) aborts cleanly!
    let bad_check_mem = MemoryContribution {
        kind: MemoryKind::Verification,
        topic: MemoryTopic::Test,
        summary: Some("Checked.".to_owned()),
        basis: Some(MemoryBasis::Observed),
        limitation: None,
        attempt: None,
        verdict: None,
    };
    assert!(l
        .board
        .task_check_with_memory(
            &l.chief,
            &l.project,
            f1.id,
            "Ran tests.",
            Some(TaskOutcome::Partial),
            Some(&bad_check_mem)
        )
        .is_err());
    assert_eq!(l.board.reread(f1.id).unwrap().state, TaskState::Finished);
    assert_eq!(l.board.ledger().memory_list_project(l.project.id).unwrap().len(), 1);

    // Valid memory on `task_check` persists atomically with origin = Check and final_outcome.
    let good_check_mem = MemoryContribution {
        kind: MemoryKind::Verification,
        topic: MemoryTopic::Test,
        summary: Some("Verified auth fix end-to-end.".to_owned()),
        basis: Some(MemoryBasis::Observed),
        limitation: Some(MemoryLimitation::NoneStated),
        attempt: None,
        verdict: Some(MemoryVerdict::Inconclusive),
    };
    let checked = l
        .board
        .task_check_with_memory(
            &l.chief,
            &l.project,
            f1.id,
            "Ran partial integration check.",
            Some(TaskOutcome::Partial),
            Some(&good_check_mem),
        )
        .unwrap();
    assert_eq!(checked.state, TaskState::Checked);
    let rows = l.board.ledger().memory_list_project(l.project.id).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].origin, MemoryOrigin::Check);
    assert_eq!(rows[0].task_outcome, Some(TaskOutcome::Partial));
    assert_eq!(rows[0].verdict, Some(MemoryVerdict::Inconclusive));
    assert_eq!(rows[0].source_task_id, Some(f1.id));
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
fn non_blocking_checks_and_persisted_blind_isolation_across_dispatch_failover_and_reassignment() {
    let clock = Arc::new(ManualClock::at(1_000));
    let board = Board::new(Ledger::in_memory().unwrap(), clock);
    let you = Caller::Person;
    let project = started(&board, "/work/blind-demo", Some("Main"), "pass-chief");
    let other = started(&board, "/work/other", Some("Other"), "pass-other-chief");
    board.member_add_tiered(&you, &project, "lead1", MemberRole::Lead, None, "pi", None, &[], "pass-lead1").unwrap();
    board
        .member_add_tiered(&you, &project, "w1", MemberRole::Worker, Some(Tier::Standard), "pi", None, &[], "pass-w1")
        .unwrap();
    board
        .member_add_tiered(&you, &project, "r1", MemberRole::Reviewer, Some(Tier::Complex), "pi", None, &[], "pass-r1")
        .unwrap();
    board
        .member_add_tiered(&you, &project, "r2", MemberRole::Reviewer, Some(Tier::Complex), "pi", None, &[], "pass-r2")
        .unwrap();
    board
        .member_backup(
            &you,
            &project,
            "r1",
            Some("r1-backup"),
            &Runs { harness: "pi", model: None, effort: None, model_name: None, args: &[] },
            "pass-r1-b",
        )
        .unwrap();
    let chief = board.caller(Some("pass-chief")).unwrap();
    let other_chief = board.caller(Some("pass-other-chief")).unwrap();

    // Unfinished target task t_work, plus foreign task in `other`.
    let t_work = board.task_new_given(&chief, &project, "Implement parser", "Build parser.", "w1").unwrap();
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
    //    - Rejects standing/Lead route or named assignee
    assert!(board
        .task_new_routed_with_options(
            &chief,
            &project,
            "Bad blind lead route",
            "b",
            MemberRole::Lead,
            None,
            TaskNewOptions { blind: true, ..Default::default() },
        )
        .is_err());
    assert!(board
        .task_new_given_with_options(
            &chief,
            &project,
            "Bad blind lead named",
            "b",
            "lead1",
            None,
            TaskNewOptions { blind: true, ..Default::default() },
        )
        .is_err());
    //    - Rejects `task_assign` moving a blind backlog task to a Lead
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
    assert!(board.may_assign(&chief, &project, blind_backlog.id, "lead1").is_err());

    // 3. Blind task with non-blocking `--checks` on UNFINISHED `t_work` dispatches immediately!
    let blind = board
        .task_new_given_with_options(
            &chief,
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

    // Blind caller CAN save a finding on its own blind task and supersede ONLY its own record on its own blind task.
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
    assert_eq!(own_mem.handle, "M-2");
    // Cannot supersede M-1 (chief's record from another task) -> content-free refusal.
    assert!(board
        .memory_save(
            &r1_scoped,
            &project,
            &MemorySaveInput {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Gap,
                summary: Some("Probe M-1."),
                basis: None,
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: None,
                supersedes_seq: Some(1),
            },
        )
        .is_err());
    // CAN supersede its own M-2 from its own current blind task!
    let own_sup = board
        .memory_save(
            &r1_scoped,
            &project,
            &MemorySaveInput {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Gap,
                summary: Some("Refined blind observation."),
                basis: Some(MemoryBasis::Observed),
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: None,
                supersedes_seq: Some(2),
            },
        )
        .unwrap();
    assert_eq!(own_sup.supersedes.as_deref(), Some("M-2"));

    // Blind projections: own task strips checks/result/outcome/refusal; other task is refused!
    let own_view = board.task_view_for_caller(&r1_scoped, &project, &board.reread(blind.id).unwrap()).unwrap();
    assert!(own_view.blind);
    assert!(own_view.checks.is_empty());
    assert!(own_view.result.is_none());
    assert!(matches!(board.task_view_for_caller(&r1_scoped, &project, &t_work), Err(BoardError::NotAllowed(_))));
    let blind_board = board.blind_board_view(&project, &r1_scoped, &board.reread(blind.id).unwrap(), 1).unwrap();
    assert_eq!(blind_board.tasks.len(), 1);
    assert_eq!(blind_board.tasks[0].id, task_label(blind.id));
    assert!(blind_board.members.is_empty());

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

    // Move blind task to backup `r1-backup`: `moved_brief` emits ONLY neutral brief!
    let r1_id = member_of(&r1_scoped).id;
    let moved_to = board
        .moved_to_backup_with(r1_id, blind.id, &Cause::Board("quota"), true, None)
        .unwrap()
        .expect("backup took blind task");
    assert_eq!(moved_to.name, "r1-backup");
    let backup_msgs = board.ledger().unread_for_member(moved_to.id).unwrap();
    assert_eq!(backup_msgs.len(), 1);
    assert_eq!(backup_msgs[0].body, expected_neutral, "moved_brief on blind task must emit ONLY neutral brief");

    // Once finished, `rework` on a blind task MUST be refused (open a separate informed task instead).
    let backup_scoped = board.caller(Some(&format!("{}/{}", moved_to.pass, blind.id))).unwrap();
    let inbox_first = board.inbox(&backup_scoped, &project).unwrap();
    assert_eq!(inbox_first.len(), 1);
    assert_eq!(inbox_first[0].body, expected_neutral);
    board.task_finish(&backup_scoped, None, "PRIOR_REPORT_SENTINEL").unwrap();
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
    let l = leads();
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
    let other = board.task_new_given(chief, project, "Other", "Other brief.", "w1").unwrap();
    let blind = board
        .task_new_given_with_options(
            chief,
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
            chief,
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
    let l = leads();
    let (board, project, chief) = (&l.board, &l.project, &l.chief);

    let neutral_brief = "Audit module X strictly from code.";
    let blind = board
        .task_new_given_with_options(
            chief,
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
            chief,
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
    let l = leads();
    let (board, project, chief) = (&l.board, &l.project, &l.chief);
    let you = Caller::Person;
    board.member_add(&you, project, "counsel1", MemberRole::Counsel, "pi", None, &[], "pass-c1").unwrap();
    let counsel = board.caller(Some("pass-c1")).unwrap();

    // Two tasks with identical lexical match; M-2 is newer than M-1.
    let t_a = board.task_new_given(chief, project, "Task A", "A", "w1").unwrap();
    board.inbox(&l.w1, project).unwrap();
    board.task_finish(&board.caller(Some(&format!("pass-w1/{}", t_a.id))).unwrap(), None, "A done").unwrap();
    board.accepted(t_a.id).unwrap();

    let t_b = board.task_new_given(chief, project, "Task B", "B", "w1").unwrap();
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
    let t_w = board.task_new_given(chief, project, "Worker task", "Inspect", "w2").unwrap();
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

    // Contrast: a Lead holding a feature with `checks: [t_a]` IS authorized to see checks and
    // DOES get the relation_tier boost for `t_a` (`M-1` ahead of newer `M-2`).
    let feat = give_feature(board, chief, project, &l.lead, "Lead feature", "Review");
    board.ledger().task_checks_set(project.id, feat.id, &[t_a.id]).unwrap();
    let lead_res = board.memory_search(&l.lead, project, &query).unwrap();
    assert_eq!(handles_of(&lead_res), vec!["M-1", "M-2"]);
}

#[test]
fn t1500_p10_p11_exact_handle_hyphen_space_equivalence_and_history_set() {
    let l = leads();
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
    let t_cancel = board.task_new_given(chief, project, "Will cancel", "Brief", "w1").unwrap();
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
