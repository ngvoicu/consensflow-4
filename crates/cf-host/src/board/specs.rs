//! Native Specs `BoardCall::NativeSpec*` handler seam (`[NS-01]..[NS-05]` — Stream B seam).
//!
//! `board/dispatch.rs` delegates every `BoardCall::NativeSpec*` variant here so Stream B owns
//! all Native Specs host logic without touching `dispatch.rs` or Stream A files.

use std::path::Path;

use cf_engine::board::specs::SpecImportFiles;
use cf_engine::{BoardError, Caller, NativeSpecCreateInput, NativeSpecUpdateInput};
use cf_ledger::Project;
use cf_proto::memory::parse_memory_label;
use cf_proto::{BoardCall, BoardReply, SpecImportSource};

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
                let bundle =
                    board.ledger().read_snapshot(|| board.native_spec_export(caller, project, slug.as_deref()))?;
                Ok(BoardReply::NativeSpecExport { bundle })
            }
            BoardCall::NativeSpecImportPreview { source, collision, slugs } => {
                let load = |live: &Project| self.spec_import_files(live, source);
                let preview = board.native_spec_import_preview(caller, project, load, collision, &slugs)?;
                Ok(BoardReply::NativeSpecImportPreview { preview })
            }
            BoardCall::NativeSpecImportApply { source, collision, slugs } => {
                let load = |live: &Project| self.spec_import_files(live, source);
                let result = board.native_spec_import_apply(caller, project, load, collision, &slugs)?;
                Ok(BoardReply::NativeSpecImportApply { result })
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

    /// What an import of `source` into `project` reads: the uploaded bundle as it is, or the
    /// project's legacy specs folder (`folder`, else the one its settings name), read-only.
    fn spec_import_files(&self, project: &Project, source: SpecImportSource) -> Result<SpecImportFiles, BoardError> {
        match source {
            SpecImportSource::PortableBundle { files } => Ok(SpecImportFiles::portable(files)),
            SpecImportSource::LegacyFolder { folder } => {
                let folder = match folder {
                    Some(folder) => folder,
                    None => project.effective_specs(&self.board.ledger().app_specs()?).folder,
                };
                crate::specs::scan_legacy_specs(Path::new(&project.dir), &folder).map_err(BoardError::Refused)
            }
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
        SpecCriterionInput, SpecExportFile, SpecImportCollisionPolicy, TaskState,
    };
    use uuid::Uuid;

    use super::super::tests::{dummy_live_pane, file_runtime_at, make_runtime_with, member_on, project_of};
    use super::super::{PaneKey, GRANT_PREFIX};
    use super::*;
    use crate::specs::tests::{legacy_fixture, tree_sha256};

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

    #[tokio::test]
    async fn native_specs_dispatch_receipts_blind_isolation_and_browser_invariants() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime_with(
            tmp.path(),
            Arc::new(ManualClock::at(TEST_NOW)),
            vec![Arc::new(cf_harness::Claude), Arc::new(cf_harness::Codex)],
        );
        let project = project_of(&rt, tmp.path(), "demo");
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "claude", None, None);
        let lead1 = member_on(&rt, &project, "lead1", MemberRole::Lead, "claude", None, None);
        let counsel = member_on(&rt, &project, "counsel", MemberRole::Counsel, "claude", None, None);
        let reviewer = member_on(&rt, &project, "r1", MemberRole::Reviewer, "codex", None, None);
        let worker = member_on(&rt, &project, "w1", MemberRole::Worker, "codex", None, None);

        let chief_grant = grant_live(&rt, &chief, None, "chief");
        let lead1_grant = grant_live(&rt, &lead1, None, "lead1");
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
        let mem = rt
            .board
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
            .unwrap();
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

        // Lead without an open feature cannot modify specs.
        assert!(matches!(
            rt.handle(
                Some(&lead1_grant),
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
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "claude", None, None);
        let worker = member_on(&rt, &project, "w1", MemberRole::Worker, "claude", None, None);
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
        let task = rt.board.task_new_given(&Caller::Member(chief), &project, "Build", "Build it.", "w1").unwrap();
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
        let reviewer = member_on(&rt, &project, "r1", MemberRole::Reviewer, "mock", None, None);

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

    fn import_preview(source: SpecImportSource, slugs: &[&str]) -> BoardCall {
        BoardCall::NativeSpecImportPreview {
            source,
            collision: SpecImportCollisionPolicy::SkipExisting,
            slugs: slugs.iter().map(|slug| (*slug).to_owned()).collect(),
        }
    }

    fn import_apply(source: SpecImportSource, collision: SpecImportCollisionPolicy) -> BoardCall {
        BoardCall::NativeSpecImportApply { source, collision, slugs: Vec::new() }
    }

    fn previewed(reply: Result<BoardReply, BoardError>) -> cf_proto::SpecImportPreview {
        match reply {
            Ok(BoardReply::NativeSpecImportPreview { preview }) => preview,
            other => panic!("expected an import preview, got {other:?}"),
        }
    }

    fn applied(reply: Result<BoardReply, BoardError>) -> cf_proto::SpecImportResult {
        match reply {
            Ok(BoardReply::NativeSpecImportApply { result }) => result,
            other => panic!("expected an import result, got {other:?}"),
        }
    }

    /// `[NS-05]`: two projects in one folder each preview and import its untouched `.specs/`
    /// into their own specs; an `op_id` replays its import; a change in one project stays there.
    #[tokio::test]
    async fn projects_sharing_a_folder_import_its_untouched_legacy_specs_apart() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(TEST_NOW)), vec![Arc::new(cf_harness::Claude)]);
        let alpha = project_of(&rt, tmp.path(), "alpha");
        let beta = rt.board.ledger().project_add("beta", "beta", &alpha.dir, 1).unwrap();
        let folder = std::path::Path::new(&alpha.dir);
        legacy_fixture(&folder.join(".specs"));
        let untouched = tree_sha256(folder);
        let person = |project: &Project, op: Option<&str>, call| rt.handle(None, Some(&project.slug), None, op, call);
        let legacy = || SpecImportSource::LegacyFolder { folder: None };
        let skip = SpecImportCollisionPolicy::SkipExisting;

        let preview = previewed(person(&alpha, None, import_preview(legacy(), &[])));
        assert!(preview.valid && preview.skipped_private_history);
        assert_eq!(preview.source_label, "legacy folder .specs");
        let rows: Vec<_> =
            preview.specs.iter().map(|spec| (spec.slug.as_str(), spec.status, spec.already_exists)).collect();
        assert_eq!(rows, [("auth", NativeSpecStatus::Active, false), ("billing", NativeSpecStatus::Paused, false)]);
        assert_eq!(preview.specs[0].related_files, ["auth/archive/2026-12-01.md", "auth/research.md"]);
        assert!(preview.specs[0].warnings.iter().any(|w| w.starts_with("1 acceptance criterion was checked")));
        let unsupported: Vec<_> = preview.unsupported_files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(
            unsupported,
            ["assets/spec-runtime.js", "assets/spec-styles.css", "auth/SPEC.html", "billing/chart.png"]
        );
        assert_eq!(preview.total_files_scanned, 9, ".DS_Store is passed over");
        assert!(rt.board.ledger().specs_list(alpha.id, None).unwrap().is_empty(), "a preview stores nothing");

        let apply = import_apply(legacy(), skip);
        let first = person(&alpha, Some("op-import"), apply.clone()).unwrap();
        assert_eq!(
            person(&alpha, Some("op-import"), apply.clone()).unwrap(),
            first,
            "the same op_id replays its reply"
        );
        let result = applied(Ok(first));
        assert_eq!(result.imported_slugs, ["auth", "billing"]);
        assert_eq!(result.unsupported_files.len(), 4);
        assert_eq!(applied(person(&alpha, Some("op-import-again"), apply.clone())).skipped_slugs, ["auth", "billing"]);
        assert_eq!(rt.board.ledger().specs_list(alpha.id, None).unwrap().len(), 2);

        let explicit = SpecImportSource::LegacyFolder { folder: Some(".specs".into()) };
        let preview = previewed(person(&beta, None, import_preview(explicit.clone(), &["auth"])));
        assert_eq!(
            preview.specs.iter().map(|s| (s.slug.as_str(), s.already_exists)).collect::<Vec<_>>(),
            [("auth", false)]
        );
        assert_eq!(
            applied(person(&beta, Some("op-import-beta"), import_apply(explicit, skip))).imported_slugs,
            ["auth", "billing"]
        );

        person(
            &alpha,
            Some("op-pause"),
            BoardCall::NativeSpecSetStatus { slug: "auth".into(), status: NativeSpecStatus::Paused },
        )
        .unwrap();
        let get = |project: &Project| match person(project, None, BoardCall::NativeSpecGet { slug: "auth".into() }) {
            Ok(BoardReply::NativeSpec { spec }) => spec,
            other => panic!("expected a spec, got {other:?}"),
        };
        let (in_alpha, in_beta) = (get(&alpha), get(&beta));
        assert_eq!((in_alpha.status, in_beta.status), (NativeSpecStatus::Paused, NativeSpecStatus::Active));
        assert_eq!((&in_alpha.body_md, &in_alpha.criteria), (&in_beta.body_md, &in_beta.criteria));
        assert!(
            in_beta.body_md.contains("See [research](./research.md).") && in_beta.body_md.contains("### research.md")
        );
        assert!(in_beta.criteria.iter().all(|c| !c.accepted && !c.needs_recheck));
        assert_eq!(tree_sha256(folder), untouched, "preview and import leave every byte of the folder as it was");
    }

    /// `[NS-05]`: the person, the Chief and a Lead may import; Counsel, a worker and a `--blind`
    /// task may not; a folder outside the project, an empty source and an archived project are
    /// refused.
    #[tokio::test]
    async fn import_is_for_the_person_the_chief_and_a_lead_and_refused_where_it_cannot_apply() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime_with(
            tmp.path(),
            Arc::new(ManualClock::at(TEST_NOW)),
            vec![Arc::new(cf_harness::Claude), Arc::new(cf_harness::Codex)],
        );
        let project = project_of(&rt, tmp.path(), "gate");
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "claude", None, None);
        let lead = member_on(&rt, &project, "lead1", MemberRole::Lead, "claude", None, None);
        let counsel = member_on(&rt, &project, "counsel", MemberRole::Counsel, "claude", None, None);
        let worker = member_on(&rt, &project, "w1", MemberRole::Worker, "codex", None, None);
        let reviewer = member_on(&rt, &project, "r1", MemberRole::Reviewer, "codex", None, None);
        let blind_task = rt.board.ledger().task_add_with_blind(project.id, "Blind", "b", true, TEST_NOW).unwrap();
        rt.board.ledger().task_set_assignee(blind_task.id, Some(reviewer.id), TEST_NOW).unwrap();
        rt.board.ledger().task_set_state(blind_task.id, TaskState::Working, TEST_NOW).unwrap();
        let grants = [
            grant_live(&rt, &chief, None, "chief"),
            grant_live(&rt, &lead, None, "lead"),
            grant_live(&rt, &counsel, None, "counsel"),
            grant_live(&rt, &worker, None, "worker"),
            grant_live(&rt, &reviewer, Some(blind_task.id), "blind"),
        ];
        let [chief_grant, lead_grant, counsel_grant, worker_grant, blind_grant] = &grants;
        let legacy = || SpecImportSource::LegacyFolder { folder: None };
        let bundle = || SpecImportSource::PortableBundle {
            files: vec![SpecExportFile { path: "gate/SPEC.md".into(), content: "# Gate".into() }],
        };
        let skip = SpecImportCollisionPolicy::SkipExisting;
        let member = |grant: &str, call| rt.handle(Some(grant), None, None, None, call);
        let person = |op: Option<&str>, call| rt.handle(None, Some(&project.slug), None, op, call);

        for grant in [counsel_grant, worker_grant, blind_grant] {
            for call in [import_preview(bundle(), &[]), import_apply(bundle(), skip)] {
                assert!(matches!(member(grant, call), Err(BoardError::NotAllowed(_))), "{grant} must be denied");
            }
        }
        assert!(rt.board.ledger().specs_list(project.id, None).unwrap().is_empty());

        // The Chief and a Lead preview; with no `.specs/` yet, the preview says so and nothing applies.
        for grant in [chief_grant, lead_grant] {
            let preview = previewed(member(grant, import_preview(legacy(), &[])));
            assert!(!preview.valid && preview.specs.is_empty() && preview.skipped_private_history);
            assert_eq!(preview.warnings, ["legacy specs folder does not exist"]);
        }
        let nothing = member(chief_grant, import_apply(legacy(), skip)).unwrap_err();
        assert_eq!(
            nothing.to_string(),
            BoardError::Refused("nothing to import: legacy specs folder does not exist".into()).to_string()
        );
        assert!(
            matches!(member(lead_grant, import_apply(bundle(), skip)), Err(BoardError::NotAllowed(_))),
            "a Lead without a feature"
        );
        assert_eq!(applied(member(chief_grant, import_apply(bundle(), skip))).imported_slugs, ["gate"]);

        for folder in ["../outside", "con", "docs\\specs"] {
            let source = SpecImportSource::LegacyFolder { folder: Some(folder.into()) };
            assert!(matches!(person(None, import_preview(source, &[])), Err(BoardError::Refused(_))), "{folder}");
        }
        assert!(matches!(person(None, import_preview(bundle(), &["other"])), Err(BoardError::Refused(_))));

        rt.board.ledger().project_set_archived(project.id, Some(TEST_NOW + 1)).unwrap();
        assert!(previewed(person(None, import_preview(bundle(), &[]))).specs[0].already_exists);
        assert!(matches!(person(Some("op-archived"), import_apply(bundle(), skip)), Err(BoardError::Refused(_))));
    }

    /// `[NS-05]` with `m-4662` #1 through the host: an overwriting import that pauses a spec holds
    /// its given task from delivery, and one that makes it active again releases the task and
    /// wakes delivery.
    #[tokio::test]
    async fn an_overwriting_import_holds_and_releases_a_spec_s_tasks_through_delivery() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(TEST_NOW)), vec![Arc::new(cf_harness::Claude)]);
        let project = project_of(&rt, tmp.path(), "overwrite");
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "claude", None, None);
        let worker = member_on(&rt, &project, "w1", MemberRole::Worker, "claude", None, None);
        let person = |call: BoardCall| rt.handle(None, Some(&project.slug), None, None, call);
        let bundle = |status: &str| SpecImportSource::PortableBundle {
            files: vec![SpecExportFile {
                path: "held/SPEC.md".into(),
                content: format!("---\nid: held\nstatus: {status}\n---\n# Held\n"),
            }],
        };
        let overwrite = SpecImportCollisionPolicy::OverwriteExisting;
        let woken = || {
            let mut notified = std::pin::pin!(rt.wake.notified());
            notified.as_mut().enable()
        };

        assert_eq!(
            applied(person(import_apply(bundle("active"), SpecImportCollisionPolicy::SkipExisting))).imported_slugs,
            ["held"]
        );
        let task = rt.board.task_new_given(&Caller::Member(chief), &project, "Build", "Build it.", "w1").unwrap();
        let key = PaneKey { member: worker.id, task: Some(task.id) };
        person(BoardCall::NativeSpecLinkTask { slug: "held".into(), task_id: cf_proto::board::task_label(task.id) })
            .unwrap();
        let state = || rt.board.ledger().task(task.id).unwrap().unwrap().state;
        assert!(rt.next_unread(key).is_some());

        assert_eq!(applied(person(import_apply(bundle("paused"), overwrite))).overwritten_slugs, ["held"]);
        assert_eq!(state(), TaskState::Lined);
        assert_eq!(rt.next_unread(key), None);
        rt.deliver();
        assert!(rt.slots().get(&key).is_none_or(|slot| slot.live.is_none()), "nothing is started for it");
        woken();

        assert_eq!(applied(person(import_apply(bundle("active"), overwrite))).overwritten_slugs, ["held"]);
        assert!(woken(), "the release wakes delivery");
        assert_eq!(state(), TaskState::Queued);
        assert!(rt.next_unread(key).is_some(), "the delivery pass has it to bring");
    }
}
