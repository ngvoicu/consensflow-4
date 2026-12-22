//! Native Specs `BoardCall::NativeSpec*` handler seam (`[NS-01]..[NS-04]` — Stream B seam).
//!
//! `board/dispatch.rs` delegates every `BoardCall::NativeSpec*` variant here so Stream B owns
//! all Native Specs host logic without touching `dispatch.rs` or Stream A files.

use cf_engine::{BoardError, Caller, NativeSpecCreateInput, NativeSpecUpdateInput};
use cf_ledger::Project;
use cf_proto::memory::parse_memory_label;
use cf_proto::{BoardCall, BoardReply};

use super::BoardRuntime;

impl BoardRuntime {
    /// Handles all `BoardCall::NativeSpec*` calls delegated from `board/dispatch.rs`.
    pub(crate) fn handle_native_spec(
        &self,
        caller: &Caller,
        project: &Project,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        let board = &self.board;
        match call {
            BoardCall::NativeSpecList { status } => {
                let specs = board.ledger().read_snapshot(|| board.native_specs_list(caller, project, status))?;
                Ok(BoardReply::NativeSpecs { specs })
            }
            BoardCall::NativeSpecGet { slug } => {
                let spec = board.ledger().read_snapshot(|| board.native_spec_get(caller, project, &slug))?;
                Ok(BoardReply::NativeSpec { spec })
            }
            BoardCall::NativeSpecExport { slug } => {
                let bundle = board.native_spec_export(caller, project, slug.as_deref())?;
                Ok(BoardReply::NativeSpecExport { bundle })
            }
            BoardCall::NativeSpecCreate { slug, title, priority, objective, body_md, milestones, criteria } => {
                let spec = board.native_spec_create(
                    caller,
                    project,
                    &NativeSpecCreateInput {
                        slug: &slug,
                        title: &title,
                        priority,
                        objective: &objective,
                        body_md: &body_md,
                        milestones: &milestones,
                        criteria: &criteria,
                    },
                )?;
                Ok(BoardReply::NativeSpec { spec })
            }
            BoardCall::NativeSpecUpdate {
                slug,
                title,
                priority,
                objective,
                body_md,
                milestones,
                criteria,
                recheck_seqs,
            } => {
                let spec = board.native_spec_update(
                    caller,
                    project,
                    &slug,
                    &NativeSpecUpdateInput {
                        title: title.as_deref(),
                        priority,
                        objective: objective.as_deref(),
                        body_md: body_md.as_deref(),
                        milestones: milestones.as_deref(),
                        criteria: criteria.as_deref(),
                        recheck_seqs: &recheck_seqs,
                    },
                )?;
                Ok(BoardReply::NativeSpec { spec })
            }
            BoardCall::NativeSpecSetStatus { slug, status } => {
                let spec = board.native_spec_set_status(caller, project, &slug, status)?;
                Ok(BoardReply::NativeSpec { spec })
            }
            BoardCall::NativeSpecCriterionAccept { slug, seq, accepted } => {
                let spec = board.native_spec_criterion_accept(caller, project, &slug, seq, accepted)?;
                Ok(BoardReply::NativeSpec { spec })
            }
            BoardCall::NativeSpecLinkTask { slug, task_id } => {
                let id = Self::task_id(&task_id)?;
                let spec = board.native_spec_link_task(caller, project, &slug, id)?;
                Ok(BoardReply::NativeSpec { spec })
            }
            BoardCall::NativeSpecUnlinkTask { slug, task_id } => {
                let id = Self::task_id(&task_id)?;
                let spec = board.native_spec_unlink_task(caller, project, &slug, id)?;
                Ok(BoardReply::NativeSpec { spec })
            }
            BoardCall::NativeSpecLinkMemory { slug, handle } => {
                let spec = board.native_spec_link_memory(caller, project, &slug, Self::memory_seq(&handle)?)?;
                Ok(BoardReply::NativeSpec { spec })
            }
            BoardCall::NativeSpecUnlinkMemory { slug, handle } => {
                let spec = board.native_spec_unlink_memory(caller, project, &slug, Self::memory_seq(&handle)?)?;
                Ok(BoardReply::NativeSpec { spec })
            }
            _ => Err(BoardError::Refused("unexpected call routed to native specs handler".to_owned())),
        }
    }

    /// The record an `M-<n>` handle names. A malformed handle is refused without repeating it.
    fn memory_seq(handle: &str) -> Result<i64, BoardError> {
        parse_memory_label(handle)
            .ok_or_else(|| BoardError::Refused("invalid memory handle (expected M-<n>)".to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cf_base::time::ManualClock;
    use cf_engine::{Telling, Way};
    use cf_proto::{
        BrowserAction, BrowserDiagnosticKind, BrowserTarget, MemberRole, NativeSpecPriority, NativeSpecStatus,
        SpecCriterionInput, TaskState,
    };
    use uuid::Uuid;

    use super::super::tests::{dummy_live_pane, file_runtime_at, make_runtime_with, member_on, project_of};
    use super::super::{PaneKey, GRANT_PREFIX};
    use super::*;

    const TEST_NOW: u64 = 1_000_000;

    fn grant_live(rt: &BoardRuntime, member: &cf_ledger::Member, task_id: Option<i64>, tag: &str) -> String {
        let grant = format!("{GRANT_PREFIX}{tag}-{}", Uuid::new_v4());
        rt.board.ledger().run_grant_issue(&grant, member.id, task_id, 1, TEST_NOW).unwrap();
        let key = PaneKey { member: member.id, task: task_id };
        let live =
            dummy_live_pane(&format!("pane-{tag}"), &grant, Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
        rt.slots().entry(key).or_default().live = Some(live);
        grant
    }

    fn prior_verdict(rt: &BoardRuntime, project: &Project) -> cf_ledger::MemoryRecord {
        rt.board
            .ledger()
            .memory_add(&cf_ledger::NewMemoryRecord {
                project_id: project.id,
                author_id: None,
                author_name: "you",
                author_role: "person",
                created_at_ms: TEST_NOW,
                origin: cf_proto::MemoryOrigin::Save,
                scope: cf_proto::MemoryScope::Project,
                source_task_id: None,
                kind: cf_proto::MemoryKind::Verification,
                topic: cf_proto::MemoryTopic::Test,
                summary: Some("PRIOR VERDICT"),
                limitation: cf_proto::MemoryLimitation::NoneStated,
                basis: cf_proto::MemoryBasis::Observed,
                task_outcome: None,
                attempt: None,
                verdict: Some(cf_proto::MemoryVerdict::Fail),
                supersedes_id: None,
            })
            .unwrap()
    }

    #[tokio::test]
    async fn only_the_person_can_export_specs_or_list_harnesses_and_models() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, _) = file_runtime_at(tmp.path(), Arc::new(ManualClock::at(TEST_NOW)));
        let project = project_of(&rt, tmp.path(), "demo");
        let models = |harness: &str| BoardCall::Models { harness: harness.into(), refresh: true };
        let export = BoardCall::NativeSpecExport { slug: None };
        for role in [MemberRole::Chief, MemberRole::Counsel, MemberRole::Worker] {
            let member = member_on(&rt, &project, role.name(), role, "mock", None);
            let grant = grant_live(&rt, &member, None, role.name());
            for call in [BoardCall::Harnesses, models("mock"), models("missing"), export.clone()] {
                let result = rt.handle(Some(&grant), None, None, None, call);
                assert!(matches!(result, Err(BoardError::NotAllowed(_))), "{role:?}: {result:?}");
            }
        }
        let owner = |call| rt.handle(None, Some(&project.slug), None, None, call);
        assert!(matches!(owner(BoardCall::Harnesses), Ok(BoardReply::Harnesses { .. })));
        assert!(matches!(owner(models("mock")), Ok(BoardReply::Models { .. })));
        assert!(matches!(owner(export), Ok(BoardReply::NativeSpecExport { .. })));
    }

    #[tokio::test]
    async fn export_refuses_members_before_session_checks_or_updates() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, db_path) = file_runtime_at(tmp.path(), Arc::new(ManualClock::at(TEST_NOW)));
        let project = project_of(&rt, tmp.path(), "demo");
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "mock", None);
        let grant = grant_live(&rt, &chief, None, "chief");
        let ledger = rt.board.ledger();
        {
            let mut slots = rt.slots();
            let live = slots.get_mut(&PaneKey::own(chief.id)).unwrap().live.as_mut().unwrap();
            live.session_slot = Some((None, "mock".into()));
            live.named_by_the_agent = live.session_slot.clone();
        }
        let call = |session, request| rt.handle(Some(&grant), Some("missing"), Some(session), None, request);
        let export = || BoardCall::NativeSpecExport { slug: Some("missing".into()) };

        // This pane really records sessions on permitted reads.
        call("original", BoardCall::Show { tasks: None }).unwrap();
        let before = ledger.conversation_of(chief.id, None).unwrap();
        assert_eq!(before, Some(("mock".into(), "original".into())));
        assert!(matches!(call("replacement", export()), Err(BoardError::NotAllowed(_))));
        assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), before);

        // A mismatched imported session normally fails earlier than project and spec lookup.
        let imported = cf_ledger::ExternalSession {
            harness: "mock".into(),
            session_id: "imported".into(),
            locator: None,
            history_boundary: None,
            created_at_ms: TEST_NOW,
        };
        ledger.external_session_set(chief.id, &imported).unwrap();
        ledger.conversation_set(chief.id, None, "mock", "imported", TEST_NOW).unwrap();
        let before = ledger.conversation_of(chief.id, None).unwrap();
        assert!(matches!(call("other", BoardCall::Show { tasks: None }), Err(BoardError::Refused(_))));
        assert!(matches!(call("other", export()), Err(BoardError::NotAllowed(_))));
        assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), before);

        // Without a session, a permitted read reaches project lookup. Export must still stop earlier.
        let conn = rusqlite::Connection::open(db_path).unwrap();
        conn.execute("ALTER TABLE projects RENAME TO hidden_projects", []).unwrap();
        let read = |request| rt.handle(Some(&grant), None, None, None, request);
        assert!(matches!(read(BoardCall::Show { tasks: None }), Err(BoardError::Ledger(_))));
        assert!(matches!(read(export()), Err(BoardError::NotAllowed(_))));
    }

    #[tokio::test]
    async fn inbox_attaches_task_context_once_on_fresh_and_warm_reads_and_skips_blind_and_legacy_tasks() {
        for (role, blind, warm) in [
            (MemberRole::Worker, Some(false), false),
            (MemberRole::Worker, Some(false), true),
            (MemberRole::Designer, Some(false), true),
            (MemberRole::Worker, Some(true), false),
            (MemberRole::Worker, None, false),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let (rt, db_path) = file_runtime_at(tmp.path(), Arc::new(ManualClock::at(TEST_NOW)));
            let project = project_of(&rt, tmp.path(), "delivery");
            let chief = Caller::Member(member_on(&rt, &project, "chief", MemberRole::Chief, "mock", None));
            let assignee = member_on(&rt, &project, "member", role, "mock", None);
            let task = rt
                .board
                .task_new_given_with_options(
                    &Caller::Person,
                    &project,
                    "Build",
                    "Build it.",
                    &assignee.name,
                    None,
                    cf_engine::TaskNewOptions { blind: blind.unwrap_or_default(), ..Default::default() },
                )
                .unwrap();
            if blind.is_none() {
                rt.board.ledger().task_clear_blind_for_test(task.id).unwrap();
            }
            rt.board
                .native_spec_create(
                    &chief,
                    &project,
                    &NativeSpecCreateInput {
                        slug: "delivery-spec",
                        title: "Delivery",
                        priority: NativeSpecPriority::High,
                        objective: "Private objective",
                        body_md: "## Contract\nFull details",
                        milestones: &[],
                        criteria: &[],
                    },
                )
                .unwrap();
            rt.board.native_spec_link_task(&chief, &project, "delivery-spec", task.id).unwrap();
            let mem = prior_verdict(&rt, &project);
            rt.board.native_spec_link_memory(&chief, &project, "delivery-spec", mem.seq).unwrap();
            let scope = role.takes_tasks().then_some(task.id);
            let grant = grant_live(&rt, &assignee, scope, "delivery");
            let key = PaneKey { member: assignee.id, task: scope };
            {
                let mut slots = rt.slots();
                let live = slots.get_mut(&key).unwrap().live.as_mut().unwrap();
                live.has_read = warm;
                live.supports_mcp = warm;
            }

            // Make even the first link lookup fail on blind/legacy delivery or any replay.
            let hide_links = || {
                let conn = rusqlite::Connection::open(&db_path).unwrap();
                conn.execute("ALTER TABLE spec_task_links RENAME TO hidden_links", []).unwrap();
                assert!(rt.board.ledger().task_spec_ids(project.id, task.id).is_err());
            };
            let allowed = blind == Some(false);
            if !allowed {
                hide_links();
            }
            let inbox = || rt.handle(Some(&grant), None, None, None, BoardCall::Inbox).unwrap();
            let BoardReply::Inbox { messages, standing, again: false, .. } = inbox() else {
                panic!("expected first task delivery");
            };
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].kind, cf_proto::MessageKind::Task);
            if allowed {
                let context = standing.as_deref().unwrap();
                assert_eq!(context.matches("Linked spec context").count(), 1);
                assert!(context.contains(if warm {
                    "`spec_get` with `section`"
                } else {
                    "`cf4 spec get <slug> --section \"<heading>\"`"
                }));
                assert!(context.contains("Sections: Contract"));
                for expected in ["delivery-spec", "Private objective", "PRIOR VERDICT"] {
                    assert!(context.contains(expected), "{context}");
                }
                assert!(!context.contains("Full details"));
                hide_links();
            } else {
                assert_eq!(standing, None);
            }
            let BoardReply::Inbox { standing: replay, again: true, .. } = inbox() else {
                panic!("expected a same-turn replay");
            };
            assert_eq!(replay, standing);
        }
    }

    #[tokio::test]
    async fn inbox_receipts_are_project_incarnation_scoped_and_purged_on_project_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, _db_path) = file_runtime_at(tmp.path(), Arc::new(ManualClock::at(TEST_NOW)));
        let shared = tmp.path().join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let p1 = rt.board.ledger().project_add("one", "One", &shared.display().to_string(), TEST_NOW).unwrap();
        let p2 = rt.board.ledger().project_add("two", "Two", &shared.display().to_string(), TEST_NOW + 1).unwrap();

        // Project 1: Worker reads a spec-linked task via a durable op_id with project omitted.
        let chief1 = Caller::Member(member_on(&rt, &p1, "chief1", MemberRole::Chief, "mock", None));
        let worker1 = member_on(&rt, &p1, "worker1", MemberRole::Worker, "mock", None);
        let task =
            rt.board.task_new_given(&Caller::Person, &p1, "Secret Task", "Build p1 task.", &worker1.name).unwrap();
        rt.board
            .native_spec_create(
                &chief1,
                &p1,
                &NativeSpecCreateInput {
                    slug: "p1-spec",
                    title: "Project One Spec",
                    priority: NativeSpecPriority::High,
                    objective: "P1 SECRET OBJECTIVE",
                    body_md: "Details",
                    milestones: &[],
                    criteria: &[],
                },
            )
            .unwrap();
        rt.board.native_spec_link_task(&chief1, &p1, "p1-spec", task.id).unwrap();
        let mem1 = prior_verdict(&rt, &p1);
        rt.board.native_spec_link_memory(&chief1, &p1, "p1-spec", mem1.seq).unwrap();

        let worker1_grant = grant_live(&rt, &worker1, Some(task.id), "worker1");
        let op_id = "op-inbox-shared-uuid";
        let first = rt.handle(Some(&worker1_grant), None, None, Some(op_id), BoardCall::Inbox).unwrap();
        let BoardReply::Inbox { standing: Some(ref ctx), again: false, .. } = first else {
            panic!("expected first inbox with spec context: {first:?}");
        };
        assert!(ctx.contains("P1 SECRET OBJECTIVE") && ctx.contains("PRIOR VERDICT"), "{ctx}");

        // Same-op replay within project 1 returns the exact saved receipt.
        let replayed = rt.handle(Some(&worker1_grant), None, None, Some(op_id), BoardCall::Inbox).unwrap();
        assert_eq!(replayed, first);

        // The receipt lives under p1's incarnation scope, never an unscoped member key.
        let unscoped = format!("m:{}:t:{}", worker1.id, task.id);
        let scoped = cf_ledger::project_incarnation_receipt_scope(&p1, &unscoped);
        assert!(rt.board.ledger().operation_receipt_get(&unscoped, op_id).unwrap().is_none());
        assert!(rt.board.ledger().operation_receipt_get(&scoped, op_id).unwrap().is_some());

        // Remove project 1: its inbox receipt (with serialized spec/memory) is purged immediately.
        let old_worker_id = worker1.id;
        rt.handle(None, Some(&p1.slug), None, None, BoardCall::ProjectRemove).unwrap();
        assert!(rt.board.ledger().operation_receipt_get(&scoped, op_id).unwrap().is_none());

        // Same-folder project 2 adds a Chief and Worker, reusing the exact freed Worker row ID:
        // calling Inbox with the same op_id and project omitted MUST NOT replay project 1's data.
        let _chief2 = member_on(&rt, &p2, "chief2", MemberRole::Chief, "mock", None);
        let worker2 = member_on(&rt, &p2, "worker2", MemberRole::Worker, "mock", None);
        assert_eq!(worker2.id, old_worker_id, "SQLite should reuse the freed Worker row ID");
        let worker2_grant = grant_live(&rt, &worker2, None, "worker2");
        let BoardReply::Inbox { messages, standing, again, .. } =
            rt.handle(Some(&worker2_grant), None, None, Some(op_id), BoardCall::Inbox).unwrap()
        else {
            panic!("expected project 2 inbox reply");
        };
        assert!(messages.is_empty(), "worker2 (id={}, old={old_worker_id}) received foreign messages", worker2.id);
        assert!(
            standing.as_deref().is_none_or(|s| !s.contains("P1 SECRET OBJECTIVE") && !s.contains("PRIOR VERDICT")),
            "cross-project inbox receipt leaked: {standing:?}"
        );
        assert!(!again);
    }

    #[tokio::test]
    async fn native_specs_dispatch_receipts_blind_isolation_and_browser_invariants() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime_with(
            tmp.path(),
            Arc::new(ManualClock::at(TEST_NOW)),
            vec![Arc::new(cf_harness::Claude), Arc::new(cf_harness::Codex)],
        );
        let project = project_of(&rt, tmp.path(), "demo");
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "claude", None);
        let architect = member_on(&rt, &project, "architect", MemberRole::Architect, "claude", None);
        let counsel = member_on(&rt, &project, "counsel", MemberRole::Counsel, "claude", None);
        let reviewer = member_on(&rt, &project, "r1", MemberRole::Reviewer, "codex", None);
        let worker = member_on(&rt, &project, "w1", MemberRole::Worker, "codex", None);

        let chief_grant = grant_live(&rt, &chief, None, "chief");
        let architect_grant = grant_live(&rt, &architect, None, "architect");
        let counsel_grant = grant_live(&rt, &counsel, None, "counsel");

        // Create spec via op_id and verify idempotent replay.
        let create_call = BoardCall::NativeSpecCreate {
            slug: "native-specs".into(),
            title: "Native Specs".into(),
            priority: NativeSpecPriority::High,
            objective: "Store specs on host".into(),
            body_md: "# SECRET DETAILS".into(),
            milestones: vec![cf_proto::SpecMilestoneView {
                id: "m1".into(),
                title: "Phase 1".into(),
                status: "done".into(),
                summary: Some("Private status".into()),
            }],
            criteria: vec![SpecCriterionInput { seq: None, text: "Isolated per project".into() }],
        };
        let first = rt.handle(Some(&chief_grant), None, None, Some("op-spec-1"), create_call.clone()).unwrap();
        let replay = rt.handle(Some(&chief_grant), None, None, Some("op-spec-1"), create_call).unwrap();
        assert_eq!(first, replay);

        let _ = rt
            .handle(
                Some(&chief_grant),
                None,
                None,
                Some("op-acc-1"),
                BoardCall::NativeSpecCriterionAccept { slug: "native-specs".into(), seq: 1, accepted: true },
            )
            .unwrap();
        let _ = rt
            .handle(
                Some(&chief_grant),
                None,
                None,
                Some("op-pause-1"),
                BoardCall::NativeSpecSetStatus { slug: "native-specs".into(), status: NativeSpecStatus::Paused },
            )
            .unwrap();

        // Seed memory & link to native-specs.
        let mem = prior_verdict(&rt, &project);
        let _ = rt
            .handle(
                Some(&chief_grant),
                None,
                None,
                Some("op-link-mem"),
                BoardCall::NativeSpecLinkMemory {
                    slug: "native-specs".into(),
                    handle: cf_proto::memory::memory_label(mem.seq),
                },
            )
            .unwrap();

        // An Architect cannot modify specs.
        assert!(matches!(
            rt.handle(
                Some(&architect_grant),
                None,
                None,
                None,
                BoardCall::NativeSpecCriterionAccept { slug: "native-specs".into(), seq: 1, accepted: false },
            ),
            Err(BoardError::NotAllowed(_))
        ));

        // Blind task caller: denied list/export/writes, Authenticated browser, AND unlinked/missing
        // NativeSpecGet with identical content-free NotAllowed (zero oracle!).
        let blind_task =
            rt.board.ledger().task_add_with_blind(project.id, "Blind review", "b", true, TEST_NOW).unwrap();
        rt.board.ledger().task_set_assignee(blind_task.id, Some(reviewer.id), TEST_NOW).unwrap();
        rt.board.ledger().task_set_state(blind_task.id, TaskState::Working, TEST_NOW).unwrap();
        let blind_grant = grant_live(&rt, &reviewer, Some(blind_task.id), "blind");

        for denied in [
            BoardCall::NativeSpecList { status: None },
            BoardCall::NativeSpecExport { slug: None },
            BoardCall::NativeSpecSetStatus { slug: "native-specs".into(), status: NativeSpecStatus::Paused },
            BoardCall::NativeSpecCriterionAccept { slug: "native-specs".into(), seq: 1, accepted: false },
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
            BoardCall::BrowserDiagnose {
                target: BrowserTarget::Authenticated,
                kind: BrowserDiagnosticKind::LighthousePerformanceSeo,
                url: None,
            },
            BoardCall::BrowserDiagnose {
                target: BrowserTarget::Isolated,
                kind: BrowserDiagnosticKind::LighthousePerformanceSeo,
                url: None,
            },
            BoardCall::BrowserDiagnose {
                target: BrowserTarget::Isolated,
                kind: BrowserDiagnosticKind::InternalTraceMetrics,
                url: Some("http://127.0.0.1:4000".into()),
            },
        ] {
            assert!(
                matches!(rt.handle(Some(&blind_grant), None, None, None, denied), Err(BoardError::NotAllowed(_))),
                "blind caller must be denied"
            );
        }

        let err_unlinked = rt
            .handle(Some(&blind_grant), None, None, None, BoardCall::NativeSpecGet { slug: "native-specs".into() })
            .unwrap_err();
        let err_missing = rt
            .handle(Some(&blind_grant), None, None, None, BoardCall::NativeSpecGet { slug: "no-such-spec".into() })
            .unwrap_err();
        assert!(matches!(err_unlinked, BoardError::NotAllowed(_)));
        assert_eq!(err_unlinked.to_string(), err_missing.to_string());

        // Link blind_task to native-specs -> blind caller receives strictly allowlisted neutral view ONLY.
        let _ = rt
            .handle(
                Some(&chief_grant),
                None,
                None,
                Some("op-link-blind"),
                BoardCall::NativeSpecLinkTask {
                    slug: "native-specs".into(),
                    task_id: cf_proto::board::task_label(blind_task.id),
                },
            )
            .unwrap();
        let BoardReply::NativeSpec { spec } = rt
            .handle(Some(&blind_grant), None, None, None, BoardCall::NativeSpecGet { slug: "native-specs".into() })
            .unwrap()
        else {
            panic!("expected NativeSpec");
        };
        assert!(spec.blind_projected);
        assert_eq!(spec.slug, "native-specs");
        assert_eq!(spec.title, "Native Specs");
        assert_eq!(spec.objective, "Store specs on host");
        assert_eq!(spec.body_md, "");
        assert!(spec.milestones.is_empty());
        assert_eq!(spec.status, NativeSpecStatus::Active);
        assert_eq!(spec.priority, NativeSpecPriority::Medium);
        assert_eq!(spec.created_at_ms, 0);
        assert_eq!(spec.updated_at_ms, 0);
        assert_eq!(spec.progress, cf_proto::SpecProgressView::default());
        assert!(!spec.criteria[0].accepted);
        assert_eq!(spec.criteria[0].accepted_by, None);
        assert_eq!(spec.criteria[0].updated_at_ms, 0);
        assert!(spec.linked_tasks.is_empty());
        assert!(spec.linked_memory.is_empty());

        // Pre-upgrade blind=NULL task calling NativeSpecGet gets empty linked_memory.
        let legacy_task = rt.board.ledger().task_add(project.id, "Legacy", "b", TEST_NOW).unwrap();
        rt.board.ledger().task_clear_blind_for_test(legacy_task.id).unwrap();
        rt.board.ledger().task_set_assignee(legacy_task.id, Some(worker.id), TEST_NOW).unwrap();
        rt.board.ledger().task_set_state(legacy_task.id, TaskState::Working, TEST_NOW).unwrap();
        let legacy_grant = grant_live(&rt, &worker, Some(legacy_task.id), "legacy");
        let BoardReply::NativeSpec { spec: legacy_spec } = rt
            .handle(Some(&legacy_grant), None, None, None, BoardCall::NativeSpecGet { slug: "native-specs".into() })
            .unwrap()
        else {
            panic!("expected NativeSpec");
        };
        assert!(!legacy_spec.blind_projected);
        assert!(legacy_spec.linked_memory.is_empty());

        // Counsel is refused BrowserRun / BrowserDiagnose with NotAllowed.
        assert!(matches!(
            rt.handle(
                Some(&counsel_grant),
                None,
                None,
                None,
                BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
            ),
            Err(BoardError::NotAllowed(_))
        ));

        // BrowserRun/BrowserDiagnose execute OUTSIDE `self.turn`, NEVER write/replay operation_receipts
        // even with manual `op_id`, NEVER rearm failed_starts, NEVER touch board change, NEVER persist session.
        rt.slots().entry(PaneKey::own(chief.id)).or_default().failed_starts = 2;
        let change_before = rt.all_changed();
        let chief_scope = format!("member:{}", chief.id);
        // Pre-seed a receipt under `manual-browser-op-1`: BrowserRun MUST ignore it (never replay!).
        rt.board
            .ledger()
            .operation_receipt_put(
                &chief_scope,
                "manual-browser-op-1",
                "sentinel-digest",
                "{\"reply\":\"ok\"}",
                TEST_NOW,
            )
            .unwrap();

        let _hold_turn = rt.turn.lock().unwrap();
        let rt_bg = Arc::clone(&rt);
        let chief_grant_bg = chief_grant.clone();
        let (run_res, diag_res) = std::thread::spawn(move || {
            let r1 = rt_bg.handle(
                Some(&chief_grant_bg),
                None,
                Some("fake-session-should-not-persist"),
                Some("manual-browser-op-1"),
                BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
            );
            let r2 = rt_bg.handle(
                Some(&chief_grant_bg),
                None,
                Some("fake-session-should-not-persist"),
                Some("manual-browser-op-2"),
                BoardCall::BrowserDiagnose {
                    target: BrowserTarget::Isolated,
                    kind: BrowserDiagnosticKind::InternalTraceMetrics,
                    url: None,
                },
            );
            (r1, r2)
        })
        .join()
        .unwrap();
        drop(_hold_turn);

        assert!(matches!(run_res, Err(BoardError::Refused(_))));
        assert!(matches!(diag_res, Err(BoardError::Refused(_))));
        assert!(
            rt.board.ledger().operation_receipt_get(&chief_scope, "manual-browser-op-2").unwrap().is_none(),
            "BrowserDiagnose must never write an operation receipt"
        );
        let slot = rt.slots();
        let chief_slot = slot.get(&PaneKey::own(chief.id)).unwrap();
        assert_eq!(chief_slot.failed_starts, 2);
        assert_eq!(chief_slot.live.as_ref().unwrap().named_by_the_agent, None);
        drop(slot);
        assert_eq!(rt.all_changed(), change_before);

        // Archived project: refuses Person writes and agent reads, while allowing Person read/export.
        rt.board.ledger().project_set_archived(project.id, Some(TEST_NOW + 1)).unwrap();
        assert!(matches!(
            rt.handle(
                None,
                Some(&project.slug),
                None,
                Some("op-arch-write"),
                BoardCall::NativeSpecSetStatus { slug: "native-specs".into(), status: NativeSpecStatus::Active },
            ),
            Err(BoardError::Refused(_))
        ));
        assert!(matches!(
            rt.handle(Some(&chief_grant), None, None, None, BoardCall::NativeSpecList { status: None }),
            Err(BoardError::NotAllowed(_))
        ));
        assert!(matches!(
            rt.handle(None, Some(&project.slug), None, None, BoardCall::NativeSpecExport { slug: None }),
            Ok(BoardReply::NativeSpecExport { .. })
        ));
    }

    /// `m-4662` #1 through the host: a task of a paused spec, given but not yet read, leaves the
    /// delivery pass with nothing to bring; Resume and Unlink each give it again and wake
    /// delivery; removing the project deletes its specs.
    #[tokio::test]
    async fn a_paused_spec_holds_its_tasks_from_delivery_until_resumed_or_unlinked() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(TEST_NOW)), vec![Arc::new(cf_harness::Claude)]);
        let project = project_of(&rt, tmp.path(), "paused");
        let _chief = member_on(&rt, &project, "chief", MemberRole::Chief, "claude", None);
        let worker = member_on(&rt, &project, "w1", MemberRole::Worker, "claude", None);
        let person = |call: BoardCall| rt.handle(None, Some(&project.slug), None, None, call).unwrap();
        let set_status = |status| BoardCall::NativeSpecSetStatus { slug: "held".into(), status };
        // Whether delivery was woken since last asked: takes the one permit `Notify` keeps.
        let woken = || {
            let mut notified = std::pin::pin!(rt.wake.notified());
            notified.as_mut().enable()
        };

        person(BoardCall::NativeSpecCreate {
            slug: "held".into(),
            title: "Held".into(),
            priority: NativeSpecPriority::High,
            objective: "Hold its work while paused.".into(),
            body_md: String::new(),
            milestones: vec![],
            criteria: vec![],
        });
        let task = rt.board.task_new_given(&Caller::Person, &project, "Build", "Build it.", "w1").unwrap();
        let key = PaneKey { member: worker.id, task: Some(task.id) };
        assert!(rt.next_unread(key).is_some());
        let label = cf_proto::board::task_label(task.id);
        person(BoardCall::NativeSpecLinkTask { slug: "held".into(), task_id: label.clone() });

        let state = || rt.board.ledger().task(task.id).unwrap().unwrap().state;
        for release in [
            set_status(NativeSpecStatus::Active),
            BoardCall::NativeSpecUnlinkTask { slug: "held".into(), task_id: label.clone() },
        ] {
            person(set_status(NativeSpecStatus::Paused));
            assert_eq!(state(), TaskState::Lined);
            assert_eq!(rt.next_unread(key), None);
            assert!(!rt.board.ledger().members_with_unread().unwrap().contains(&worker.id));
            rt.deliver();
            assert!(rt.slots().get(&key).is_none_or(|slot| slot.live.is_none()), "nothing is started for it");
            woken();

            person(release);
            assert!(woken(), "the release wakes delivery");
            assert_eq!(state(), TaskState::Queued);
            assert!(rt.next_unread(key).is_some(), "the delivery pass has it to bring");
        }

        person(BoardCall::ProjectRemove);
        assert!(rt.board.ledger().specs_list(project.id, None).unwrap().is_empty());
    }

    /// A malformed memory handle is refused with a fixed message that never repeats the input.
    #[tokio::test]
    async fn a_malformed_memory_handle_is_refused_without_being_repeated() {
        const CANARY: &str = "PRIVATE_HANDLE_CANARY";
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(TEST_NOW)), vec![Arc::new(cf_harness::Claude)]);
        let project = project_of(&rt, tmp.path(), "handles");
        let person = |call: BoardCall| rt.handle(None, Some(&project.slug), None, None, call);
        person(BoardCall::NativeSpecCreate {
            slug: "linked".into(),
            title: "Linked".into(),
            priority: NativeSpecPriority::Low,
            objective: String::new(),
            body_md: String::new(),
            milestones: vec![],
            criteria: vec![],
        })
        .unwrap();
        for call in [
            BoardCall::NativeSpecLinkMemory { slug: "linked".into(), handle: CANARY.into() },
            BoardCall::NativeSpecUnlinkMemory { slug: "linked".into(), handle: CANARY.into() },
        ] {
            let err = person(call).unwrap_err();
            assert!(matches!(&err, BoardError::Refused(text) if text == "invalid memory handle (expected M-<n>)"));
            assert!(!err.to_string().contains(CANARY), "{err}");
        }
    }

    /// `T-1549` Blocker 1 end-to-end host dispatch test: invalid UTF-8 bytes in an unlinked spec's
    /// `milestones_json` or a linked spec's `body_md`/`accepted_by` MUST NOT break uniform
    /// `NotAllowed` or blind `NativeSpecGet` neutral projection through `BoardRuntime::handle`.
    #[tokio::test]
    async fn t1549_blind_spec_get_host_dispatch_ignores_corrupted_non_allowlisted_columns() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, db_path) = file_runtime_at(tmp.path(), Arc::new(ManualClock::at(TEST_NOW)));
        let project = project_of(&rt, tmp.path(), "blindcorrupt");
        let reviewer = member_on(&rt, &project, "r1", MemberRole::Reviewer, "mock", None);

        let blind_task =
            rt.board.ledger().task_add_with_blind(project.id, "Blind check", "neutral", true, TEST_NOW).unwrap();
        rt.board.ledger().task_set_assignee(blind_task.id, Some(reviewer.id), TEST_NOW).unwrap();
        rt.board.ledger().task_set_state(blind_task.id, TaskState::Working, TEST_NOW).unwrap();
        let blind_grant = grant_live(&rt, &reviewer, Some(blind_task.id), "blind-corrupt");

        // Create both linked and unlinked specs, accept criterion 1 on the linked spec.
        rt.handle(
            None,
            Some(&project.slug),
            None,
            Some("op-linked"),
            BoardCall::NativeSpecCreate {
                slug: "linked-spec".into(),
                title: "Linked".into(),
                priority: NativeSpecPriority::High,
                objective: "Neutral objective".into(),
                body_md: "Secret verdict".into(),
                milestones: vec![],
                criteria: vec![SpecCriterionInput { seq: None, text: "Neutral requirement".into() }],
            },
        )
        .unwrap();
        rt.handle(
            None,
            Some(&project.slug),
            None,
            Some("op-link-t"),
            BoardCall::NativeSpecLinkTask {
                slug: "linked-spec".into(),
                task_id: cf_proto::board::task_label(blind_task.id),
            },
        )
        .unwrap();
        rt.handle(
            None,
            Some(&project.slug),
            None,
            Some("op-accept-1"),
            BoardCall::NativeSpecCriterionAccept { slug: "linked-spec".into(), seq: 1, accepted: true },
        )
        .unwrap();
        rt.handle(
            None,
            Some(&project.slug),
            None,
            Some("op-unlinked"),
            BoardCall::NativeSpecCreate {
                slug: "unlinked-corrupt".into(),
                title: "Unlinked".into(),
                priority: NativeSpecPriority::Low,
                objective: "Other".into(),
                body_md: "Other secret".into(),
                milestones: vec![],
                criteria: vec![],
            },
        )
        .unwrap();

        // Corrupt non-allowlisted columns directly on the SQLite file.
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE project_specs SET milestones_json = CAST(X'FF' AS TEXT) WHERE project_id = ?1 AND slug = 'unlinked-corrupt'",
            [project.id],
        )
        .unwrap();
        conn.execute(
            "UPDATE project_specs SET body_md = CAST(X'FF' AS TEXT), milestones_json = CAST(X'FF' AS TEXT) \
             WHERE project_id = ?1 AND slug = 'linked-spec'",
            [project.id],
        )
        .unwrap();
        conn.execute(
            "UPDATE spec_criteria SET accepted_by = CAST(X'FF' AS TEXT) \
             WHERE spec_id = (SELECT id FROM project_specs WHERE project_id = ?1 AND slug = 'linked-spec')",
            [project.id],
        )
        .unwrap();
        drop(conn);

        // Unlinked corrupted spec returns identical uniform `NotAllowed` as a nonexistent slug.
        let err_unlinked = rt
            .handle(Some(&blind_grant), None, None, None, BoardCall::NativeSpecGet { slug: "unlinked-corrupt".into() })
            .unwrap_err();
        let err_missing = rt
            .handle(Some(&blind_grant), None, None, None, BoardCall::NativeSpecGet { slug: "no-such-spec".into() })
            .unwrap_err();
        assert_eq!(err_unlinked.to_string(), err_missing.to_string());
        assert!(matches!(err_unlinked, BoardError::NotAllowed(_)));

        // Linked spec with corrupted non-allowlisted columns still succeeds with neutral fields only.
        let BoardReply::NativeSpec { spec } = rt
            .handle(Some(&blind_grant), None, None, None, BoardCall::NativeSpecGet { slug: "linked-spec".into() })
            .unwrap()
        else {
            panic!("expected BoardReply::NativeSpec");
        };
        assert!(spec.blind_projected);
        assert_eq!(spec.slug, "linked-spec");
        assert_eq!(spec.title, "Linked");
        assert_eq!(spec.objective, "Neutral objective");
        assert!(spec.body_md.is_empty());
        assert!(spec.milestones.is_empty());
        assert_eq!(spec.criteria.len(), 1);
        assert_eq!(spec.criteria[0].seq, 1);
        assert_eq!(spec.criteria[0].text, "Neutral requirement");
        assert!(!spec.criteria[0].accepted);
        assert_eq!(spec.criteria[0].accepted_by, None);
    }
}
