//! Project-scoped Native Specs domain rules, derived progress, portable Markdown export,
//! transactional Lead feature-scope & archive enforcement, and strictly allowlisted `--blind`
//! projection (`[NS-01]..[NS-04]`).
//!
//! Stream B owns this module cleanly without touching `cf-host/src/server.rs` or Stream A modules.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use cf_ledger::{
    decode_spec_milestones, encode_spec_milestones, LedgerError, Member, NewProjectSpec, Party, Project, ProjectSpec,
    SpecCriterion, SpecCriterionInputRow, Task, UpdateProjectSpec,
};
use cf_proto::board::{task_label, PERSON};
use cf_proto::memory::memory_label;
use cf_proto::{
    check_native_spec_slug, MemberRole, NativeSpecPriority, NativeSpecStatus, NativeSpecSummary, NativeSpecView,
    SpecCriterionInput, SpecCriterionView, SpecExportBundle, SpecExportFile, SpecLinkedMemoryView, SpecLinkedTaskView,
    SpecMilestoneView, SpecProgressView, TaskState,
};

use super::{refused, Board, BoardError, Caller};

/// Uniform content-free refusal used for all blind-task Native Spec denials so callers gain zero
/// slug-existence or task-link oracle (`B2`, `m-4662` #3).
const BLIND_SPEC_DENIED: &str =
    "blind tasks are isolated to their own task and cannot access other tasks, memory, or history";

/// Input for [`Board::native_spec_create`].
#[derive(Debug, Clone)]
pub struct NativeSpecCreateInput<'a> {
    pub slug: &'a str,
    pub title: &'a str,
    pub priority: NativeSpecPriority,
    pub objective: &'a str,
    pub body_md: &'a str,
    pub milestones: &'a [SpecMilestoneView],
    pub criteria: &'a [SpecCriterionInput],
}

/// Input for [`Board::native_spec_update`].
#[derive(Debug, Clone, Default)]
pub struct NativeSpecUpdateInput<'a> {
    pub title: Option<&'a str>,
    pub priority: Option<NativeSpecPriority>,
    pub objective: Option<&'a str>,
    pub body_md: Option<&'a str>,
    pub milestones: Option<&'a [SpecMilestoneView]>,
    pub criteria: Option<&'a [SpecCriterionInput]>,
    pub recheck_seqs: &'a [u32],
}

/// Produces a strictly allowlisted neutral `--blind` projection of a [`NativeSpecView`]:
/// preserves ONLY `slug`, `title`, `objective`, neutral criteria `(seq, text)` (with all
/// acceptance/recheck/timestamp metadata zeroed), and `blind_projected: true`, while clearing
/// `body_md`, `milestones`, `linked_tasks`, `linked_memory`, lifecycle `status`/`priority`,
/// timestamps, and all `progress` counters (`m-4662` #3).
pub fn project_spec_blind(spec: NativeSpecView) -> NativeSpecView {
    let criteria = spec
        .criteria
        .into_iter()
        .map(|c| SpecCriterionView {
            seq: c.seq,
            text: c.text,
            accepted: false,
            accepted_by: None,
            accepted_at_ms: None,
            needs_recheck: false,
            updated_at_ms: 0,
        })
        .collect();
    NativeSpecView {
        slug: spec.slug,
        title: spec.title,
        status: NativeSpecStatus::Active,
        priority: NativeSpecPriority::Medium,
        objective: spec.objective,
        body_md: String::new(),
        milestones: Vec::new(),
        criteria,
        linked_tasks: Vec::new(),
        linked_memory: Vec::new(),
        progress: SpecProgressView::default(),
        created_at_ms: 0,
        updated_at_ms: 0,
        blind_projected: true,
    }
}

fn require_spec_writer(caller: &Caller) -> Result<(), BoardError> {
    match caller {
        Caller::Person => Ok(()),
        Caller::Member(member) if matches!(member.role, MemberRole::Chief | MemberRole::Lead) => Ok(()),
        Caller::Member(_) => {
            Err(BoardError::NotAllowed("only the user, the Chief, or a Lead may modify project specs".to_owned()))
        }
    }
}

fn require_spec_exporter(caller: &Caller) -> Result<(), BoardError> {
    match caller {
        Caller::Person => Ok(()),
        Caller::Member(member) if matches!(member.role, MemberRole::Chief | MemberRole::Lead) => Ok(()),
        Caller::Member(_) => {
            Err(BoardError::NotAllowed("only the user, the Chief, or a Lead may export project specs".to_owned()))
        }
    }
}

fn require_same_project(caller: &Caller, project: &Project) -> Result<(), BoardError> {
    if let Caller::Member(member) = caller {
        if member.project_id != project.id {
            return Err(BoardError::NotAllowed("a team member may only access its own project's specs".to_owned()));
        }
    }
    Ok(())
}

fn parse_milestones(raw: &str) -> Vec<SpecMilestoneView> {
    decode_spec_milestones(raw)
}

fn criterion_view(row: SpecCriterion) -> SpecCriterionView {
    SpecCriterionView {
        seq: row.seq,
        text: row.text,
        accepted: row.accepted,
        accepted_by: row.accepted_by,
        accepted_at_ms: row.accepted_at_ms,
        needs_recheck: row.needs_recheck,
        updated_at_ms: row.updated_at_ms,
    }
}

fn compute_progress(criteria: &[SpecCriterion], linked_tasks: &[SpecLinkedTaskView]) -> SpecProgressView {
    let mut progress = SpecProgressView {
        criteria_total: u32::try_from(criteria.len()).unwrap_or(u32::MAX),
        criteria_accepted: u32::try_from(criteria.iter().filter(|c| c.accepted && !c.needs_recheck).count())
            .unwrap_or(u32::MAX),
        criteria_recheck: u32::try_from(criteria.iter().filter(|c| c.needs_recheck).count()).unwrap_or(u32::MAX),
        tasks_total: u32::try_from(linked_tasks.len()).unwrap_or(u32::MAX),
        tasks_finished: 0,
        tasks_active: 0,
        tasks_cancelled: 0,
    };
    for task in linked_tasks {
        match task.state {
            TaskState::Finished | TaskState::Checked => progress.tasks_finished += 1,
            TaskState::Cancelled => progress.tasks_cancelled += 1,
            _ => progress.tasks_active += 1,
        }
    }
    progress
}

fn render_portable_spec_md(spec: &ProjectSpec, criteria: &[SpecCriterion]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "---");
    let _ = writeln!(out, "id: {}", spec.slug);
    let _ = writeln!(out, "title: {:?}", spec.title);
    let _ = writeln!(out, "status: {}", spec.status.word());
    let _ = writeln!(out, "priority: {}", spec.priority.word());
    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "# {}\n", spec.title);
    if !spec.objective.trim().is_empty() {
        let _ = writeln!(out, "## Objective\n\n{}\n", spec.objective.trim());
    }
    if !spec.body_md.trim().is_empty() {
        let _ = writeln!(out, "{}\n", spec.body_md.trim());
    }
    let milestones = parse_milestones(&spec.milestones_json);
    if !milestones.is_empty() {
        let _ = writeln!(out, "## Milestones\n");
        for ms in milestones {
            let _ = write!(out, "- **{}** ({})", ms.title, ms.id);
            if !ms.status.trim().is_empty() {
                let _ = write!(out, " [{}]", ms.status.trim());
            }
            if let Some(summary) = ms.summary.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let _ = write!(out, ": {summary}");
            }
            out.push('\n');
        }
        out.push('\n');
    }
    if !criteria.is_empty() {
        let _ = writeln!(out, "## Acceptance Criteria\n");
        for c in criteria {
            let mark = if c.accepted && !c.needs_recheck { "x" } else { " " };
            let recheck = if c.needs_recheck { " *(needs recheck)*" } else { "" };
            let _ = writeln!(out, "- [{mark}] ({}) {}{recheck}", c.seq, c.text);
        }
    }
    out
}

impl Board {
    fn revalidate_spec_member(&self, member: &Member, project: &Project) -> Result<Member, BoardError> {
        let Some(mut live) = self.ledger.member(member.id)? else {
            return Err(BoardError::NotAllowed("this team member is no longer on this board".to_owned()));
        };
        if live.project_id != project.id || live.left {
            return Err(BoardError::NotAllowed("this team member is not active on this project".to_owned()));
        }
        if live.stopped {
            return Err(BoardError::NotAllowed("this team member is stopped".to_owned()));
        }
        live.scope = member.scope;
        Ok(live)
    }

    fn begin_spec_read(&self, caller: &Caller, project: &Project) -> Result<(Project, Caller), BoardError> {
        let live_project = self
            .ledger
            .project(project.id)?
            .ok_or_else(|| BoardError::NotFound("this project is no longer on this board".to_owned()))?;
        require_same_project(caller, &live_project)?;
        if live_project.archived && !matches!(caller, Caller::Person) {
            return Err(BoardError::NotAllowed(
                "this project is archived: only the person may read archived project specs".to_owned(),
            ));
        }
        let live_caller = match caller {
            Caller::Person => Caller::Person,
            Caller::Member(m) => Caller::Member(self.revalidate_spec_member(m, &live_project)?),
        };
        Ok((live_project, live_caller))
    }

    /// Re-reads `live_project` and `live_caller` inside an open `ledger.atomic` transaction,
    /// refuses writes on archived projects (even for `Caller::Person`), enforces writer role
    /// (`Person`, `Chief`, or `Lead`), and ensures a `Lead` holds at least one open or reopened
    /// feature.
    fn begin_spec_write(&self, caller: &Caller, project: &Project) -> Result<(Project, Caller), BoardError> {
        let live_project = self
            .ledger
            .project(project.id)?
            .ok_or_else(|| BoardError::NotFound("this project is no longer on this board".to_owned()))?;
        if live_project.archived {
            return refused("this project is archived: project specs cannot be modified while a project is archived");
        }
        require_same_project(caller, &live_project)?;
        let live_caller = match caller {
            Caller::Person => Caller::Person,
            Caller::Member(m) => Caller::Member(self.revalidate_spec_member(m, &live_project)?),
        };
        require_spec_writer(&live_caller)?;
        if let Caller::Member(lead) = &live_caller {
            if lead.role == MemberRole::Lead && self.lead_open_features(lead, &live_project)?.is_empty() {
                return Err(BoardError::NotAllowed(
                    "a Lead must hold an open or reopened feature to modify project specs".to_owned(),
                ));
            }
        }
        Ok((live_project, live_caller))
    }

    /// Returns all open (`in_hand`) or `Reopened` features currently assigned to `lead` in
    /// `project`, sorted and deduplicated by task ID.
    fn lead_open_features(&self, lead: &Member, project: &Project) -> Result<Vec<Task>, BoardError> {
        let mut held = self.ledger.open_tasks_of(lead.id)?;
        held.extend(self.ledger.reopened_of(lead.id)?);
        held.retain(|task| task.project_id == project.id);
        held.sort_by_key(|task| task.id);
        held.dedup_by_key(|task| task.id);
        Ok(held)
    }

    /// Returns `true` when `task_id` belongs to `lead`'s live open/reopened feature scope in
    /// `project`: either one of `lead`'s own open/reopened features, a task under one of those
    /// features (`parent_feature_id`), or an unparented task owned directly by `lead` while `lead`
    /// holds an open/reopened feature.
    fn lead_owns_task(&self, lead: &Member, project: &Project, task_id: i64) -> Result<bool, BoardError> {
        let open_features = self.lead_open_features(lead, project)?;
        if open_features.is_empty() {
            return Ok(false);
        }
        let open_ids: HashSet<i64> = open_features.iter().map(|t| t.id).collect();
        let Some(task) = self.ledger.task(task_id)?.filter(|t| t.project_id == project.id) else {
            return Ok(false);
        };
        if open_ids.contains(&task.id) {
            return Ok(true);
        }
        if let Some(parent_id) = task.parent_feature_id {
            return Ok(open_ids.contains(&parent_id));
        }
        Ok(self.owner_of(&task).is_ok_and(|owner| owner == Party::Member(lead.id)))
    }

    fn task_belongs_to_other_lead(
        &self,
        lead: &Member,
        project: &Project,
        task: &Task,
        lead_ids: &HashSet<i64>,
    ) -> Result<bool, BoardError> {
        if task.assignee.is_some_and(|aid| aid != lead.id && lead_ids.contains(&aid)) {
            return Ok(true);
        }
        if let Some(parent_id) = task.parent_feature_id {
            if self.ledger.task(parent_id)?.is_some_and(|parent| {
                parent.project_id == project.id
                    && parent.assignee.is_some_and(|aid| aid != lead.id && lead_ids.contains(&aid))
            }) {
                return Ok(true);
            }
        }
        if self
            .owner_of(task)
            .is_ok_and(|owner| matches!(owner, Party::Member(oid) if oid != lead.id && lead_ids.contains(&oid)))
        {
            return Ok(true);
        }
        Ok(false)
    }

    /// Returns `true` when `spec_id` is within `lead`'s assigned feature scope:
    /// - `lead` holds at least one open/reopened feature,
    /// - at least one task linked to `spec_id` is owned by `lead` (`lead_owns_task`), and
    /// - NO task linked to `spec_id` belongs exclusively to another lead's feature unless owned by
    ///   `lead`.
    fn lead_owns_spec_scope(&self, lead: &Member, project: &Project, spec_id: i64) -> Result<bool, BoardError> {
        if self.lead_open_features(lead, project)?.is_empty() {
            return Ok(false);
        }
        let linked_task_ids = self.ledger.spec_task_ids(project.id, spec_id)?;
        if linked_task_ids.is_empty() {
            return Ok(false);
        }
        let lead_ids: HashSet<i64> = self
            .ledger
            .all_members_in_project(project.id)?
            .into_iter()
            .filter(|m| m.role == MemberRole::Lead)
            .map(|m| m.id)
            .collect();
        let mut has_own_task = false;
        for tid in linked_task_ids {
            if self.lead_owns_task(lead, project, tid)? {
                has_own_task = true;
                continue;
            }
            if let Some(task) = self.ledger.task(tid)?.filter(|t| t.project_id == project.id) {
                if self.task_belongs_to_other_lead(lead, project, &task, &lead_ids)? {
                    return Ok(false);
                }
            }
        }
        Ok(has_own_task)
    }

    fn require_lead_spec_scope(&self, caller: &Caller, project: &Project, spec_id: i64) -> Result<(), BoardError> {
        if let Caller::Member(lead) = caller {
            if lead.role == MemberRole::Lead && !self.lead_owns_spec_scope(lead, project, spec_id)? {
                return Err(BoardError::NotAllowed(
                    "a Lead may only modify specs scoped to its own open or reopened feature".to_owned(),
                ));
            }
        }
        Ok(())
    }

    /// Builds a strictly allowlisted neutral [`NativeSpecView`] for a verified linked `--blind`
    /// task from narrow SQL queries that NEVER read `body_md`, `milestones_json`, `status`,
    /// `priority`, timestamps, task/memory links, or criterion acceptance metadata.
    fn build_blind_native_spec_view(
        &self,
        project_id: i64,
        spec: cf_ledger::NeutralSpec,
    ) -> Result<NativeSpecView, BoardError> {
        let criteria = self
            .ledger
            .spec_criteria_neutral_list(project_id, spec.id)?
            .into_iter()
            .map(|c| SpecCriterionView {
                seq: c.seq,
                text: c.text,
                accepted: false,
                accepted_by: None,
                accepted_at_ms: None,
                needs_recheck: false,
                updated_at_ms: 0,
            })
            .collect();
        Ok(NativeSpecView {
            slug: spec.slug,
            title: spec.title,
            status: NativeSpecStatus::Active,
            priority: NativeSpecPriority::Medium,
            objective: spec.objective,
            body_md: String::new(),
            milestones: Vec::new(),
            criteria,
            linked_tasks: Vec::new(),
            linked_memory: Vec::new(),
            progress: SpecProgressView::default(),
            created_at_ms: 0,
            updated_at_ms: 0,
            blind_projected: true,
        })
    }

    fn build_native_spec_view(
        &self,
        project: &Project,
        spec: ProjectSpec,
        include_memory: bool,
    ) -> Result<NativeSpecView, BoardError> {
        let criteria = self.ledger.spec_criteria_list(project.id, spec.id)?;
        let task_ids = self.ledger.spec_task_ids(project.id, spec.id)?;
        let paused_map = self.ledger.project_paused_spec_tasks(project.id)?;
        let members_by_id: HashMap<i64, String> =
            self.ledger.all_members_in_project(project.id)?.into_iter().map(|m| (m.id, m.name)).collect();

        let mut linked_tasks = Vec::with_capacity(task_ids.len());
        for task_id in task_ids {
            if let Some(task) = self.ledger.task(task_id)? {
                if task.project_id != project.id {
                    continue;
                }
                let assignee = task.assignee.and_then(|id| members_by_id.get(&id).cloned());
                let blocked_by_paused_spec = paused_map.get(&task.id).is_some_and(|slugs| !slugs.is_empty());
                linked_tasks.push(SpecLinkedTaskView {
                    id: task_label(task.id),
                    title: task.title,
                    state: task.state,
                    assignee,
                    outcome: task.outcome,
                    blocked_by_paused_spec,
                });
            }
        }

        let linked_memory = if include_memory {
            let memory_seqs = self.ledger.spec_memory_seqs(project.id, spec.id)?;
            let mut rows = Vec::with_capacity(memory_seqs.len());
            for seq in memory_seqs {
                if let Some(rec) = self.ledger.memory_get_by_seq(project.id, seq)? {
                    rows.push(SpecLinkedMemoryView {
                        handle: memory_label(rec.seq),
                        kind: rec.kind,
                        topic: rec.topic,
                        author: rec.author_name,
                        author_role: rec.author_role,
                        created_at_ms: rec.created_at_ms,
                        summary: rec.summary,
                        basis: rec.basis,
                        limitation: rec.limitation,
                        verdict: rec.verdict,
                        attempt: rec.attempt,
                    });
                }
            }
            rows
        } else {
            Vec::new()
        };

        let progress = compute_progress(&criteria, &linked_tasks);
        Ok(NativeSpecView {
            slug: spec.slug,
            title: spec.title,
            status: spec.status,
            priority: spec.priority,
            objective: spec.objective,
            body_md: spec.body_md,
            milestones: parse_milestones(&spec.milestones_json),
            criteria: criteria.into_iter().map(criterion_view).collect(),
            linked_tasks,
            linked_memory,
            progress,
            created_at_ms: spec.created_at_ms,
            updated_at_ms: spec.updated_at_ms,
            blind_projected: false,
        })
    }

    /// Lists all Native Specs in `project`, optionally filtered by `status`. Blind callers and
    /// agents on archived projects are denied.
    pub fn native_specs_list(
        &self,
        caller: &Caller,
        project: &Project,
        status: Option<NativeSpecStatus>,
    ) -> Result<Vec<NativeSpecSummary>, BoardError> {
        self.ledger.read_snapshot(|| {
            let (live_project, live_caller) = self.begin_spec_read(caller, project)?;
            if self.blind_caller_task(&live_caller)?.is_some() {
                return Err(BoardError::NotAllowed(BLIND_SPEC_DENIED.to_owned()));
            }
            let specs = self.ledger.specs_list(live_project.id, status)?;
            let mut out = Vec::with_capacity(specs.len());
            for spec in specs {
                let criteria = self.ledger.spec_criteria_list(live_project.id, spec.id)?;
                let task_ids = self.ledger.spec_task_ids(live_project.id, spec.id)?;
                let mut linked_tasks = Vec::with_capacity(task_ids.len());
                for tid in task_ids {
                    if let Some(task) = self.ledger.task(tid)? {
                        if task.project_id == live_project.id {
                            linked_tasks.push(SpecLinkedTaskView {
                                id: task_label(task.id),
                                title: task.title,
                                state: task.state,
                                assignee: None,
                                outcome: task.outcome,
                                blocked_by_paused_spec: false,
                            });
                        }
                    }
                }
                let progress = compute_progress(&criteria, &linked_tasks);
                out.push(NativeSpecSummary {
                    slug: spec.slug,
                    title: spec.title,
                    status: spec.status,
                    priority: spec.priority,
                    objective: spec.objective,
                    progress,
                    created_at_ms: spec.created_at_ms,
                    updated_at_ms: spec.updated_at_ms,
                });
            }
            Ok(out)
        })
    }

    /// Reads one Native Spec by slug.
    /// - For `--blind` task callers: checks same-project link to `own_blind.id` FIRST, returning
    ///   a uniform content-free `NotAllowed` on missing, foreign, or unlinked slugs (zero oracle),
    ///   and constructs a strictly allowlisted neutral view without reading links or metadata.
    /// - For non-blind callers with `memory_reads_blocked` (e.g. legacy `tasks.blind IS NULL`):
    ///   omits `linked_memory` completely so unclassified tasks never read Memory via spec links.
    /// - On archived projects: permits `Caller::Person` alone and refuses all agents.
    pub fn native_spec_get(
        &self,
        caller: &Caller,
        project: &Project,
        slug: &str,
    ) -> Result<NativeSpecView, BoardError> {
        self.ledger.read_snapshot(|| {
            let (live_project, live_caller) = self.begin_spec_read(caller, project)?;
            if let Some(own_blind) = self.blind_caller_task(&live_caller)? {
                let deny = || Err(BoardError::NotAllowed(BLIND_SPEC_DENIED.to_owned()));
                let Ok(slug) = check_native_spec_slug(slug) else {
                    return deny();
                };
                let Some(spec) = self.ledger.spec_get_linked_neutral(live_project.id, own_blind.id, &slug)? else {
                    return deny();
                };
                return self.build_blind_native_spec_view(live_project.id, spec);
            }

            let slug = check_native_spec_slug(slug).map_err(BoardError::Refused)?;
            let spec = self
                .ledger
                .spec_get_by_slug(live_project.id, &slug)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            let include_memory = !self.memory_reads_blocked(&live_caller)?;
            self.build_native_spec_view(&live_project, spec, include_memory)
        })
    }

    /// Creates one Native Spec (`Person`, `Chief`, or `Lead` holding an open/reopened feature).
    /// When a `Lead` holds a single open/reopened feature, automatically links that feature to the
    /// newly created spec inside the same transaction so the spec is immediately within that
    /// Lead's scope.
    pub fn native_spec_create(
        &self,
        caller: &Caller,
        project: &Project,
        input: &NativeSpecCreateInput<'_>,
    ) -> Result<NativeSpecView, BoardError> {
        let slug = check_native_spec_slug(input.slug).map_err(BoardError::Refused)?;
        let title = input.title.trim();
        if title.is_empty() {
            return refused("spec title cannot be empty");
        }
        let milestones_json = encode_spec_milestones(input.milestones)?;
        let criteria: Vec<SpecCriterionInputRow> = input
            .criteria
            .iter()
            .map(|c| SpecCriterionInputRow { seq: c.seq, text: c.text.trim().to_owned() })
            .collect();
        if criteria.iter().any(|c| c.text.is_empty()) {
            return refused("spec criterion text cannot be empty");
        }
        self.ledger.atomic(|| {
            let (live_project, live_caller) = self.begin_spec_write(caller, project)?;
            let created = self
                .ledger
                .spec_create(&NewProjectSpec {
                    project_id: live_project.id,
                    slug: &slug,
                    title,
                    status: NativeSpecStatus::Active,
                    priority: input.priority,
                    objective: input.objective.trim(),
                    body_md: input.body_md,
                    milestones_json: &milestones_json,
                    criteria: &criteria,
                    now_ms: self.now(),
                })
                .map_err(|err| match err {
                    LedgerError::SpecSlugExists => {
                        BoardError::Refused(format!("spec {slug:?} already exists in this project"))
                    }
                    other => BoardError::Ledger(other),
                })?;
            if let Caller::Member(lead) = &live_caller {
                if lead.role == MemberRole::Lead {
                    let open_features = self.lead_open_features(lead, &live_project)?;
                    if open_features.len() == 1 {
                        let _ = self.ledger.spec_link_task(live_project.id, created.id, open_features[0].id)?;
                    }
                }
            }
            self.build_native_spec_view(&live_project, created, true)
        })
    }

    /// Updates metadata, Markdown body, milestones, and/or criteria of an existing Native Spec.
    pub fn native_spec_update(
        &self,
        caller: &Caller,
        project: &Project,
        slug: &str,
        input: &NativeSpecUpdateInput<'_>,
    ) -> Result<NativeSpecView, BoardError> {
        let slug = check_native_spec_slug(slug).map_err(BoardError::Refused)?;
        if let Some(title) = input.title {
            if title.trim().is_empty() {
                return refused("spec title cannot be empty");
            }
        }
        let milestones_json = input.milestones.map(encode_spec_milestones).transpose()?;
        let criteria_rows: Option<Vec<SpecCriterionInputRow>> = input.criteria.map(|rows| {
            rows.iter().map(|c| SpecCriterionInputRow { seq: c.seq, text: c.text.trim().to_owned() }).collect()
        });
        if criteria_rows.as_ref().is_some_and(|rows| rows.iter().any(|c| c.text.is_empty())) {
            return refused("spec criterion text cannot be empty");
        }
        self.ledger.atomic(|| {
            let (live_project, live_caller) = self.begin_spec_write(caller, project)?;
            let spec = self
                .ledger
                .spec_get_by_slug(live_project.id, &slug)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            self.require_lead_spec_scope(&live_caller, &live_project, spec.id)?;
            let updated = self
                .ledger
                .spec_update(
                    live_project.id,
                    spec.id,
                    &UpdateProjectSpec {
                        title: input.title.map(str::trim),
                        priority: input.priority,
                        objective: input.objective.map(str::trim),
                        body_md: input.body_md,
                        milestones_json: milestones_json.as_deref(),
                        criteria: criteria_rows.as_deref(),
                        recheck_seqs: input.recheck_seqs,
                        now_ms: self.now(),
                    },
                )?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            self.build_native_spec_view(&live_project, updated, true)
        })
    }

    /// Changes a Native Spec's lifecycle status (`active`, `paused`, `completed`, `archived`).
    pub fn native_spec_set_status(
        &self,
        caller: &Caller,
        project: &Project,
        slug: &str,
        status: NativeSpecStatus,
    ) -> Result<NativeSpecView, BoardError> {
        let slug = check_native_spec_slug(slug).map_err(BoardError::Refused)?;
        self.ledger.atomic(|| {
            let (live_project, live_caller) = self.begin_spec_write(caller, project)?;
            let spec = self
                .ledger
                .spec_get_by_slug(live_project.id, &slug)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            self.require_lead_spec_scope(&live_caller, &live_project, spec.id)?;
            let updated = self
                .ledger
                .spec_set_status(live_project.id, spec.id, status, self.now())?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            self.build_native_spec_view(&live_project, updated, true)
        })
    }

    /// Explicitly accepts or unaccepts one acceptance criterion (`Person`, `Chief`, or `Lead`
    /// within its assigned feature scope).
    pub fn native_spec_criterion_accept(
        &self,
        caller: &Caller,
        project: &Project,
        slug: &str,
        seq: u32,
        accepted: bool,
    ) -> Result<NativeSpecView, BoardError> {
        let slug = check_native_spec_slug(slug).map_err(BoardError::Refused)?;
        self.ledger.atomic(|| {
            let (live_project, live_caller) = self.begin_spec_write(caller, project)?;
            let spec = self
                .ledger
                .spec_get_by_slug(live_project.id, &slug)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            self.require_lead_spec_scope(&live_caller, &live_project, spec.id)?;
            let actor = match &live_caller {
                Caller::Person => PERSON,
                Caller::Member(m) => m.name.as_str(),
            };
            let changed = self.ledger.spec_criterion_set_accepted(
                live_project.id,
                spec.id,
                seq,
                accepted,
                accepted.then_some(actor),
                self.now(),
            )?;
            if changed.is_none() {
                return Err(BoardError::NotFound(format!("spec {slug:?} has no acceptance criterion #{seq}")));
            }
            let refreshed = self
                .ledger
                .spec_get(live_project.id, spec.id)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            self.build_native_spec_view(&live_project, refreshed, true)
        })
    }

    /// Links a same-project Board task (`task_id`) to a Native Spec.
    pub fn native_spec_link_task(
        &self,
        caller: &Caller,
        project: &Project,
        slug: &str,
        task_id: i64,
    ) -> Result<NativeSpecView, BoardError> {
        let slug = check_native_spec_slug(slug).map_err(BoardError::Refused)?;
        self.ledger.atomic(|| {
            let (live_project, live_caller) = self.begin_spec_write(caller, project)?;
            let spec = self
                .ledger
                .spec_get_by_slug(live_project.id, &slug)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            if let Caller::Member(lead) = &live_caller {
                if lead.role == MemberRole::Lead {
                    if !self.lead_owns_task(lead, &live_project, task_id)? {
                        return Err(BoardError::NotAllowed(
                            "a Lead may only link tasks owned by its own open or reopened feature".to_owned(),
                        ));
                    }
                    let existing_links = self.ledger.spec_task_ids(live_project.id, spec.id)?;
                    if !existing_links.is_empty() && !self.lead_owns_spec_scope(lead, &live_project, spec.id)? {
                        return Err(BoardError::NotAllowed(
                            "a Lead may not link tasks onto a spec owned outside its assigned feature".to_owned(),
                        ));
                    }
                }
            }
            self.ledger.spec_link_task(live_project.id, spec.id, task_id).map_err(|err| match err {
                LedgerError::SpecCrossProject(_) => {
                    BoardError::NotFound(format!("task {} does not exist in this project", task_label(task_id)))
                }
                other => BoardError::Ledger(other),
            })?;
            self.build_native_spec_view(&live_project, spec, true)
        })
    }

    /// Unlinks a Board task (`task_id`) from a Native Spec.
    pub fn native_spec_unlink_task(
        &self,
        caller: &Caller,
        project: &Project,
        slug: &str,
        task_id: i64,
    ) -> Result<NativeSpecView, BoardError> {
        let slug = check_native_spec_slug(slug).map_err(BoardError::Refused)?;
        self.ledger.atomic(|| {
            let (live_project, live_caller) = self.begin_spec_write(caller, project)?;
            let spec = self
                .ledger
                .spec_get_by_slug(live_project.id, &slug)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            if let Caller::Member(lead) = &live_caller {
                if lead.role == MemberRole::Lead {
                    if !self.lead_owns_task(lead, &live_project, task_id)? {
                        return Err(BoardError::NotAllowed(
                            "a Lead may only unlink tasks owned by its own open or reopened feature".to_owned(),
                        ));
                    }
                    let existing_links = self.ledger.spec_task_ids(live_project.id, spec.id)?;
                    if !existing_links.is_empty() && !self.lead_owns_spec_scope(lead, &live_project, spec.id)? {
                        return Err(BoardError::NotAllowed(
                            "a Lead may not unlink tasks from a spec owned outside its assigned feature".to_owned(),
                        ));
                    }
                }
            }
            let _ = self.ledger.spec_unlink_task(live_project.id, spec.id, task_id)?;
            self.build_native_spec_view(&live_project, spec, true)
        })
    }

    /// Links a same-project CF4 Memory record (`memory_seq`) to a Native Spec.
    pub fn native_spec_link_memory(
        &self,
        caller: &Caller,
        project: &Project,
        slug: &str,
        memory_seq: i64,
    ) -> Result<NativeSpecView, BoardError> {
        let slug = check_native_spec_slug(slug).map_err(BoardError::Refused)?;
        self.ledger.atomic(|| {
            let (live_project, live_caller) = self.begin_spec_write(caller, project)?;
            let spec = self
                .ledger
                .spec_get_by_slug(live_project.id, &slug)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            self.require_lead_spec_scope(&live_caller, &live_project, spec.id)?;
            self.ledger.spec_link_memory(live_project.id, spec.id, memory_seq).map_err(|err| match err {
                LedgerError::SpecCrossProject(_) => {
                    BoardError::NotFound(format!("memory {} does not exist in this project", memory_label(memory_seq)))
                }
                other => BoardError::Ledger(other),
            })?;
            self.build_native_spec_view(&live_project, spec, true)
        })
    }

    /// Unlinks a CF4 Memory record (`memory_seq`) from a Native Spec.
    pub fn native_spec_unlink_memory(
        &self,
        caller: &Caller,
        project: &Project,
        slug: &str,
        memory_seq: i64,
    ) -> Result<NativeSpecView, BoardError> {
        let slug = check_native_spec_slug(slug).map_err(BoardError::Refused)?;
        self.ledger.atomic(|| {
            let (live_project, live_caller) = self.begin_spec_write(caller, project)?;
            let spec = self
                .ledger
                .spec_get_by_slug(live_project.id, &slug)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            self.require_lead_spec_scope(&live_caller, &live_project, spec.id)?;
            let _ = self.ledger.spec_unlink_memory(live_project.id, spec.id, memory_seq)?;
            self.build_native_spec_view(&live_project, spec, true)
        })
    }

    /// Exports one or all host-stored Native Specs of `project` as a portable Markdown bundle
    /// (excluding private Board and CF4 Memory history by default). Permitted for `Person` (even on
    /// archived projects), `Chief`, and `Lead`; hard-refused for `Counsel` and taking roles.
    pub fn native_spec_export(
        &self,
        caller: &Caller,
        project: &Project,
        slug: Option<&str>,
    ) -> Result<SpecExportBundle, BoardError> {
        self.ledger.read_snapshot(|| {
            let (live_project, live_caller) = self.begin_spec_read(caller, project)?;
            require_spec_exporter(&live_caller)?;
            let specs = match slug {
                Some(raw) => {
                    let slug = check_native_spec_slug(raw).map_err(BoardError::Refused)?;
                    let found = self
                        .ledger
                        .spec_get_by_slug(live_project.id, &slug)?
                        .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
                    vec![found]
                }
                None => self.ledger.specs_list(live_project.id, None)?,
            };
            let mut files = Vec::with_capacity(specs.len());
            for spec in &specs {
                let criteria = self.ledger.spec_criteria_list(live_project.id, spec.id)?;
                files.push(SpecExportFile {
                    path: format!("{}/SPEC.md", spec.slug),
                    content: render_portable_spec_md(spec, &criteria),
                });
            }
            Ok(SpecExportBundle {
                project_slug: live_project.slug,
                exported_at_ms: self.now(),
                spec_count: u32::try_from(specs.len()).unwrap_or(u32::MAX),
                files,
                warnings: Vec::new(),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cf_base::time::ManualClock;
    use cf_ledger::{Ledger, NewMember};
    use cf_proto::{
        MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic, MemoryVerdict,
        SpecMilestoneView,
    };

    use super::*;

    fn add_member(board: &Board, project_id: i64, name: &str, role: MemberRole) -> Member {
        board
            .ledger()
            .member_add(
                &NewMember {
                    project_id,
                    name,
                    role,
                    harness: "claude",
                    model: None,
                    effort: None,
                    model_name: None,
                    args: &[],
                    pass: &format!("p-{project_id}-{name}"),
                    tier: role.has_tier().then_some(cf_proto::Tier::Complex),
                    roles: &[],
                    backup_of: None,
                },
                2,
            )
            .unwrap()
    }

    fn seed_memory(board: &Board, project_id: i64, summary: &str) -> cf_ledger::MemoryRecord {
        board
            .ledger()
            .memory_add(&cf_ledger::NewMemoryRecord {
                project_id,
                author_id: None,
                author_name: "you",
                author_role: "person",
                created_at_ms: 11,
                origin: MemoryOrigin::Save,
                scope: MemoryScope::Project,
                source_task_id: None,
                kind: MemoryKind::Verification,
                topic: MemoryTopic::Test,
                summary: Some(summary),
                limitation: MemoryLimitation::NoneStated,
                basis: MemoryBasis::Observed,
                task_outcome: None,
                attempt: None,
                verdict: Some(MemoryVerdict::Fail),
                supersedes_id: None,
            })
            .unwrap()
    }

    #[test]
    fn blind_projection_allowlist_zero_oracle_and_pre_upgrade_null_memory_guard() {
        let ledger = Ledger::in_memory().unwrap();
        let clock = Arc::new(ManualClock::at(1_000));
        let board = Board::new(ledger, clock);
        let project = board.ledger().project_add("demo", "Demo", "/work/demo", 1).unwrap();
        let chief = add_member(&board, project.id, "chief", MemberRole::Chief);
        let reviewer = add_member(&board, project.id, "r1", MemberRole::Reviewer);
        let worker = add_member(&board, project.id, "w1", MemberRole::Worker);
        let counsel = add_member(&board, project.id, "counsel", MemberRole::Counsel);

        let chief_caller = Caller::Member(chief);
        let _ = board
            .native_spec_create(
                &chief_caller,
                &project,
                &NativeSpecCreateInput {
                    slug: "auth-flow",
                    title: "Auth Flow",
                    priority: NativeSpecPriority::High,
                    objective: "Verify auth.",
                    body_md: "# SECRET INLINE IMPLEMENTATION NOTES",
                    milestones: &[SpecMilestoneView {
                        id: "m1".into(),
                        title: "Phase 1".into(),
                        status: "in_progress".into(),
                        summary: Some("Initial work".into()),
                    }],
                    criteria: &[
                        SpecCriterionInput { seq: None, text: "Token expires cleanly".into() },
                        SpecCriterionInput { seq: None, text: "Refresh rotates secret".into() },
                    ],
                },
            )
            .unwrap();
        let _ = board.native_spec_criterion_accept(&chief_caller, &project, "auth-flow", 1, true).unwrap();
        let _ = board.native_spec_criterion_accept(&chief_caller, &project, "auth-flow", 2, true).unwrap();
        // Flag criterion #2 for recheck: criteria_accepted MUST drop from 2 to 1 (item 7).
        let rechecked = board
            .native_spec_update(
                &chief_caller,
                &project,
                "auth-flow",
                &NativeSpecUpdateInput { recheck_seqs: &[2], ..NativeSpecUpdateInput::default() },
            )
            .unwrap();
        assert_eq!(rechecked.progress.criteria_total, 2);
        assert_eq!(rechecked.progress.criteria_accepted, 1);
        assert_eq!(rechecked.progress.criteria_recheck, 1);

        let _ = board.native_spec_set_status(&chief_caller, &project, "auth-flow", NativeSpecStatus::Paused).unwrap();
        let task = board.ledger().task_add(project.id, "Implement", "b", 10).unwrap();
        let _ = board.native_spec_link_task(&chief_caller, &project, "auth-flow", task.id).unwrap();
        let mem = seed_memory(&board, project.id, "SECRET PRIOR VERDICT");
        let full = board.native_spec_link_memory(&chief_caller, &project, "auth-flow", mem.seq).unwrap();
        assert!(!full.blind_projected);
        assert_eq!(full.linked_tasks.len(), 1);
        assert_eq!(full.linked_memory.len(), 1);
        assert!(full.criteria[0].accepted);

        // Counsel and taking roles are hard-refused on export as well as all writes.
        assert!(matches!(
            board.native_spec_export(&Caller::Member(counsel), &project, None),
            Err(BoardError::NotAllowed(_))
        ));
        assert!(matches!(
            board.native_spec_export(&Caller::Member(worker.clone()), &project, None),
            Err(BoardError::NotAllowed(_))
        ));

        // Blind task caller: unlinked spec AND nonexistent slug MUST return identical NotAllowed (zero oracle).
        let blind_task = board.ledger().task_add_with_blind(project.id, "Blind review", "b", true, 20).unwrap();
        board.ledger().task_set_assignee(blind_task.id, Some(reviewer.id), 20).unwrap();
        board.ledger().task_set_state(blind_task.id, TaskState::Working, 20).unwrap();
        let mut blind_member = reviewer;
        blind_member.scope = Some(blind_task.id);
        let blind_caller = Caller::Member(blind_member);

        let err_unlinked = board.native_spec_get(&blind_caller, &project, "auth-flow").unwrap_err();
        let err_missing = board.native_spec_get(&blind_caller, &project, "nonexistent-slug").unwrap_err();
        let err_bad_slug = board.native_spec_get(&blind_caller, &project, "../escape").unwrap_err();
        assert!(matches!(err_unlinked, BoardError::NotAllowed(_)));
        assert_eq!(err_unlinked.to_string(), err_missing.to_string());
        assert_eq!(err_unlinked.to_string(), err_bad_slug.to_string());

        // Link blind_task to auth-flow: blind caller now gets strictly allowlisted neutral view ONLY.
        let _ = board.native_spec_link_task(&chief_caller, &project, "auth-flow", blind_task.id).unwrap();
        let projected = board.native_spec_get(&blind_caller, &project, "auth-flow").unwrap();
        assert!(projected.blind_projected);
        assert_eq!(projected.slug, "auth-flow");
        assert_eq!(projected.title, "Auth Flow");
        assert_eq!(projected.objective, "Verify auth.");
        assert_eq!(projected.body_md, "");
        assert!(projected.milestones.is_empty());
        assert_eq!(projected.status, NativeSpecStatus::Active);
        assert_eq!(projected.priority, NativeSpecPriority::Medium);
        assert_eq!(projected.created_at_ms, 0);
        assert_eq!(projected.updated_at_ms, 0);
        assert_eq!(projected.progress, SpecProgressView::default());
        assert_eq!(projected.progress.criteria_total, 0);
        assert!(projected.linked_tasks.is_empty());
        assert!(projected.linked_memory.is_empty());
        assert_eq!(projected.criteria.len(), 2);
        for c in &projected.criteria {
            assert!(!c.accepted);
            assert_eq!(c.accepted_by, None);
            assert_eq!(c.accepted_at_ms, None);
            assert!(!c.needs_recheck);
            assert_eq!(c.updated_at_ms, 0);
        }
        assert!(matches!(board.native_specs_list(&blind_caller, &project, None), Err(BoardError::NotAllowed(_))));
        assert!(matches!(board.native_spec_export(&blind_caller, &project, None), Err(BoardError::NotAllowed(_))));

        // Pre-upgrade unclassified task (`tasks.blind IS NULL`) calling NativeSpecGet MUST NOT see linked_memory.
        let legacy_task = board.ledger().task_add(project.id, "Legacy task", "b", 30).unwrap();
        board.ledger().task_clear_blind_for_test(legacy_task.id).unwrap();
        board.ledger().task_set_assignee(legacy_task.id, Some(worker.id), 30).unwrap();
        board.ledger().task_set_state(legacy_task.id, TaskState::Working, 30).unwrap();
        let mut legacy_member = worker;
        legacy_member.scope = Some(legacy_task.id);
        let legacy_caller = Caller::Member(legacy_member);

        let legacy_view = board.native_spec_get(&legacy_caller, &project, "auth-flow").unwrap();
        assert!(!legacy_view.blind_projected);
        assert!(legacy_view.linked_memory.is_empty(), "pre-upgrade blind=NULL task must not read linked memory");
        assert!(!legacy_view.linked_tasks.is_empty());

        // Classified non-blind task (`blind == Some(false)`) DOES see linked_memory.
        board.ledger().task_set_blind(legacy_task.id, false).unwrap();
        let classified_view = board.native_spec_get(&legacy_caller, &project, "auth-flow").unwrap();
        assert_eq!(classified_view.linked_memory.len(), 1);
    }

    #[test]
    fn lead_feature_scope_and_archived_project_gates_are_enforced_across_all_spec_ops() {
        let ledger = Ledger::in_memory().unwrap();
        let clock = Arc::new(ManualClock::at(2_000));
        let board = Board::new(ledger, clock);
        let project = board.ledger().project_add("demo", "Demo", "/work/demo", 1).unwrap();
        let chief = add_member(&board, project.id, "chief", MemberRole::Chief);
        let lead1 = add_member(&board, project.id, "lead1", MemberRole::Lead);
        let lead2 = add_member(&board, project.id, "lead2", MemberRole::Lead);
        let w1 = add_member(&board, project.id, "w1", MemberRole::Worker);
        let counsel = add_member(&board, project.id, "counsel", MemberRole::Counsel);

        let chief_caller = Caller::Member(chief.clone());
        let lead1_caller = Caller::Member(lead1.clone());
        let lead2_caller = Caller::Member(lead2.clone());
        let counsel_caller = Caller::Member(counsel);

        let mem = seed_memory(&board, project.id, "Verified finding.");

        // Chief creates an unlinked project spec.
        let _ = board
            .native_spec_create(
                &chief_caller,
                &project,
                &NativeSpecCreateInput {
                    slug: "chief-spec",
                    title: "Chief Spec",
                    priority: NativeSpecPriority::High,
                    objective: "Owned by Chief",
                    body_md: "# Chief",
                    milestones: &[],
                    criteria: &[SpecCriterionInput { seq: None, text: "Criterion 1".into() }],
                },
            )
            .unwrap();

        // Lead with NO open/reopened feature cannot create or mutate any spec.
        assert!(matches!(
            board.native_spec_create(
                &lead1_caller,
                &project,
                &NativeSpecCreateInput {
                    slug: "lead1-spec",
                    title: "Lead 1 Spec",
                    priority: NativeSpecPriority::Medium,
                    objective: "Obj",
                    body_md: "",
                    milestones: &[],
                    criteria: &[],
                },
            ),
            Err(BoardError::NotAllowed(_))
        ));
        assert!(matches!(
            board.native_spec_criterion_accept(&lead1_caller, &project, "chief-spec", 1, true),
            Err(BoardError::NotAllowed(_))
        ));

        // Give lead1 open feature F1 and lead2 open feature F2.
        let f1 = board.ledger().task_add(project.id, "Feature 1", "b", 10).unwrap();
        board.ledger().task_set_assignee(f1.id, Some(lead1.id), 10).unwrap();
        board.ledger().task_set_state(f1.id, TaskState::Working, 10).unwrap();
        board.ledger().task_set_given_by(f1.id, Some(chief.id)).unwrap();

        let f2 = board.ledger().task_add(project.id, "Feature 2", "b", 11).unwrap();
        board.ledger().task_set_assignee(f2.id, Some(lead2.id), 11).unwrap();
        board.ledger().task_set_state(f2.id, TaskState::Working, 11).unwrap();
        board.ledger().task_set_given_by(f2.id, Some(chief.id)).unwrap();

        // Subtask under F1 assigned to worker w1.
        let sub1 = board.ledger().task_add(project.id, "Sub 1", "b", 12).unwrap();
        board.ledger().task_set_assignee(sub1.id, Some(w1.id), 12).unwrap();
        board.ledger().task_set_state(sub1.id, TaskState::Working, 12).unwrap();
        board.ledger().task_set_given_by(sub1.id, Some(lead1.id)).unwrap();
        board.ledger().task_set_parent_feature(sub1.id, Some(f1.id)).unwrap();

        // Lead1 with single open feature F1 creates a spec -> auto-linked to F1 and manageable by lead1!
        let created = board
            .native_spec_create(
                &lead1_caller,
                &project,
                &NativeSpecCreateInput {
                    slug: "lead1-spec",
                    title: "Lead 1 Spec",
                    priority: NativeSpecPriority::Medium,
                    objective: "Scoped to F1",
                    body_md: "# F1",
                    milestones: &[],
                    criteria: &[SpecCriterionInput { seq: None, text: "F1 works".into() }],
                },
            )
            .unwrap();
        assert_eq!(created.linked_tasks.len(), 1);
        assert_eq!(created.linked_tasks[0].id, task_label(f1.id));

        // Lead1 CAN update, accept criteria, link own subtask, link/unlink memory, and change status on lead1-spec.
        let _ = board
            .native_spec_update(
                &lead1_caller,
                &project,
                "lead1-spec",
                &NativeSpecUpdateInput { title: Some("Lead 1 Spec v2"), ..NativeSpecUpdateInput::default() },
            )
            .unwrap();
        let _ = board.native_spec_criterion_accept(&lead1_caller, &project, "lead1-spec", 1, true).unwrap();
        let _ = board.native_spec_link_task(&lead1_caller, &project, "lead1-spec", sub1.id).unwrap();
        let _ = board.native_spec_link_memory(&lead1_caller, &project, "lead1-spec", mem.seq).unwrap();
        let _ = board.native_spec_unlink_memory(&lead1_caller, &project, "lead1-spec", mem.seq).unwrap();
        let _ = board.native_spec_set_status(&lead1_caller, &project, "lead1-spec", NativeSpecStatus::Paused).unwrap();
        let _ = board.native_spec_set_status(&lead1_caller, &project, "lead1-spec", NativeSpecStatus::Active).unwrap();

        // Lead2 CANNOT accept, update, set status, link/unlink memory, unlink lead1's task, OR hijack
        // lead1-spec by linking its own F2 onto it, OR self-authorize via lead1's task on chief-spec!
        assert!(matches!(
            board.native_spec_criterion_accept(&lead2_caller, &project, "lead1-spec", 1, false),
            Err(BoardError::NotAllowed(_))
        ));
        assert!(matches!(
            board.native_spec_update(
                &lead2_caller,
                &project,
                "lead1-spec",
                &NativeSpecUpdateInput { title: Some("Hijack"), ..NativeSpecUpdateInput::default() },
            ),
            Err(BoardError::NotAllowed(_))
        ));
        assert!(matches!(
            board.native_spec_set_status(&lead2_caller, &project, "lead1-spec", NativeSpecStatus::Archived),
            Err(BoardError::NotAllowed(_))
        ));
        assert!(matches!(
            board.native_spec_link_memory(&lead2_caller, &project, "lead1-spec", mem.seq),
            Err(BoardError::NotAllowed(_))
        ));
        assert!(matches!(
            board.native_spec_link_task(&lead2_caller, &project, "lead1-spec", f2.id),
            Err(BoardError::NotAllowed(_))
        ));
        assert!(matches!(
            board.native_spec_unlink_task(&lead2_caller, &project, "lead1-spec", f1.id),
            Err(BoardError::NotAllowed(_))
        ));
        assert!(matches!(
            board.native_spec_link_task(&lead2_caller, &project, "chief-spec", f1.id),
            Err(BoardError::NotAllowed(_))
        ));

        // Lead1 still CANNOT accept/update unlinked chief-spec without linking an owned task.
        assert!(matches!(
            board.native_spec_criterion_accept(&lead1_caller, &project, "chief-spec", 1, true),
            Err(BoardError::NotAllowed(_))
        ));

        // Archived project: refuses ALL 8 writes (even for Caller::Person!) and ALL agent reads,
        // while allowing Person-only List/Get/Export!
        board.ledger().project_set_archived(project.id, Some(50)).unwrap();

        assert!(matches!(
            board.native_spec_create(
                &Caller::Person,
                &project,
                &NativeSpecCreateInput {
                    slug: "arch-spec",
                    title: "Arch",
                    priority: NativeSpecPriority::Low,
                    objective: "",
                    body_md: "",
                    milestones: &[],
                    criteria: &[],
                },
            ),
            Err(BoardError::Refused(_))
        ));
        assert!(matches!(
            board.native_spec_update(
                &Caller::Person,
                &project,
                "lead1-spec",
                &NativeSpecUpdateInput { title: Some("X"), ..NativeSpecUpdateInput::default() },
            ),
            Err(BoardError::Refused(_))
        ));
        assert!(matches!(
            board.native_spec_set_status(&Caller::Person, &project, "lead1-spec", NativeSpecStatus::Paused),
            Err(BoardError::Refused(_))
        ));
        assert!(matches!(
            board.native_spec_criterion_accept(&Caller::Person, &project, "lead1-spec", 1, false),
            Err(BoardError::Refused(_))
        ));
        assert!(matches!(
            board.native_spec_link_task(&Caller::Person, &project, "lead1-spec", f2.id),
            Err(BoardError::Refused(_))
        ));
        assert!(matches!(
            board.native_spec_unlink_task(&Caller::Person, &project, "lead1-spec", f1.id),
            Err(BoardError::Refused(_))
        ));
        assert!(matches!(
            board.native_spec_link_memory(&Caller::Person, &project, "lead1-spec", mem.seq),
            Err(BoardError::Refused(_))
        ));
        assert!(matches!(
            board.native_spec_unlink_memory(&Caller::Person, &project, "lead1-spec", mem.seq),
            Err(BoardError::Refused(_))
        ));

        // Agent reads refused on archived project.
        for agent in [&chief_caller, &lead1_caller, &counsel_caller] {
            assert!(matches!(board.native_specs_list(agent, &project, None), Err(BoardError::NotAllowed(_))));
            assert!(matches!(board.native_spec_get(agent, &project, "lead1-spec"), Err(BoardError::NotAllowed(_))));
            assert!(matches!(board.native_spec_export(agent, &project, None), Err(BoardError::NotAllowed(_))));
        }

        // Person reads and export still succeed on archived project.
        assert_eq!(board.native_specs_list(&Caller::Person, &project, None).unwrap().len(), 2);
        assert_eq!(board.native_spec_get(&Caller::Person, &project, "lead1-spec").unwrap().slug, "lead1-spec");
        assert_eq!(board.native_spec_export(&Caller::Person, &project, None).unwrap().spec_count, 2);
    }
}
