//! Project-scoped Native Specs domain rules, derived progress, portable Markdown export and
//! previewed import, transactional Lead feature-scope & archive enforcement, and strictly
//! allowlisted `--blind` projection (`[NS-01]..[NS-05]`).
//!
//! Stream B owns this module cleanly without touching `cf-host/src/server.rs` or Stream A modules.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use cf_ledger::{
    decode_spec_milestones, encode_spec_milestones, LedgerError, Member, Message, NewProjectSpec, Party, Project,
    ProjectSpec, SpecCriterion, SpecCriterionInputRow, Task, UpdateProjectSpec,
};
use cf_proto::board::{task_label, PERSON};
use cf_proto::memory::memory_label;
use cf_proto::{
    check_native_spec_slug, MemberRole, MessageKind, NativeSpecPriority, NativeSpecStatus, NativeSpecSummary,
    NativeSpecView, SpecCriterionInput, SpecCriterionView, SpecExportBundle, SpecExportFile, SpecLinkedMemoryView,
    SpecLinkedTaskView, SpecMilestoneView, SpecProgressView, TaskState, Withheld,
};

use super::{refused, Board, BoardError, Caller};
use crate::text;

#[path = "specs_import.rs"]
mod import;
use import::{close_open_fence, split_related_markdown, Fences};
pub use import::{
    import_path_problem, unimported_kind, SpecImportFiles, MAX_IMPORT_DEPTH, MAX_IMPORT_FILES, MAX_IMPORT_FILE_BYTES,
    MAX_IMPORT_TOTAL_BYTES,
};

/// Uniform content-free refusal used for all blind-task Native Spec denials so callers gain zero
/// slug-existence or task-link oracle (`B2`, `m-4662` #3).
const BLIND_SPEC_DENIED: &str =
    "blind tasks are isolated to their own task and cannot access other tasks, memory, or history";

/// Why a Lead holding no open or reopened feature may not write a spec.
const LEAD_WITHOUT_FEATURE: &str = "a Lead must hold an open or reopened feature to modify project specs";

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

/// The person, the Chief or a Lead may `what` (modify, export, import) project specs; nobody else.
fn require_spec_coordinator(caller: &Caller, what: &str) -> Result<(), BoardError> {
    match caller {
        Caller::Person => Ok(()),
        Caller::Member(member) if matches!(member.role, MemberRole::Chief | MemberRole::Lead) => Ok(()),
        Caller::Member(_) => {
            Err(BoardError::NotAllowed(format!("only the user, the Chief, or a Lead may {what} project specs")))
        }
    }
}

fn require_spec_writer(caller: &Caller) -> Result<(), BoardError> {
    require_spec_coordinator(caller, "modify")
}

fn require_spec_exporter(caller: &Caller) -> Result<(), BoardError> {
    require_spec_coordinator(caller, "export")
}

fn require_spec_importer(caller: &Caller) -> Result<(), BoardError> {
    require_spec_coordinator(caller, "import")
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

/// `spec` as its portable `SPEC.md`, its body `body` (without the related Markdown an import
/// appended to it). A code fence the body leaves open is closed, so the sections after it read.
fn render_portable_spec_md(spec: &ProjectSpec, body: &str, criteria: &[SpecCriterion]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "---");
    let _ = writeln!(out, "id: {}", spec.slug);
    let _ = writeln!(out, "title: {:?}", spec.title);
    let _ = writeln!(out, "status: {}", spec.status.word());
    let _ = writeln!(out, "priority: {}", spec.priority.word());
    for (key, at_ms) in [("created", spec.created_at_ms), ("updated", spec.updated_at_ms)] {
        if at_ms > 0 {
            let _ = writeln!(out, "{key}: {}", crate::history::utc_iso(at_ms));
        }
    }
    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "# {}\n", spec.title);
    if !spec.objective.trim().is_empty() {
        let _ = writeln!(out, "## Objective\n\n{}\n", spec.objective.trim());
    }
    if !body.trim().is_empty() {
        let mut body = body.trim().to_owned();
        close_open_fence(&mut body);
        let _ = writeln!(out, "{body}\n");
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
            let recheck = match (c.needs_recheck, c.accepted) {
                (true, true) => " *(accepted before; needs recheck)*",
                (true, false) => " *(needs recheck)*",
                (false, _) => "",
            };
            let _ = writeln!(out, "- [{mark}] ({}) {}{recheck}", c.seq, c.text);
        }
    }
    out
}

/// The index of a whole-project portable bundle.
const INDEX_MD: &str = "INDEX.md";

/// The path of a spec's own file in a portable bundle.
fn spec_bundle_path(slug: &str) -> String {
    format!("{slug}/SPEC.md")
}

/// `INDEX.md` of a whole-project bundle: each spec by relative link, its status, priority and
/// criteria progress. Nothing of the Board or of CF4 Memory.
fn render_portable_index_md(project: &Project, specs: &[(&ProjectSpec, SpecProgressView)]) -> String {
    let mut out = format!("# Specs of {}\n\n", project.name);
    for (spec, progress) in specs {
        let title = spec.title.replace('\\', "\\\\").replace('[', "\\[").replace(']', "\\]");
        let _ = write!(
            out,
            "- [{title}](./{}): {}, {} priority, {}/{} criteria accepted",
            spec_bundle_path(&spec.slug),
            spec.status.word(),
            spec.priority.word(),
            progress.criteria_accepted,
            progress.criteria_total,
        );
        if progress.criteria_recheck > 0 {
            let _ = write!(out, ", {} to recheck", progress.criteria_recheck);
        }
        out.push('\n');
    }
    out
}

/// A reference written in Markdown: a link or image target (inline, reference definition or
/// autolink), or the source of an HTML `<img>`.
#[derive(Debug, PartialEq, Eq)]
enum MarkdownRef {
    Link(String),
    HtmlImage(String),
}

/// Every reference in `markdown` outside code blocks and code spans, in reading order.
fn markdown_refs(markdown: &str) -> Vec<MarkdownRef> {
    let mut refs = Vec::new();
    let mut fences = Fences::default();
    for line in markdown.lines() {
        if fences.in_code(line) {
            continue;
        }
        if let Some(target) = reference_definition(line.trim_start()) {
            refs.push(MarkdownRef::Link(target.to_owned()));
            continue;
        }
        // Text between backticks is code, not a reference.
        for text in line.split('`').step_by(2) {
            inline_refs(text, &mut refs);
        }
    }
    refs
}

/// The target of a reference definition (`[id]: target`); never a footnote (`[^1]: text`).
fn reference_definition(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('[').filter(|rest| !rest.starts_with('^'))?;
    let (_, after) = rest.split_once("]:")?;
    let target = after.split_whitespace().next()?;
    Some(target.trim_start_matches('<').trim_end_matches('>'))
}

/// Inline link and image targets (`](target)`), autolinks (`<scheme:…>`) and HTML `<img src>`.
fn inline_refs(text: &str, refs: &mut Vec<MarkdownRef>) {
    let mut at = 0;
    while let Some(found) = text[at..].find(['(', '<']).map(|i| at + i) {
        at = found + 1;
        let rest = &text[at..];
        if text.as_bytes()[found] == b'(' {
            if found > 0 && text.as_bytes()[found - 1] == b']' {
                refs.push(MarkdownRef::Link(inline_target(rest).to_owned()));
            }
        } else if is_img_tag(rest) {
            let tag = rest.split_once('>').map_or(rest, |(tag, _)| tag);
            refs.push(MarkdownRef::HtmlImage(img_src(tag).to_owned()));
        } else if let Some((link, _)) = rest.split_once('>').filter(|(link, _)| is_autolink(link)) {
            refs.push(MarkdownRef::Link(link.to_owned()));
        }
    }
}

/// Whether `rest`, read after a `<`, opens an HTML `<img` tag.
fn is_img_tag(rest: &str) -> bool {
    rest.get(..3).is_some_and(|name| name.eq_ignore_ascii_case("img"))
        && rest[3..].chars().next().is_none_or(|next| next.is_whitespace() || matches!(next, '/' | '>'))
}

/// An inline target: `<…>`, or up to the first space or the `)` that closes it.
fn inline_target(rest: &str) -> &str {
    let rest = rest.trim_start();
    if let Some(bracketed) = rest.strip_prefix('<') {
        return bracketed.split('>').next().unwrap_or(bracketed);
    }
    let mut depth = 0usize;
    for (i, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' if depth == 0 => return &rest[..i],
            ')' => depth -= 1,
            ch if ch.is_whitespace() => return &rest[..i],
            _ => {}
        }
    }
    rest
}

/// The `src` of an HTML `<img …` tag, quoted or not; empty when it has none.
fn img_src(tag: &str) -> &str {
    let Some(at) = tag.to_ascii_lowercase().find("src=") else { return "" };
    let value = &tag[at + 4..];
    match value.chars().next() {
        Some(quote @ ('"' | '\'')) => value[1..].split(quote).next().unwrap_or(""),
        _ => value.split(char::is_whitespace).next().unwrap_or(""),
    }
}

/// The scheme of a URL, as CommonMark reads one: 2 to 32 characters before the first colon. A
/// drive letter (`C:`) is none.
fn url_scheme(target: &str) -> Option<&str> {
    let (scheme, _) = target.split_once(':')?;
    let valid = (2..=32).contains(&scheme.len())
        && scheme.starts_with(|ch: char| ch.is_ascii_alphabetic())
        && scheme.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '.' | '-'));
    valid.then_some(scheme)
}

/// A CommonMark autolink body (`<https://…>`): a URL with no spaces.
fn is_autolink(body: &str) -> bool {
    url_scheme(body).is_some() && !body.contains(char::is_whitespace)
}

/// Why a reference from a file in the bundle folder `from_dir` does not travel with a bundle
/// holding `bundle`'s paths, or `None` when it does: a web or mail link, an anchor, or a
/// relative link to a file in the bundle.
fn unportable_reason(target: &str, from_dir: &str, bundle: &HashSet<String>) -> Option<&'static str> {
    let target = target.trim();
    if target.is_empty() || target.starts_with('#') {
        return None;
    }
    if let Some(scheme) = url_scheme(target) {
        return match scheme.to_ascii_lowercase().as_str() {
            "http" | "https" | "mailto" => None,
            "data" => Some("embeds a data: URI"),
            "file" => Some("links to a local file"),
            _ => Some("uses a link scheme that is not portable"),
        };
    }
    let bytes = target.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/') {
        return Some("links to a local Windows path");
    }
    if target.starts_with(['/', '\\']) {
        return Some("links to a local absolute path");
    }
    let path = target.split(['#', '?']).next().unwrap_or_default();
    if path.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = from_dir.split('/').collect();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Some("links outside the exported bundle");
                }
            }
            part => parts.push(part),
        }
    }
    if bundle.contains(&parts.join("/")) {
        return None;
    }
    let markdown = std::path::Path::new(path).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("md"));
    Some(if markdown {
        "links to Markdown this export does not include"
    } else {
        "references a file this export does not include"
    })
}

/// One spec as a portable bundle carries it: its `SPEC.md` body and criteria, and the related
/// Markdown an import appended to its body, each as a file of its own.
struct PortableSpec<'a> {
    spec: &'a ProjectSpec,
    body: &'a str,
    criteria: Vec<SpecCriterion>,
    related: Vec<SpecExportFile>,
}

impl<'a> PortableSpec<'a> {
    fn new(spec: &'a ProjectSpec, criteria: Vec<SpecCriterion>) -> Self {
        let (body, related) = split_related_markdown(&spec.body_md).unwrap_or((&spec.body_md, Vec::new()));
        let mut related: Vec<SpecExportFile> = related
            .into_iter()
            .map(|(path, content)| SpecExportFile { path: format!("{}/{path}", spec.slug), content: content + "\n" })
            .collect();
        related.sort_by(|a, b| a.path.cmp(&b.path));
        Self { spec, body, criteria, related }
    }

    /// Explicit warnings for every reference of the spec that does not travel with the bundle
    /// holding `bundle`'s paths, in the order its files read: its `SPEC.md` (objective, body,
    /// milestones, criteria), then each related file.
    fn add_warnings(&self, bundle: &HashSet<String>, warnings: &mut Vec<String>) {
        let file = spec_bundle_path(&self.spec.slug);
        add_portable_warnings(&file, "objective", &self.spec.objective, bundle, warnings);
        add_portable_warnings(&file, "body", self.body, bundle, warnings);
        for ms in parse_milestones(&self.spec.milestones_json) {
            let text = format!("{}\n{}", ms.title, ms.summary.unwrap_or_default());
            add_portable_warnings(&file, &format!("milestone {}", ms.id), &text, bundle, warnings);
        }
        for c in &self.criteria {
            add_portable_warnings(&file, &format!("criterion {}", c.seq), &c.text, bundle, warnings);
        }
        for related in &self.related {
            add_portable_warnings(&related.path, "text", &related.content, bundle, warnings);
        }
    }
}

/// Adds to `warnings` each reference in `markdown`, the `field` of the bundle file `file`, that
/// does not travel with the bundle holding `bundle`'s paths, each said once.
fn add_portable_warnings(
    file: &str,
    field: &str,
    markdown: &str,
    bundle: &HashSet<String>,
    warnings: &mut Vec<String>,
) {
    let from_dir = file.rsplit_once('/').map_or("", |(dir, _)| dir);
    for reference in markdown_refs(markdown) {
        let warning = match reference {
            MarkdownRef::HtmlImage(src) => {
                format!("{file}: {field} uses an HTML <img> tag, which portable Markdown does not carry: {src}")
            }
            MarkdownRef::Link(target) => match unportable_reason(&target, from_dir, bundle) {
                Some(reason) => format!("{file}: {field} {reason}: {target}"),
                None => continue,
            },
        };
        if !warnings.contains(&warning) {
            warnings.push(warning);
        }
    }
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
                return Err(BoardError::NotAllowed(LEAD_WITHOUT_FEATURE.to_owned()));
            }
        }
        Ok((live_project, live_caller))
    }

    /// The feature a new spec is linked to: a Lead's one open or reopened feature, so the spec is
    /// in its scope from the start; none for the person or the Chief. A Lead holding none or
    /// several is refused, as the spec would belong to none of them.
    fn lead_feature_for_new_spec(&self, caller: &Caller, project: &Project) -> Result<Option<i64>, BoardError> {
        let Caller::Member(lead) = caller else { return Ok(None) };
        if lead.role != MemberRole::Lead {
            return Ok(None);
        }
        match self.lead_open_features(lead, project)?.as_slice() {
            [] => Err(BoardError::NotAllowed(LEAD_WITHOUT_FEATURE.to_owned())),
            [feature] => Ok(Some(feature.id)),
            _ => Err(BoardError::NotAllowed(
                "a Lead holding several open features cannot create a spec: ask the Chief to create it and link it \
                 to the intended feature"
                    .to_owned(),
            )),
        }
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

    /// A Lead links or unlinks only a task of its own open or reopened feature, on a spec already
    /// in that feature's scope: never onto a spec with no links (a Chief's, or one whose links
    /// were all removed), which would make the spec its own.
    fn require_lead_task_and_spec_scope(
        &self,
        caller: &Caller,
        project: &Project,
        spec_id: i64,
        task_id: i64,
    ) -> Result<(), BoardError> {
        if let Caller::Member(lead) = caller {
            if lead.role == MemberRole::Lead && !self.lead_owns_task(lead, project, task_id)? {
                return Err(BoardError::NotAllowed(
                    "a Lead may only link or unlink tasks of its own open or reopened feature".to_owned(),
                ));
            }
        }
        self.require_lead_spec_scope(caller, project, spec_id)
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
            let memory_seqs = self.ledger.spec_current_memory_seqs(project.id, spec.id)?;
            let mut rows = Vec::with_capacity(memory_seqs.len());
            for seq in memory_seqs {
                // As Memory search shows by default: a superseded, withdrawn, or cancelled-source
                // record (including a cancelled task deleted since) is history, and this view has
                // no field to mark it so.
                let current = self.ledger.memory_get_by_seq(project.id, seq)?.filter(|rec| {
                    rec.superseded_by_seq.is_none() && !rec.source_task_cancelled && rec.withdrawn_at_ms.is_none()
                });
                if let Some(rec) = current {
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
    /// A `Lead`'s spec is linked to its one open/reopened feature in the same transaction, so it
    /// is in that Lead's scope from the start; a Lead holding several is refused, as the spec
    /// would belong to none of them.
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
            let lead_feature = self.lead_feature_for_new_spec(&live_caller, &live_project)?;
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
                    created_at_ms: None,
                    updated_at_ms: None,
                    now_ms: self.now(),
                })
                .map_err(|err| match err {
                    LedgerError::SpecSlugExists => {
                        BoardError::Refused(format!("spec {slug:?} already exists in this project"))
                    }
                    other => BoardError::Ledger(other),
                })?;
            if let Some(feature_id) = lead_feature {
                self.ledger.spec_link_task(live_project.id, created.id, feature_id)?;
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
            if status == NativeSpecStatus::Paused {
                self.hold_queued_tasks_for_paused_spec(live_project.id, spec.id)?;
            } else if spec.status == NativeSpecStatus::Paused {
                // Resumed: the routing guard rechecks every other linked spec and each `--needs`,
                // and only lined tasks start, so cancelled work stays cancelled.
                self.dispatch_all_free_slots(live_project.id)?;
            }
            self.build_native_spec_view(&live_project, updated, true)
        })
    }

    /// Holds every task linked to the paused `spec_id` that is given but not yet read (`Queued`)
    /// back at the head of its member's line, the same member and route kept, then gives each
    /// slot this frees its next task that may start (`m-4662` #1). Work under way is not
    /// touched, nor a task sent back for rework or moved on after its member read it: that
    /// work has started, and its unread instruction carries what it needs.
    ///
    /// Its unread messages are retired as replaced, as an exhausted dispatch's are on
    /// reassignment: never read, so the next give is not taken for a send-back. Unread notes
    /// from people are kept in the brief (never for a `--blind` task).
    fn hold_queued_tasks_for_paused_spec(&self, project_id: i64, spec_id: i64) -> Result<(), BoardError> {
        let now = self.now();
        let mut held_any = false;
        // Newest first: each goes to the head of the line, so the oldest ends up first.
        for task_id in self.ledger.spec_task_ids(project_id, spec_id)?.into_iter().rev() {
            let Some(task) = self.ledger.task(task_id)?.filter(|task| task.state == TaskState::Queued) else {
                continue;
            };
            let Some(holder) = task.assignee else { continue };
            if self.ledger.task_instructions(task.id)?.iter().any(|told| told.read_at_ms.is_some()) {
                continue;
            }
            let unread: Vec<Message> =
                self.ledger.unread_for_member(holder)?.into_iter().filter(|msg| msg.task_id == Some(task.id)).collect();
            if task.blind != Some(true) {
                let mut brief = task.brief.clone();
                for msg in unread.iter().filter(|msg| msg.kind == MessageKind::Note && msg.from != Party::Board) {
                    brief = text::brief_told(&brief, &self.writer_name(msg.from)?, &msg.body);
                }
                if brief != task.brief {
                    self.ledger.task_set_brief(task.id, &brief)?;
                }
            }
            for msg in &unread {
                self.ledger.message_set_withheld(msg.id, Some(Withheld::Replaced))?;
                self.ledger.message_set_said_unreached(msg.id, false)?;
            }
            self.ledger.conversation_archive_one(holder, task.id, now, false)?;
            self.ledger.reminder_clear(holder, Some(task.id))?;
            self.new_round(task.id)?;
            self.ledger.task_line_up_head(task.id, now)?;
            held_any = true;
        }
        if held_any {
            self.dispatch_all_free_slots(project_id)?;
        }
        Ok(())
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
            self.require_lead_task_and_spec_scope(&live_caller, &live_project, spec.id, task_id)?;
            self.ledger.spec_link_task(live_project.id, spec.id, task_id).map_err(|err| match err {
                LedgerError::SpecCrossProject(_) => {
                    BoardError::NotFound(format!("task {} does not exist in this project", task_label(task_id)))
                }
                other => BoardError::Ledger(other),
            })?;
            if spec.status == NativeSpecStatus::Paused {
                self.hold_queued_tasks_for_paused_spec(live_project.id, spec.id)?;
            }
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
            self.require_lead_task_and_spec_scope(&live_caller, &live_project, spec.id, task_id)?;
            let unlinked = self.ledger.spec_unlink_task(live_project.id, spec.id, task_id)?;
            if unlinked && spec.status == NativeSpecStatus::Paused {
                self.dispatch_all_free_slots(live_project.id)?;
            }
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

    /// Exports one or all host-stored Native Specs of `project` as a portable Markdown bundle,
    /// in slug order: `<slug>/SPEC.md` for each, followed by the related Markdown an import
    /// appended to its body, each back at `<slug>/<path>`; and for a whole-project export an
    /// `INDEX.md` first. Carries no private Board tasks and no CF4 Memory. Each reference, from
    /// any file, that does not travel with the bundle (a local path or file, an attachment,
    /// Markdown outside it, an HTML
    /// image, a `data:` URI) is kept as written and named in `warnings`. Permitted for `Person`
    /// (even on archived projects), `Chief`, and `Lead`; hard-refused for `Counsel` and taking
    /// roles.
    pub fn native_spec_export(
        &self,
        caller: &Caller,
        project: &Project,
        slug: Option<&str>,
    ) -> Result<SpecExportBundle, BoardError> {
        self.ledger.read_snapshot(|| {
            let (live_project, live_caller) = self.begin_spec_read(caller, project)?;
            require_spec_exporter(&live_caller)?;
            let mut specs = match slug {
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
            specs.sort_by(|a, b| a.slug.cmp(&b.slug));
            let with_index = slug.is_none() && !specs.is_empty();
            let mut portable = Vec::with_capacity(specs.len());
            for spec in &specs {
                portable.push(PortableSpec::new(spec, self.ledger.spec_criteria_list(live_project.id, spec.id)?));
            }
            let mut bundle: HashSet<String> = HashSet::new();
            if with_index {
                bundle.insert(INDEX_MD.to_owned());
            }
            for spec in &portable {
                bundle.insert(spec_bundle_path(&spec.spec.slug));
                bundle.extend(spec.related.iter().map(|file| file.path.clone()));
            }

            let mut files = Vec::with_capacity(bundle.len());
            let mut warnings = Vec::new();
            let mut index = Vec::with_capacity(specs.len());
            for spec in portable {
                spec.add_warnings(&bundle, &mut warnings);
                files.push(SpecExportFile {
                    path: spec_bundle_path(&spec.spec.slug),
                    content: render_portable_spec_md(spec.spec, spec.body, &spec.criteria),
                });
                files.extend(spec.related);
                index.push((spec.spec, compute_progress(&spec.criteria, &[])));
            }
            if with_index {
                files.insert(
                    0,
                    SpecExportFile {
                        path: INDEX_MD.to_owned(),
                        content: render_portable_index_md(&live_project, &index),
                    },
                );
            }
            Ok(SpecExportBundle {
                project_slug: live_project.slug,
                exported_at_ms: self.now(),
                spec_count: u32::try_from(specs.len()).unwrap_or(u32::MAX),
                files,
                warnings,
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
        SpecImportCollisionPolicy, SpecImportUnsupportedFile, SpecMilestoneView,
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
        memory_record(board, project_id, summary, None, None)
    }

    /// A verification record, from `source_task_id`'s work when given, superseding
    /// `supersedes_id` when given.
    fn memory_record(
        board: &Board,
        project_id: i64,
        summary: &str,
        source_task_id: Option<i64>,
        supersedes_id: Option<i64>,
    ) -> cf_ledger::MemoryRecord {
        board
            .ledger()
            .memory_add(&cf_ledger::NewMemoryRecord {
                project_id,
                author_id: None,
                author_name: "you",
                author_role: "person",
                created_at_ms: 11,
                origin: MemoryOrigin::Save,
                scope: if source_task_id.is_some() { MemoryScope::Task } else { MemoryScope::Project },
                source_task_id,
                kind: MemoryKind::Verification,
                topic: MemoryTopic::Test,
                summary: Some(summary),
                limitation: MemoryLimitation::NoneStated,
                basis: MemoryBasis::Observed,
                task_outcome: None,
                attempt: None,
                verdict: Some(MemoryVerdict::Fail),
                supersedes_id,
            })
            .unwrap()
    }

    /// A project with its Chief and two workers, each in a slot of its own.
    struct Team {
        board: Board,
        project: Project,
        chief: Caller,
        w1: Caller,
        w2: Caller,
    }

    fn team() -> Team {
        team_at(1_000)
    }

    /// [`team`] on a clock standing at `now_ms`.
    fn team_at(now_ms: u64) -> Team {
        let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(now_ms)));
        let project = board.ledger().project_add("demo", "Demo", "/work/demo", 1).unwrap();
        let chief = Caller::Member(add_member(&board, project.id, "chief", MemberRole::Chief));
        let w1 = Caller::Member(add_member(&board, project.id, "w1", MemberRole::Worker));
        let w2 = Caller::Member(add_member(&board, project.id, "w2", MemberRole::Worker));
        Team { board, project, chief, w1, w2 }
    }

    impl Team {
        fn spec(&self, slug: &str) {
            let input = NativeSpecCreateInput {
                slug,
                title: slug,
                priority: NativeSpecPriority::Medium,
                objective: "",
                body_md: "",
                milestones: &[],
                criteria: &[],
            };
            self.board.native_spec_create(&self.chief, &self.project, &input).unwrap();
        }

        fn set_status(&self, slug: &str, status: NativeSpecStatus) -> NativeSpecView {
            self.board.native_spec_set_status(&self.chief, &self.project, slug, status).unwrap()
        }

        fn link(&self, slug: &str, task: &Task) -> NativeSpecView {
            self.board.native_spec_link_task(&self.chief, &self.project, slug, task.id).unwrap()
        }

        fn unlink(&self, slug: &str, task: &Task) -> NativeSpecView {
            self.board.native_spec_unlink_task(&self.chief, &self.project, slug, task.id).unwrap()
        }

        /// A task the Chief writes and gives to `to` at once.
        fn given(&self, title: &str, to: &str) -> Task {
            self.board.task_new_given(&self.chief, &self.project, title, "Do it.", to).unwrap()
        }

        /// A written task the Chief gives to `to` by name.
        fn assign(&self, task: &Task, to: &str) -> Task {
            let (task, member) = self.board.may_assign(&self.chief, &self.project, task.id, to).unwrap();
            self.board.assigned(&self.chief, &task, &member).unwrap()
        }

        fn task(&self, task: &Task) -> Task {
            self.board.ledger().task(task.id).unwrap().unwrap()
        }

        fn state(&self, task: &Task) -> TaskState {
            self.task(task).state
        }

        fn id_of(caller: &Caller) -> i64 {
            match caller {
                Caller::Member(member) => member.id,
                Caller::Person => panic!("the person is not a team member"),
            }
        }

        /// The task messages `task` was given with, withheld ones too, oldest first.
        fn gives(&self, task: &Task) -> Vec<Message> {
            let messages = self.board.ledger().task_messages(task.id).unwrap();
            messages.into_iter().filter(|msg| msg.kind == MessageKind::Task).collect()
        }
    }

    #[test]
    fn pause_wins_across_linked_specs_until_each_is_resumed_or_unlinked() {
        let t = team();
        let first = t.board.task_new(&t.chief, &t.project, "First", "Do it.").unwrap();
        let second = t.board.task_new(&t.chief, &t.project, "Second", "Do it.").unwrap();
        for slug in ["spec-a", "spec-b"] {
            t.spec(slug);
            t.link(slug, &first);
            t.link(slug, &second);
            t.set_status(slug, NativeSpecStatus::Paused);
        }

        // Backlog tasks of a paused spec, given by name, wait in their members' lines.
        let first = t.assign(&first, "w1");
        let second = t.assign(&second, "w2");
        assert_eq!((first.state, first.assignee), (TaskState::Lined, Some(Team::id_of(&t.w1))));
        assert_eq!((second.state, second.assignee), (TaskState::Lined, Some(Team::id_of(&t.w2))));

        // Resuming one spec is not enough while another linked spec stays paused.
        let view = t.set_status("spec-a", NativeSpecStatus::Active);
        assert!(view.linked_tasks.iter().all(|linked| linked.blocked_by_paused_spec));
        assert_eq!((t.state(&first), t.state(&second)), (TaskState::Lined, TaskState::Lined));

        // Unlinking the last paused spec releases a task; resuming it releases the other.
        t.unlink("spec-b", &second);
        assert_eq!((t.state(&first), t.state(&second)), (TaskState::Lined, TaskState::Queued));
        let view = t.set_status("spec-b", NativeSpecStatus::Active);
        assert_eq!(t.state(&first), TaskState::Queued);
        // The view is built after the resume's dispatch.
        assert_eq!(view.linked_tasks.len(), 1);
        assert_eq!(view.linked_tasks[0].state, TaskState::Queued);
        assert!(!view.linked_tasks[0].blocked_by_paused_spec);
    }

    #[test]
    fn a_routed_task_of_a_paused_spec_waits_for_its_slot_until_resumed() {
        let t = team();
        t.spec("held");
        let busy = [t.given("Busy 1", "w1"), t.given("Busy 2", "w2")];
        let routed = t
            .board
            .task_new_routed(&t.chief, &t.project, "Routed", "Any worker.", MemberRole::Worker, cf_proto::Tier::Complex)
            .unwrap();
        assert_eq!((routed.state, routed.assignee), (TaskState::Lined, None));
        t.link("held", &routed);
        t.set_status("held", NativeSpecStatus::Paused);

        // A slot frees: the routed task of the paused spec is not given to it.
        t.board.task_cancel(&t.chief, &t.project, busy[0].id, None).unwrap();
        assert_eq!((t.state(&routed), t.task(&routed).assignee), (TaskState::Lined, None));

        t.set_status("held", NativeSpecStatus::Active);
        let given = t.task(&routed);
        assert_eq!((given.state, given.assignee), (TaskState::Queued, Some(Team::id_of(&t.w1))));
    }

    #[test]
    fn pause_parks_unread_given_tasks_and_gives_their_slot_to_the_next_in_line() {
        let t = team();
        t.spec("held");
        let first = t.given("First", "w1");
        let behind = t.given("Behind", "w1");
        assert_eq!((first.state, behind.state), (TaskState::Queued, TaskState::Lined));
        t.link("held", &first);
        t.board.say_about(&t.chief, &t.project, "w1", "Use the new API.", Some(first.id)).unwrap();

        t.set_status("held", NativeSpecStatus::Paused);
        let parked = t.task(&first);
        assert_eq!((parked.state, parked.assignee), (TaskState::Lined, Some(Team::id_of(&t.w1))));
        assert!(parked.brief.contains("Use the new API."), "an unread note is kept in the brief");
        assert_eq!(t.state(&behind), TaskState::Queued, "the freed slot takes the next task in line");
        let retired = &t.gives(&first)[0];
        assert_eq!((retired.withheld, retired.read_at_ms), (Some(Withheld::Replaced), None));

        // The worker reads only the task behind, finishes it, and the parked task still waits.
        let read = t.board.inbox(&t.w1, &t.project).unwrap();
        assert!(read.iter().all(|msg| msg.task_id != Some(first.id)));
        t.board.task_finish(&t.w1, Some(behind.id), "Done.").unwrap();
        t.board.accepted(behind.id).unwrap();
        assert_eq!(t.state(&first), TaskState::Lined);

        // Each resume gives it anew, as never given before: no send-back text, cycle after cycle.
        for _ in 0..2 {
            t.set_status("held", NativeSpecStatus::Active);
            let given = t.task(&first);
            assert_eq!(given.state, TaskState::Queued);
            let latest = t.gives(&first).pop().unwrap();
            assert_eq!(latest.body, text::task_body(&task_label(first.id), &given.title, &given.brief));
            assert_eq!(t.board.ledger().task_instructions(first.id).unwrap().len(), 1);
            t.set_status("held", NativeSpecStatus::Paused);
            assert_eq!(t.state(&first), TaskState::Lined);
        }

        // Linking a given, unread task to a paused spec parks it too.
        let third = t.given("Third", "w2");
        assert_eq!(third.state, TaskState::Queued);
        t.link("held", &third);
        assert_eq!(t.state(&third), TaskState::Lined);
    }

    #[test]
    fn pause_lets_work_under_way_finish_and_planning_go_on() {
        let t = team();
        t.spec("held");
        let working = t.given("Working", "w1");
        let waiting = t.given("Waiting", "w2");
        t.board.inbox(&t.w1, &t.project).unwrap();
        t.board.inbox(&t.w2, &t.project).unwrap();
        t.board.ask(&t.w2, Some(waiting.id), "Which file?").unwrap();
        t.link("held", &working);
        t.link("held", &waiting);
        t.set_status("held", NativeSpecStatus::Paused);
        assert_eq!((t.state(&working), t.state(&waiting)), (TaskState::Working, TaskState::Waiting));

        // The Chief keeps planning while the spec is paused.
        let planned = t.board.task_new(&t.chief, &t.project, "Planned", "Later.").unwrap();
        let view = t.link("held", &planned);
        assert_eq!(view.linked_tasks.len(), 3);
        let edit =
            NativeSpecUpdateInput { objective: Some("Planned while paused."), ..NativeSpecUpdateInput::default() };
        t.board.native_spec_update(&t.chief, &t.project, "held", &edit).unwrap();

        // Work under way finishes; sent back, it has started already and keeps its note.
        t.board.task_finish(&t.w1, Some(working.id), "Done.").unwrap();
        t.board.rework(&t.chief, &t.project, working.id, "Fix the typo.").unwrap();
        t.set_status("held", NativeSpecStatus::Paused);
        assert_eq!(t.state(&working), TaskState::Queued);
        let read = t.board.inbox(&t.w1, &t.project).unwrap();
        assert!(read.iter().any(|msg| msg.task_id == Some(working.id) && msg.body.contains("Fix the typo.")));
        assert_eq!(t.state(&working), TaskState::Working);
    }

    #[test]
    fn resume_waits_for_needs_and_never_revives_cancelled_work() {
        let t = team();
        t.spec("held");
        let needed = t.board.task_new(&t.chief, &t.project, "Needed", "First this.").unwrap();
        let needing = t
            .board
            .task_new_given_as(&t.chief, &t.project, "Needing", "Then this.", "w1", None, &[needed.id], None)
            .unwrap();
        let dropped = t.given("Dropped", "w2");
        t.link("held", &needing);
        t.link("held", &dropped);
        t.set_status("held", NativeSpecStatus::Paused);
        assert_eq!((t.state(&needing), t.state(&dropped)), (TaskState::Lined, TaskState::Lined));
        t.board.task_cancel(&t.chief, &t.project, dropped.id, None).unwrap();

        t.set_status("held", NativeSpecStatus::Active);
        assert_eq!(t.state(&needing), TaskState::Lined, "its need is unfinished");
        assert_eq!(t.state(&dropped), TaskState::Cancelled);

        // Once what it needs is accepted, it starts.
        t.assign(&needed, "w2");
        t.board.inbox(&t.w2, &t.project).unwrap();
        t.board.task_finish(&t.w2, Some(needed.id), "Done.").unwrap();
        t.board.accepted(needed.id).unwrap();
        assert_eq!(t.state(&needing), TaskState::Queued);
        assert_eq!(t.state(&dropped), TaskState::Cancelled);
    }

    #[test]
    fn linked_memory_shows_current_records_and_completion_never_accepts() {
        let t = team();
        let criteria = ["Fast", "Safe", "Small"].map(|text| SpecCriterionInput { seq: None, text: text.into() });
        let input = NativeSpecCreateInput {
            slug: "evidence",
            title: "Evidence",
            priority: NativeSpecPriority::High,
            objective: "",
            body_md: "",
            milestones: &[],
            criteria: &criteria,
        };
        t.board.native_spec_create(&t.chief, &t.project, &input).unwrap();
        for seq in [1, 2] {
            t.board.native_spec_criterion_accept(&t.chief, &t.project, "evidence", seq, true).unwrap();
        }

        let dropped = t.given("Dropped", "w2");
        let current = seed_memory(&t.board, t.project.id, "Current finding.");
        let old = seed_memory(&t.board, t.project.id, "Old finding.");
        let newer = memory_record(&t.board, t.project.id, "Newer finding.", None, Some(old.id));
        let from_dropped = memory_record(&t.board, t.project.id, "Dropped finding.", Some(dropped.id), None);
        t.board.task_cancel(&t.chief, &t.project, dropped.id, None).unwrap();
        for rec in [&current, &old, &newer, &from_dropped] {
            t.board.native_spec_link_memory(&t.chief, &t.project, "evidence", rec.seq).unwrap();
        }

        // A linked task finished and accepted accepts no criterion.
        let built = t.given("Build", "w1");
        t.link("evidence", &built);
        t.board.inbox(&t.w1, &t.project).unwrap();
        t.board.task_finish(&t.w1, Some(built.id), "Built.").unwrap();
        t.board.accepted(built.id).unwrap();

        let view = t.board.native_spec_get(&t.chief, &t.project, "evidence").unwrap();
        let handles: Vec<&str> = view.linked_memory.iter().map(|rec| rec.handle.as_str()).collect();
        assert_eq!(handles, [memory_label(current.seq), memory_label(newer.seq)]);
        let accepted: Vec<bool> = view.criteria.iter().map(|c| c.accepted).collect();
        assert_eq!(accepted, [true, true, false]);
        assert_eq!(view.progress.criteria_accepted, 2);

        // Changing one criterion flags it alone; the other acceptance stands.
        let edited = [(1, "Fast"), (2, "Safe under load"), (3, "Small")]
            .map(|(seq, text)| SpecCriterionInput { seq: Some(seq), text: text.into() });
        let edit = NativeSpecUpdateInput { criteria: Some(&edited), ..NativeSpecUpdateInput::default() };
        let view = t.board.native_spec_update(&t.chief, &t.project, "evidence", &edit).unwrap();
        let flags: Vec<(bool, bool)> = view.criteria.iter().map(|c| (c.accepted, c.needs_recheck)).collect();
        assert_eq!(flags, [(true, false), (true, true), (false, false)]);
        assert_eq!(view.progress.criteria_accepted, 1);
    }

    #[test]
    fn linked_memory_excludes_cancelled_then_deleted_and_withdrawn_while_retaining_completed_deleted() {
        let t = team();
        t.spec("maintenance");

        let t_done = t.given("Completed source", "w1");
        t.board.inbox(&t.w1, &t.project).unwrap();
        let m_completed = memory_record(&t.board, t.project.id, "Completed task finding.", Some(t_done.id), None);
        t.board.task_finish(&t.w1, Some(t_done.id), "Done.").unwrap();
        t.board.accepted(t_done.id).unwrap();

        let t_cancel_single = t.given("Cancelled single source", "w2");
        let m_cancel_single =
            memory_record(&t.board, t.project.id, "Cancelled single finding.", Some(t_cancel_single.id), None);
        t.board.task_cancel(&t.chief, &t.project, t_cancel_single.id, Some("dropped")).unwrap();

        let t_cancel_bulk = t.board.task_new(&t.chief, &t.project, "Cancelled bulk source", "b").unwrap();
        let m_cancel_bulk =
            memory_record(&t.board, t.project.id, "Cancelled bulk finding.", Some(t_cancel_bulk.id), None);
        t.board.task_cancel(&t.chief, &t.project, t_cancel_bulk.id, Some("dropped")).unwrap();

        let m_withdrawn = seed_memory(&t.board, t.project.id, "Withdrawn finding.");
        let m_current = seed_memory(&t.board, t.project.id, "Active finding.");

        for rec in [&m_completed, &m_cancel_single, &m_cancel_bulk, &m_withdrawn, &m_current] {
            t.board.native_spec_link_memory(&t.chief, &t.project, "maintenance", rec.seq).unwrap();
        }

        // Delete completed task (single), cancelled task (single), cancelled task (bulk), and withdraw `m_withdrawn`.
        t.board.task_delete(&Caller::Person, &t.project, t_done.id).unwrap();
        t.board.task_delete(&Caller::Person, &t.project, t_cancel_single.id).unwrap();
        t.board.tasks_delete_finished(&Caller::Person, &t.project).unwrap();
        t.board.memory_withdraw(&Caller::Person, &t.project, m_withdrawn.seq).unwrap();

        // Confirm DB state of detached rows: completed has source_cancelled = false, cancelled-deleted have true.
        let rec_done = t.board.ledger().memory_get_by_seq(t.project.id, m_completed.seq).unwrap().unwrap();
        assert_eq!((rec_done.source_task_id, rec_done.source_task_cancelled), (None, false));
        for seq in [m_cancel_single.seq, m_cancel_bulk.seq] {
            let rec = t.board.ledger().memory_get_by_seq(t.project.id, seq).unwrap().unwrap();
            assert_eq!((rec.source_task_id, rec.source_task_cancelled), (None, true));
        }

        let view = t.board.native_spec_get(&t.chief, &t.project, "maintenance").unwrap();
        let handles: Vec<&str> = view.linked_memory.iter().map(|m| m.handle.as_str()).collect();
        assert_eq!(handles, [memory_label(m_completed.seq), memory_label(m_current.seq)]);
    }

    #[test]
    fn portable_export_is_ordered_indexed_and_names_what_does_not_travel() {
        let t = team();
        let body = "\
See [the other spec](../zeta/SPEC.md#plan), [this one](./SPEC.md), [web](https://example.com/a(b)), \
[top](#objective) and <https://example.com/auto>.
Prose stays prose: Pause/Resume, On/Off, BCU-07/08, and/or.
![diagram](diagram.png) [report](../other/REPORT.md) [abs](/Users/me/notes.md) [win](C:\\docs\\plan.pdf)
[local](file:///tmp/x.md) <img src=\"shot.jpg\"> ![blob](data:image/png;base64,AAAA) [ide](vscode://open)
[twice](diagram.png)
`[code](/in/code/span)`

```mermaid
graph TD; A[\"x\"] --> B; click A \"/in/fence\"
```

[ref]: ./assets/spec.zip
[^1]: A footnote, not a link target.
";
        let milestones = [SpecMilestoneView {
            id: "m1".into(),
            title: "Phase 1".into(),
            status: "done".into(),
            summary: Some("Evidence in [the log](logs/run.txt).".into()),
        }];
        let criteria = [SpecCriterionInput { seq: None, text: "Works".into() }];
        for (slug, title, objective) in
            [("zeta", "Zeta [beta]", ""), ("alpha", "Alpha", "Read [Zeta](../zeta/SPEC.md).")]
        {
            let input = NativeSpecCreateInput {
                slug,
                title,
                priority: NativeSpecPriority::High,
                objective,
                body_md: if slug == "alpha" { body } else { "" },
                milestones: if slug == "alpha" { &milestones } else { &[] },
                criteria: &criteria,
            };
            t.board.native_spec_create(&t.chief, &t.project, &input).unwrap();
        }
        t.board.native_spec_criterion_accept(&t.chief, &t.project, "alpha", 1, true).unwrap();
        let recheck = NativeSpecUpdateInput { recheck_seqs: &[1], ..NativeSpecUpdateInput::default() };
        t.board.native_spec_update(&t.chief, &t.project, "alpha", &recheck).unwrap();
        t.set_status("zeta", NativeSpecStatus::Paused);
        // Private Board and Memory records linked to the specs never travel.
        let private = t.given("PRIVATE-TASK-TITLE", "w1");
        let memory = seed_memory(&t.board, t.project.id, "PRIVATE-MEMORY-SUMMARY");
        for slug in ["alpha", "zeta"] {
            t.link(slug, &private);
            t.board.native_spec_link_memory(&t.chief, &t.project, slug, memory.seq).unwrap();
        }

        let bundle = t.board.native_spec_export(&t.chief, &t.project, None).unwrap();
        assert_eq!(bundle, t.board.native_spec_export(&t.chief, &t.project, None).unwrap(), "deterministic");
        let paths: Vec<&str> = bundle.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["INDEX.md", "alpha/SPEC.md", "zeta/SPEC.md"]);
        assert_eq!(bundle.spec_count, 2);
        assert_eq!(
            bundle.files[0].content,
            "# Specs of Demo\n\n\
             - [Alpha](./alpha/SPEC.md): active, high priority, 0/1 criteria accepted, 1 to recheck\n\
             - [Zeta \\[beta\\]](./zeta/SPEC.md): paused, high priority, 0/1 criteria accepted\n"
        );
        let alpha = &bundle.files[1].content;
        assert!(alpha.contains(body.trim()), "the body travels exactly as written");
        assert!(alpha.contains("- [ ] (1) Works *(accepted before; needs recheck)*"));
        for file in &bundle.files {
            for private_text in
                ["PRIVATE-TASK-TITLE", "PRIVATE-MEMORY-SUMMARY", &task_label(private.id), &memory_label(memory.seq)]
            {
                assert!(!file.content.contains(private_text), "{} carries {private_text}", file.path);
            }
        }
        assert_eq!(
            bundle.warnings,
            [
                "alpha/SPEC.md: body references a file this export does not include: diagram.png",
                "alpha/SPEC.md: body links to Markdown this export does not include: ../other/REPORT.md",
                "alpha/SPEC.md: body links to a local absolute path: /Users/me/notes.md",
                "alpha/SPEC.md: body links to a local Windows path: C:\\docs\\plan.pdf",
                "alpha/SPEC.md: body links to a local file: file:///tmp/x.md",
                "alpha/SPEC.md: body uses an HTML <img> tag, which portable Markdown does not carry: shot.jpg",
                "alpha/SPEC.md: body embeds a data: URI: data:image/png;base64,AAAA",
                "alpha/SPEC.md: body uses a link scheme that is not portable: vscode://open",
                "alpha/SPEC.md: body references a file this export does not include: ./assets/spec.zip",
                "alpha/SPEC.md: milestone m1 references a file this export does not include: logs/run.txt",
            ]
        );

        // One spec alone: no index, and a link to a spec left out is named.
        let one = t.board.native_spec_export(&t.chief, &t.project, Some("alpha")).unwrap();
        let paths: Vec<&str> = one.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["alpha/SPEC.md"]);
        assert_eq!(
            &one.warnings[..2],
            [
                "alpha/SPEC.md: objective links to Markdown this export does not include: ../zeta/SPEC.md",
                "alpha/SPEC.md: body links to Markdown this export does not include: ../zeta/SPEC.md#plan",
            ]
        );
    }

    #[test]
    fn markdown_references_are_read_outside_code_and_classified_by_where_they_point() {
        let refs = markdown_refs("[a](x.md \"title\") ![b](<y z.png>) `[c](/code)` <IMG SRC='q.gif'/> <imgur> <a:b>");
        assert_eq!(
            refs,
            [
                MarkdownRef::Link("x.md".into()),
                MarkdownRef::Link("y z.png".into()),
                MarkdownRef::HtmlImage("q.gif".into()),
            ]
        );
        let bundle: HashSet<String> = ["alpha/SPEC.md", "zeta/SPEC.md", "INDEX.md"].map(str::to_owned).into();
        for (target, reason) in [
            ("https://example.com", None),
            ("HTTP://EXAMPLE.COM", None),
            ("mailto:team@example.com", None),
            ("#anchor", None),
            ("?query", None),
            ("SPEC.md#a", None),
            ("../zeta/SPEC.md", None),
            ("../INDEX.md", None),
            ("../../escape.md", Some("links outside the exported bundle")),
            ("zeta/SPEC.md", Some("links to Markdown this export does not include")),
            ("notes.MD", Some("links to Markdown this export does not include")),
            ("a.pdf", Some("references a file this export does not include")),
            ("/abs", Some("links to a local absolute path")),
            ("\\\\server\\share", Some("links to a local absolute path")),
            ("c:/x", Some("links to a local Windows path")),
            ("FILE:///x", Some("links to a local file")),
            ("data:text/plain,hi", Some("embeds a data: URI")),
            ("ftp://example.com", Some("uses a link scheme that is not portable")),
        ] {
            assert_eq!(unportable_reason(target, "alpha", &bundle), reason, "{target}");
        }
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

    /// A task of `project` written by the ledger alone: `assignee`'s, in `state`, given by
    /// `given_by`, under `parent` when given.
    fn task_held(
        board: &Board,
        project: &Project,
        title: &str,
        assignee: &Member,
        state: TaskState,
        given_by: &Member,
        parent: Option<&Task>,
    ) -> Task {
        let ledger = board.ledger();
        let task = ledger.task_add(project.id, title, "b", 10).unwrap();
        ledger.task_set_assignee(task.id, Some(assignee.id), 10).unwrap();
        ledger.task_set_state(task.id, state, 10).unwrap();
        ledger.task_set_given_by(task.id, Some(given_by.id)).unwrap();
        ledger.task_set_parent_feature(task.id, parent.map(|feature| feature.id)).unwrap();
        task
    }

    #[test]
    fn a_lead_never_takes_a_spec_outside_its_one_feature() {
        let t = team();
        let chief = match &t.chief {
            Caller::Member(chief) => chief.clone(),
            Caller::Person => unreachable!(),
        };
        let lead = add_member(&t.board, t.project.id, "lead1", MemberRole::Lead);
        let worker = match &t.w1 {
            Caller::Member(worker) => worker.clone(),
            Caller::Person => unreachable!(),
        };
        let f1 = task_held(&t.board, &t.project, "Feature 1", &lead, TaskState::Working, &chief, None);
        let sub = task_held(&t.board, &t.project, "Sub", &worker, TaskState::Working, &lead, Some(&f1));
        let lead_caller = Caller::Member(lead.clone());
        let not_allowed = |result: Result<NativeSpecView, BoardError>| matches!(result, Err(BoardError::NotAllowed(_)));
        let spec_input = |slug| NativeSpecCreateInput {
            slug,
            title: slug,
            priority: NativeSpecPriority::Medium,
            objective: "",
            body_md: "",
            milestones: &[],
            criteria: &[],
        };

        // (a) Linking its own feature onto the Chief's unlinked spec does not make it the Lead's.
        t.spec("chief-spec");
        assert!(not_allowed(t.board.native_spec_link_task(&lead_caller, &t.project, "chief-spec", f1.id)));
        let chief_spec = t.board.native_spec_get(&t.chief, &t.project, "chief-spec").unwrap();
        assert!(chief_spec.linked_tasks.is_empty());
        let pause = |slug| t.board.native_spec_set_status(&lead_caller, &t.project, slug, NativeSpecStatus::Paused);
        assert!(not_allowed(pause("chief-spec")));

        // (c) Its own spec is linked to its one feature at creation and is its to manage.
        let created = t.board.native_spec_create(&lead_caller, &t.project, &spec_input("lead-spec")).unwrap();
        assert_eq!(created.linked_tasks.len(), 1);
        assert_eq!(created.linked_tasks[0].id, task_label(f1.id));
        let linked = t.board.native_spec_link_task(&lead_caller, &t.project, "lead-spec", sub.id).unwrap();
        assert_eq!(linked.linked_tasks.len(), 2);
        t.board.native_spec_unlink_task(&lead_caller, &t.project, "lead-spec", sub.id).unwrap();
        pause("lead-spec").unwrap();

        // (b) Once the Chief removes every link, the Lead cannot link its way back onto it.
        t.board.native_spec_unlink_task(&t.chief, &t.project, "lead-spec", f1.id).unwrap();
        assert!(not_allowed(t.board.native_spec_link_task(&lead_caller, &t.project, "lead-spec", f1.id)));
        assert!(not_allowed(t.board.native_spec_link_task(&lead_caller, &t.project, "lead-spec", sub.id)));
        assert!(t.board.native_spec_get(&t.chief, &t.project, "lead-spec").unwrap().linked_tasks.is_empty());

        // (d) Holding two features, a Lead creates no spec at all; the Chief still links any task.
        task_held(&t.board, &t.project, "Feature 0", &lead, TaskState::Reopened, &chief, None);
        assert!(not_allowed(t.board.native_spec_create(&lead_caller, &t.project, &spec_input("two-features"))));
        assert!(t.board.ledger().spec_get_by_slug(t.project.id, "two-features").unwrap().is_none());
        t.link("chief-spec", &f1);
    }

    #[test]
    fn export_names_unportable_references_in_criteria_too() {
        let t = team();
        let criteria = ["See [report](report.pdf).", "Matches ![shot](/tmp/a.png).", "Plain [web](https://x.dev)."]
            .map(|text| SpecCriterionInput { seq: None, text: text.into() });
        let input = NativeSpecCreateInput {
            slug: "checked",
            title: "Checked",
            priority: NativeSpecPriority::Low,
            objective: "",
            body_md: "",
            milestones: &[],
            criteria: &criteria,
        };
        t.board.native_spec_create(&t.chief, &t.project, &input).unwrap();
        let bundle = t.board.native_spec_export(&t.chief, &t.project, Some("checked")).unwrap();
        assert_eq!(
            bundle.warnings,
            [
                "checked/SPEC.md: criterion 1 references a file this export does not include: report.pdf",
                "checked/SPEC.md: criterion 2 links to a local absolute path: /tmp/a.png",
            ]
        );
    }

    fn import_file(path: &str, content: &str) -> SpecExportFile {
        SpecExportFile { path: path.to_owned(), content: content.to_owned() }
    }

    /// Previews `files` as a portable bundle into `project`.
    fn preview_import(
        board: &Board,
        caller: &Caller,
        project: &Project,
        files: &[SpecExportFile],
        collision: SpecImportCollisionPolicy,
        slugs: &[&str],
    ) -> Result<cf_proto::SpecImportPreview, BoardError> {
        let slugs: Vec<String> = slugs.iter().map(|slug| (*slug).to_owned()).collect();
        let load = |_: &Project| Ok(SpecImportFiles::portable(files.to_vec()));
        board.native_spec_import_preview(caller, project, load, collision, &slugs)
    }

    /// Applies `files` as a portable bundle into `project`.
    fn apply_import(
        board: &Board,
        caller: &Caller,
        project: &Project,
        files: &[SpecExportFile],
        collision: SpecImportCollisionPolicy,
        slugs: &[&str],
    ) -> Result<cf_proto::SpecImportResult, BoardError> {
        let slugs: Vec<String> = slugs.iter().map(|slug| (*slug).to_owned()).collect();
        let load = |_: &Project| Ok(SpecImportFiles::portable(files.to_vec()));
        board.native_spec_import_apply(caller, project, load, collision, &slugs)
    }

    #[test]
    fn a_portable_export_imports_into_another_project_whole_and_unaccepted() {
        let t = team();
        let milestones = [SpecMilestoneView {
            id: "m1".into(),
            title: "Plan".into(),
            status: "done".into(),
            summary: Some("Agreed.".into()),
        }];
        let criteria =
            ["Tokens rotate.", "Old tokens fail."].map(|text| SpecCriterionInput { seq: None, text: text.into() });
        let body = "Body text first, see [notes](./notes.md).\n\n## Design\n\n![shot](../shared/a.png)";
        let input = NativeSpecCreateInput {
            slug: "auth",
            title: "Auth \"v2\"",
            priority: NativeSpecPriority::High,
            objective: "Rotate tokens.",
            body_md: body,
            milestones: &milestones,
            criteria: &criteria,
        };
        t.board.native_spec_create(&t.chief, &t.project, &input).unwrap();
        for seq in [1, 2] {
            t.board.native_spec_criterion_accept(&t.chief, &t.project, "auth", seq, true).unwrap();
        }
        let changed = [
            SpecCriterionInput { seq: Some(1), text: "Tokens rotate.".into() },
            SpecCriterionInput { seq: Some(2), text: "Old tokens fail at once.".into() },
        ];
        let update = NativeSpecUpdateInput { criteria: Some(&changed), ..NativeSpecUpdateInput::default() };
        t.board.native_spec_update(&t.chief, &t.project, "auth", &update).unwrap();
        let task = t.given("Build", "w1");
        t.link("auth", &task);
        let original = t.set_status("auth", NativeSpecStatus::Paused);
        let bundle = t.board.native_spec_export(&Caller::Person, &t.project, None).unwrap();

        // A second project in the same folder.
        let other = t.board.ledger().project_add("other", "Other", &t.project.dir, 1).unwrap();
        let skip = SpecImportCollisionPolicy::SkipExisting;
        let preview = preview_import(&t.board, &Caller::Person, &other, &bundle.files, skip, &[]).unwrap();
        assert!(preview.valid && preview.skipped_private_history);
        assert!(preview.unsupported_files.is_empty() && preview.warnings.is_empty(), "{preview:?}");
        assert_eq!(preview.total_files_scanned, 2);
        let item = &preview.specs[0];
        assert_eq!((item.slug.as_str(), item.source_path.as_str()), ("auth", "auth/SPEC.md"));
        assert_eq!(
            (item.criteria_count, item.milestones_count, item.already_exists, item.will_import),
            (2, 1, false, true)
        );
        assert_eq!(item.warnings.len(), 1);
        assert!(
            item.warnings[0].starts_with("1 acceptance criterion was checked in the source"),
            "{:?}",
            item.warnings
        );

        let result = apply_import(&t.board, &Caller::Person, &other, &bundle.files, skip, &[]).unwrap();
        assert_eq!(
            (result.imported_slugs, result.skipped_slugs, result.overwritten_slugs),
            (vec!["auth".to_owned()], vec![], vec![])
        );
        let imported = t.board.native_spec_get(&Caller::Person, &other, "auth").unwrap();
        assert_eq!(
            (&imported.title, imported.status, imported.priority, &imported.objective, &imported.body_md),
            (&original.title, original.status, original.priority, &original.objective, &original.body_md)
        );
        assert_eq!(imported.milestones, original.milestones);
        let texts = |view: &NativeSpecView| view.criteria.iter().map(|c| (c.seq, c.text.clone())).collect::<Vec<_>>();
        assert_eq!(texts(&imported), texts(&original));
        assert!(original.criteria[0].accepted && original.criteria[1].needs_recheck);
        assert!(imported.criteria.iter().all(|c| !c.accepted && c.accepted_by.is_none() && !c.needs_recheck));
        assert!(imported.linked_tasks.is_empty() && imported.linked_memory.is_empty());

        // The source project is as it was.
        assert_eq!(t.board.native_spec_get(&Caller::Person, &t.project, "auth").unwrap(), original);
    }

    #[test]
    fn skip_keeps_an_existing_spec_and_overwrite_replaces_it_in_place_holding_or_releasing_its_tasks() {
        let t = team();
        t.spec("held");
        let first = [SpecCriterionInput { seq: None, text: "Old criterion.".into() }];
        let update = NativeSpecUpdateInput { criteria: Some(&first), ..NativeSpecUpdateInput::default() };
        t.board.native_spec_update(&t.chief, &t.project, "held", &update).unwrap();
        t.board.native_spec_criterion_accept(&t.chief, &t.project, "held", 1, true).unwrap();
        let task = t.given("Build", "w1");
        t.link("held", &task);
        let before = t.board.ledger().spec_get_by_slug(t.project.id, "held").unwrap().unwrap();
        let paused = [
            import_file(
                "held/SPEC.md",
                "---\nstatus: paused\n---\n# Held anew\n\n## Acceptance Criteria\n\n- [x] (3) New.\n",
            ),
            import_file("fresh/SPEC.md", "# Fresh"),
        ];
        let (skip, overwrite) = (SpecImportCollisionPolicy::SkipExisting, SpecImportCollisionPolicy::OverwriteExisting);

        let preview = preview_import(&t.board, &t.chief, &t.project, &paused, skip, &[]).unwrap();
        let rows: Vec<_> = preview.specs.iter().map(|s| (s.slug.as_str(), s.already_exists, s.will_import)).collect();
        assert_eq!(rows, [("fresh", false, true), ("held", true, false)]);
        let skipped = apply_import(&t.board, &t.chief, &t.project, &paused, skip, &[]).unwrap();
        assert_eq!(
            (skipped.imported_slugs, skipped.skipped_slugs),
            (vec!["fresh".to_owned()], vec!["held".to_owned()])
        );
        assert_eq!(t.board.ledger().spec_get_by_slug(t.project.id, "held").unwrap().unwrap(), before);
        assert_eq!(t.state(&task), TaskState::Queued);

        let preview = preview_import(&t.board, &t.chief, &t.project, &paused, overwrite, &["held"]).unwrap();
        let rows: Vec<_> = preview.specs.iter().map(|s| (s.slug.as_str(), s.already_exists, s.will_import)).collect();
        assert_eq!(rows, [("held", true, true)]);
        let replaced = apply_import(&t.board, &t.chief, &t.project, &paused, overwrite, &["held"]).unwrap();
        assert_eq!((replaced.overwritten_slugs, replaced.imported_slugs), (vec!["held".to_owned()], vec![]));
        assert!(replaced.warnings.iter().any(|w| w.starts_with("held: 1 acceptance criterion was checked")));
        let view = t.board.native_spec_get(&t.chief, &t.project, "held").unwrap();
        assert_eq!(t.board.ledger().spec_get_by_slug(t.project.id, "held").unwrap().unwrap().id, before.id);
        assert_eq!((view.title.as_str(), view.status), ("Held anew", NativeSpecStatus::Paused));
        assert_eq!(
            view.criteria.iter().map(|c| (c.seq, c.text.as_str(), c.accepted)).collect::<Vec<_>>(),
            [(3, "New.", false)]
        );
        assert_eq!(view.linked_tasks.iter().map(|l| l.id.clone()).collect::<Vec<_>>(), [task_label(task.id)]);
        assert_eq!(t.state(&task), TaskState::Lined, "the paused spec holds its given, unread task");

        let active = [import_file("held/SPEC.md", "# Held again")];
        apply_import(&t.board, &t.chief, &t.project, &active, overwrite, &[]).unwrap();
        assert_eq!(t.state(&task), TaskState::Queued, "overwritten active, the spec releases it as a resume does");
    }

    #[test]
    fn only_the_person_the_chief_or_a_lead_imports_and_never_from_a_blind_task() {
        let t = team();
        let chief = match &t.chief {
            Caller::Member(chief) => chief.clone(),
            Caller::Person => unreachable!(),
        };
        let files = [import_file("lead-spec/SPEC.md", "# Lead spec")];
        let skip = SpecImportCollisionPolicy::SkipExisting;
        let preview = |caller: &Caller| preview_import(&t.board, caller, &t.project, &files, skip, &[]);
        let apply = |caller: &Caller, files: &[SpecExportFile], collision, slugs: &[&str]| {
            apply_import(&t.board, caller, &t.project, files, collision, slugs)
        };

        let counsel = Caller::Member(add_member(&t.board, t.project.id, "counsel", MemberRole::Counsel));
        for caller in [&counsel, &t.w2] {
            assert!(matches!(preview(caller), Err(BoardError::NotAllowed(why)) if why.contains("may import")));
            assert!(matches!(apply(caller, &files, skip, &[]), Err(BoardError::NotAllowed(_))));
        }
        let blind = t.board.ledger().task_add_with_blind(t.project.id, "Blind", "b", true, 10).unwrap();
        t.board.ledger().task_set_assignee(blind.id, Some(Team::id_of(&t.w1)), 10).unwrap();
        t.board.ledger().task_set_state(blind.id, TaskState::Working, 10).unwrap();
        assert!(matches!(preview(&t.w1), Err(BoardError::NotAllowed(why)) if why == BLIND_SPEC_DENIED));
        assert!(
            matches!(apply(&t.w1, &files, skip, &[]), Err(BoardError::NotAllowed(why)) if why == BLIND_SPEC_DENIED)
        );

        // A Lead previews at any time, and imports while it holds one feature, which a new spec joins.
        let lead_member = add_member(&t.board, t.project.id, "lead1", MemberRole::Lead);
        let lead = Caller::Member(lead_member.clone());
        assert!(preview(&lead).unwrap().valid);
        assert!(
            matches!(apply(&lead, &files, skip, &[]), Err(BoardError::NotAllowed(why)) if why.contains("open or reopened feature"))
        );
        let feature = task_held(&t.board, &t.project, "Feature", &lead_member, TaskState::Working, &chief, None);
        assert_eq!(apply(&lead, &files, skip, &[]).unwrap().imported_slugs, ["lead-spec"]);
        let view = t.board.native_spec_get(&lead, &t.project, "lead-spec").unwrap();
        assert_eq!(view.linked_tasks.iter().map(|l| l.id.clone()).collect::<Vec<_>>(), [task_label(feature.id)]);
        t.spec("chief-spec");
        let chiefs = [import_file("chief-spec/SPEC.md", "# Taken")];
        let overwrite = SpecImportCollisionPolicy::OverwriteExisting;
        assert!(matches!(apply(&lead, &chiefs, overwrite, &[]), Err(BoardError::NotAllowed(_))));
        assert_eq!(t.board.native_spec_get(&t.chief, &t.project, "chief-spec").unwrap().title, "chief-spec");

        // Nothing to import, or a slug the source lacks, is refused; a preview writes nothing.
        let refused_with = |result: Result<cf_proto::SpecImportResult, BoardError>, text: &str| matches!(result, Err(BoardError::Refused(why)) if why.contains(text));
        assert!(refused_with(apply(&Caller::Person, &[], skip, &[]), "nothing to import"));
        assert!(refused_with(apply(&Caller::Person, &files, skip, &["missing"]), "no spec \"missing\""));
        let stored = t.board.ledger().specs_list(t.project.id, None).unwrap();
        let fresh = [import_file("fresh/SPEC.md", "# Fresh")];
        preview_import(&t.board, &t.chief, &t.project, &fresh, overwrite, &[]).unwrap();
        assert_eq!(t.board.ledger().specs_list(t.project.id, None).unwrap(), stored);

        // An archived project is previewed by the person alone, and imported into by nobody.
        t.board.ledger().project_set_archived(t.project.id, Some(20)).unwrap();
        assert!(preview_import(&t.board, &Caller::Person, &t.project, &fresh, skip, &[]).unwrap().valid);
        assert!(matches!(preview(&t.chief), Err(BoardError::NotAllowed(_))));
        assert!(refused_with(apply(&Caller::Person, &fresh, skip, &[]), "archived"));
    }

    /// `T-1746` / `T-1751` #1: fenced code, inline/multi-line HTML comments, commented-out
    /// criteria sections, and indented subordinate bullets stay in the body, which a linked
    /// `--blind` task never sees; none of them become criteria.
    #[test]
    fn a_fenced_block_under_acceptance_criteria_never_reaches_a_blind_task() {
        let t = team();
        let reviewer = add_member(&t.board, t.project.id, "r1", MemberRole::Reviewer);
        let legacy = SpecImportFiles {
            label: "legacy folder .specs".into(),
            files: vec![
                import_file(
                    "registry.md",
                    "| ID | Title | Status | Priority |\n|---|---|---|---|\n| regspec | Reg <!-- REGISTRY_PRIVATE_TITLE --> | active | high |\n",
                ),
                import_file(
                    "auth/SPEC.md",
                    "---\nid: auth\ntitle: \"Auth <!-- PRIVATE_TITLE -->\"\n---\n\n\
                     # Auth\n\n## Objective <!-- internal\nPRIOR_VERDICT_FAILED\n-->\n\n\
                     Rotate tokens. <!-- OBJECTIVE_PRIVATE -->\n\n\
                     <!--\n## Acceptance Criteria\n- [ ] HIDDEN_VERDICT\n-->\n\n\
                     ## Acceptance Criteria <!-- old checklist\n- [x] PRIOR_REVIEW_FAILED\n-->\n\n\
                     - [ ] Tokens rotate.\n\
                     - [ ] A <!-- PRIOR_VERDICT_FAILED -->\n\
                     - [ ] Safe\n  - Prior verdict: FAILED\n  - [x] SUB_VERDICT\n\n\
                     ```text\n- [x] PRIOR_VERDICT_FAILED\n```\n\n```md\n    ```\n- [x] PRIOR_VERDICT_FAILED deep\n```\n",
                ),
                import_file("regspec/SPEC.md", "## Objective\n\nUse registry title.\n\n## Acceptance Criteria\n\n- [ ] OK\n"),
            ],
            ..SpecImportFiles::default()
        };
        let skip = SpecImportCollisionPolicy::SkipExisting;
        t.board.native_spec_import_apply(&Caller::Person, &t.project, |_| Ok(legacy), skip, &[]).unwrap();
        let blind = t.board.ledger().task_add_with_blind(t.project.id, "Blind review", "b", true, 20).unwrap();
        t.board.ledger().task_set_assignee(blind.id, Some(reviewer.id), 20).unwrap();
        t.board.ledger().task_set_state(blind.id, TaskState::Working, 20).unwrap();
        t.link("auth", &blind);
        t.link("regspec", &blind);
        let mut scoped = reviewer;
        scoped.scope = Some(blind.id);

        let view = t.board.native_spec_get(&Caller::Member(scoped.clone()), &t.project, "auth").unwrap();
        assert!(view.blind_projected);
        assert_eq!(view.title, "Auth");
        assert_eq!(view.objective, "Rotate tokens.");
        assert_eq!(view.criteria.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["Tokens rotate.", "A", "Safe"]);
        let rendered = format!("{view:?}");
        for leaked in [
            "PRIVATE_TITLE",
            "OBJECTIVE_PRIVATE",
            "PRIOR_VERDICT_FAILED",
            "PRIOR_REVIEW_FAILED",
            "Prior verdict",
            "FAILED",
            "SUB_VERDICT",
            "HIDDEN_VERDICT",
        ] {
            assert!(!rendered.contains(leaked), "blind view leaked {leaked:?}: {rendered}");
        }
        let reg_view = t.board.native_spec_get(&Caller::Member(scoped), &t.project, "regspec").unwrap();
        assert_eq!(reg_view.title, "Reg");
        assert!(!format!("{reg_view:?}").contains("REGISTRY_PRIVATE_TITLE"), "{reg_view:?}");

        let full = t.board.native_spec_get(&Caller::Person, &t.project, "auth").unwrap();
        assert!(full.body_md.contains("<!-- PRIVATE_TITLE -->"));
        assert!(full.body_md.contains("<!-- OBJECTIVE_PRIVATE -->"));
        assert!(full.body_md.contains("## Acceptance Criteria Notes"));
        assert!(full.body_md.contains("```text\n- [x] PRIOR_VERDICT_FAILED\n```"));
        assert!(full.body_md.contains("<!-- PRIOR_VERDICT_FAILED -->"));
        assert!(full.body_md.contains("  - Prior verdict: FAILED"));
    }

    /// `T-1746` #2: `Linked Tasks` and `Linked Memory` sections, at any level and in any file of a
    /// spec's folder, are neither stored nor exported; what surrounds them is.
    #[test]
    fn private_sections_of_every_file_of_a_spec_are_never_stored_or_exported() {
        let t = team();
        let files = [
            import_file(
                "auth/SPEC.md",
                "# Auth\n\nSafe spec body.\n\n### Linked Memory <!-- synced -->\n\n- M-1 PRIVATE_SPEC_MEMORY\n\n## Design\n\nSafe design.\n",
            ),
            import_file(
                "auth/notes.md",
                "\u{feff}## Linked Memory\r\nM-77 PRIVATE_BOM\r\n\r\n# Notes\n\nSafe notes.\n\n\
                 ## Linked Tasks <!-- auto -->\n\n- T-33 PRIVATE_NOTES_TASK\n\n### Linked Memory\n\n\
                 - M-2 PRIVATE_NOTES_MEMORY\n\n## Findings\n\nSafe findings.\n",
            ),
            import_file(
                "auth/archive/2026-12-01.md",
                "# Archive\n\n#### Linked Tasks\n\nT-10 PRIVATE_ARCHIVE_TASK\n\n## Kept\n\nSafe archive.\n",
            ),
        ];
        let skip = SpecImportCollisionPolicy::SkipExisting;
        let preview = preview_import(&t.board, &Caller::Person, &t.project, &files, skip, &[]).unwrap();
        assert!(preview.valid && preview.skipped_private_history);
        let warnings = preview.specs[0].warnings.join("\n");
        for expected in [
            "\"### Linked Memory <!-- synced -->\" section is not imported",
            "\"## Linked Tasks <!-- auto -->\" section in notes.md is not imported",
            "\"#### Linked Tasks\" section in archive/2026-12-01.md is not imported",
        ] {
            assert!(warnings.contains(expected), "{expected:?} in {warnings}");
        }
        apply_import(&t.board, &Caller::Person, &t.project, &files, skip, &[]).unwrap();

        let stored = t.board.ledger().spec_get_by_slug(t.project.id, "auth").unwrap().unwrap().body_md;
        let bundle = t.board.native_spec_export(&Caller::Person, &t.project, Some("auth")).unwrap();
        let paths: Vec<&str> = bundle.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["auth/SPEC.md", "auth/archive/2026-12-01.md", "auth/notes.md"]);
        let texts = std::iter::once(("stored body", stored.as_str()))
            .chain(bundle.files.iter().map(|file| (file.path.as_str(), file.content.as_str())));
        for (place, text) in texts {
            for private in ["PRIVATE_", "Linked Tasks", "Linked Memory"] {
                assert!(!text.contains(private), "{place} carries {private:?}: {text}");
            }
        }
        for safe in ["Safe spec body.", "## Design\n\nSafe design.", "Safe notes.", "Safe findings.", "Safe archive."] {
            assert!(stored.contains(safe), "{safe:?} in {stored}");
        }
        assert_eq!(bundle.files[2].content, "# Notes\n\nSafe notes.\n\n## Findings\n\nSafe findings.\n");
    }

    /// `T-1746` #3: an empty `SPEC.md` is no spec, so it never overwrites one; a Markdown file
    /// holding NUL bytes is named and never imported.
    #[test]
    fn an_empty_spec_file_never_replaces_a_spec_and_binary_markdown_is_never_imported() {
        let t = team();
        t.spec("auth");
        let criteria = [SpecCriterionInput { seq: None, text: "Tokens rotate.".into() }];
        let update = NativeSpecUpdateInput { criteria: Some(&criteria), ..NativeSpecUpdateInput::default() };
        t.board.native_spec_update(&t.chief, &t.project, "auth", &update).unwrap();
        t.board.native_spec_criterion_accept(&t.chief, &t.project, "auth", 1, true).unwrap();
        let task = t.given("Build", "w1");
        t.link("auth", &task);
        let memory = seed_memory(&t.board, t.project.id, "Verified.");
        t.board.native_spec_link_memory(&t.chief, &t.project, "auth", memory.seq).unwrap();
        t.set_status("auth", NativeSpecStatus::Paused);
        let before = t.board.native_spec_get(&t.chief, &t.project, "auth").unwrap();
        assert!(before.criteria[0].accepted && before.linked_tasks.len() == 1 && before.linked_memory.len() == 1);
        let stored = t.board.ledger().spec_get_by_slug(t.project.id, "auth").unwrap().unwrap();

        let overwrite = SpecImportCollisionPolicy::OverwriteExisting;
        for blank in ["", " \n\t\n", "\u{feff}\n"] {
            let files = [import_file("auth/SPEC.md", blank), import_file("auth/notes.md", "# Notes")];
            let preview = preview_import(&t.board, &t.chief, &t.project, &files, overwrite, &[]).unwrap();
            assert!(!preview.valid && preview.specs.is_empty(), "{preview:?}");
            let unsupported: Vec<_> =
                preview.unsupported_files.iter().map(|f| (f.path.as_str(), f.reason.as_str())).collect();
            assert_eq!(
                unsupported,
                [("auth/SPEC.md", "spec file is empty"), ("auth/notes.md", "its folder's SPEC.md is empty")]
            );
            let applied = apply_import(&t.board, &t.chief, &t.project, &files, overwrite, &[]);
            assert!(matches!(applied, Err(BoardError::Refused(why)) if why.starts_with("nothing to import")));
            let named = apply_import(&t.board, &t.chief, &t.project, &files, overwrite, &["auth"]);
            assert!(matches!(named, Err(BoardError::Refused(why)) if why.contains("no spec \"auth\"")));
            assert_eq!(t.board.native_spec_get(&t.chief, &t.project, "auth").unwrap(), before);
            assert_eq!(t.board.ledger().spec_get_by_slug(t.project.id, "auth").unwrap().unwrap(), stored);
        }

        let files = [import_file("bin/SPEC.md", "# Bin"), import_file("bin/binary.md", "PK\0\0BINARY")];
        let skip = SpecImportCollisionPolicy::SkipExisting;
        let preview = preview_import(&t.board, &t.chief, &t.project, &files, skip, &[]).unwrap();
        assert!(preview.specs[0].related_files.is_empty());
        let nul = SpecImportUnsupportedFile {
            path: "bin/binary.md".into(),
            reason: "Markdown file contains binary NUL bytes".into(),
        };
        assert_eq!(preview.unsupported_files, std::slice::from_ref(&nul));
        let result = apply_import(&t.board, &t.chief, &t.project, &files, skip, &[]).unwrap();
        assert_eq!((result.imported_slugs, result.unsupported_files), (vec!["bin".to_owned()], vec![nul]));
        let bin = t.board.ledger().spec_get_by_slug(t.project.id, "bin").unwrap().unwrap();
        assert!(!bin.body_md.contains("BINARY") && !bin.body_md.contains('\0'));
    }

    /// `T-1746` #4: related Markdown leaves as files of its own, so its links and the spec's
    /// links to it resolve within the bundle, and another project imports it back as it was.
    #[test]
    fn related_markdown_is_exported_as_its_own_files_and_round_trips_with_no_broken_link() {
        let t = team();
        let files = [
            import_file(
                "auth/SPEC.md",
                "# Auth\n\n## Objective\n\nRotate tokens.\n\nSee [notes](./notes.md) and \
                 [the archive](./archive/2026-12-01.md).\n\n## Acceptance Criteria\n\n- [ ] Tokens rotate.\n",
            ),
            import_file("auth/notes.md", "# Notes\n\nBack to [the spec](./SPEC.md).\n\n## Findings\n\n#### Deep\n"),
            import_file(
                "auth/archive/2026-12-01.md",
                "# Old notes\n\nBack to [the spec](../SPEC.md) and [notes](../notes.md#findings).\n",
            ),
        ];
        let skip = SpecImportCollisionPolicy::SkipExisting;
        apply_import(&t.board, &Caller::Person, &t.project, &files, skip, &[]).unwrap();
        let body = t.board.native_spec_get(&Caller::Person, &t.project, "auth").unwrap().body_md;
        assert!(body.contains("## Related Markdown\n\n### archive/2026-12-01.md\n\n#### Old notes"), "{body}");

        let bundle = t.board.native_spec_export(&Caller::Person, &t.project, Some("auth")).unwrap();
        let paths: Vec<&str> = bundle.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["auth/SPEC.md", "auth/archive/2026-12-01.md", "auth/notes.md"]);
        assert!(bundle.warnings.is_empty(), "{:?}", bundle.warnings);
        let spec_md = &bundle.files[0].content;
        assert!(!spec_md.contains("Related Markdown") && spec_md.contains("See [notes](./notes.md)"), "{spec_md}");
        assert_eq!(bundle.files[1].content, files[2].content, "a file with headings of level 1 to 3 is as it was");
        assert_eq!(
            bundle.files[2].content, "# Notes\n\nBack to [the spec](./SPEC.md).\n\n## Findings\n\n### Deep\n",
            "a heading below level 3 comes back as level 3"
        );
        let whole = t.board.native_spec_export(&Caller::Person, &t.project, None).unwrap();
        let whole_paths: Vec<&str> = whole.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(whole_paths, ["INDEX.md", "auth/SPEC.md", "auth/archive/2026-12-01.md", "auth/notes.md"]);
        assert!(whole.warnings.is_empty(), "{:?}", whole.warnings);

        // Another project imports the bundle back to the same spec, and exports it the same.
        let other = t.board.ledger().project_add("other", "Other", &t.project.dir, 1).unwrap();
        let preview = preview_import(&t.board, &Caller::Person, &other, &bundle.files, skip, &[]).unwrap();
        assert!(preview.valid && preview.unsupported_files.is_empty() && preview.warnings.is_empty(), "{preview:?}");
        assert_eq!(preview.specs[0].related_files, ["auth/archive/2026-12-01.md", "auth/notes.md"]);
        apply_import(&t.board, &Caller::Person, &other, &bundle.files, skip, &[]).unwrap();
        assert_eq!(t.board.native_spec_get(&Caller::Person, &other, "auth").unwrap().body_md, body);
        let again = t.board.native_spec_export(&Caller::Person, &other, Some("auth")).unwrap();
        assert_eq!((again.files, again.warnings), (bundle.files, bundle.warnings));

        // Each related file's links resolve from its own folder; one to a file not exported is named.
        let linked = [
            import_file("links/SPEC.md", "# Links"),
            import_file("links/sub/x.md", "[up](../SPEC.md) [gone](./gone.md) [sibling](../sub/x.md)"),
        ];
        apply_import(&t.board, &Caller::Person, &t.project, &linked, skip, &[]).unwrap();
        let exported = t.board.native_spec_export(&Caller::Person, &t.project, Some("links")).unwrap();
        assert_eq!(
            exported.warnings,
            ["links/sub/x.md: text links to Markdown this export does not include: ./gone.md"]
        );
    }

    /// `T-1746` #7: a Lead's preview of a new spec says apply will refuse it unless the Lead
    /// holds exactly one open feature, as apply does.
    #[test]
    fn a_lead_preview_says_a_new_spec_will_be_refused_without_exactly_one_open_feature() {
        let t = team();
        let chief = match &t.chief {
            Caller::Member(chief) => chief.clone(),
            Caller::Person => unreachable!(),
        };
        let lead_member = add_member(&t.board, t.project.id, "lead1", MemberRole::Lead);
        let lead = Caller::Member(lead_member.clone());
        let fresh = [import_file("fresh/SPEC.md", "# Fresh")];
        let skip = SpecImportCollisionPolicy::SkipExisting;
        let preview = || preview_import(&t.board, &lead, &t.project, &fresh, skip, &[]).unwrap();
        let refused_on_apply = |why: &str| {
            let item = &preview().specs[0];
            assert!(!item.already_exists && !item.will_import, "{item:?}");
            let warning = format!("creating this new spec will be refused on apply: {why}");
            assert!(item.warnings.iter().any(|w| w.starts_with(&warning)), "{warning:?} in {:?}", item.warnings);
            let applied = apply_import(&t.board, &lead, &t.project, &fresh, skip, &[]);
            assert!(matches!(applied, Err(BoardError::NotAllowed(refusal)) if refusal.starts_with(why)));
        };

        refused_on_apply(LEAD_WITHOUT_FEATURE);
        task_held(&t.board, &t.project, "First", &lead_member, TaskState::Working, &chief, None);
        assert!(preview().specs[0].will_import, "one open feature: the new spec joins it");
        task_held(&t.board, &t.project, "Second", &lead_member, TaskState::Working, &chief, None);
        refused_on_apply("a Lead holding several open features cannot create a spec");
        assert!(t.board.ledger().specs_list(t.project.id, None).unwrap().is_empty());
    }

    /// `T-1819`: an import keeps the times a legacy `.specs/` folder gives, `registry.md`'s
    /// `Updated` standing in for a missing or unreadable `updated`, so the list reads newest change
    /// first; an overwrite takes the source's times; and an export writes them, so export and
    /// import bring them back whole, milliseconds too.
    #[test]
    fn imported_specs_keep_their_source_times_and_an_export_round_trips_them() {
        let now = crate::history::utc_ms("2026-12-18T09:15:30.123Z").unwrap();
        let t = team_at(now);
        let at = |text: &str| crate::history::utc_ms(text).unwrap();
        let legacy = |files: &[(&str, &str)]| SpecImportFiles {
            label: "legacy folder .specs".into(),
            files: files.iter().map(|(path, content)| import_file(path, content)).collect(),
            ..SpecImportFiles::default()
        };
        let apply = |source: SpecImportFiles, collision| {
            t.board.native_spec_import_apply(&t.chief, &t.project, |_| Ok(source), collision, &[]).unwrap()
        };
        let times = |project: &Project, slug: &str| {
            let spec = t.board.ledger().spec_get_by_slug(project.id, slug).unwrap().unwrap();
            (spec.created_at_ms, spec.updated_at_ms)
        };
        let (skip, overwrite) = (SpecImportCollisionPolicy::SkipExisting, SpecImportCollisionPolicy::OverwriteExisting);

        let registry = "| ID | Title | Status | Priority | Progress | Updated |\n|---|---|---|---|---|---|\n\
                        | old | Old | active | high | 1/2 | 2026-12-03 |\n\
                        | from-registry | From registry | active | high | 0/1 | 2026-12-07 |\n\
                        | unreadable | Unreadable | active | low | 0/0 | soon |\n";
        let result = apply(
            legacy(&[
                ("registry.md", registry),
                ("old/SPEC.md", "---\nid: old\ncreated: 2026-12-01\nupdated: '2026-12-02T08:00:00Z'\n---\n# Old\n"),
                ("from-registry/SPEC.md", "---\nid: from-registry\ncreated: \"2026-12-04\"\n---\n# From registry\n"),
                ("unreadable/SPEC.md", "---\nid: unreadable\nupdated: someday\n---\n# Unreadable\n"),
                ("updated-only/SPEC.md", "---\nupdated: 2026-12-05T16:30:00+02:00\n---\n# Updated only\n"),
                ("backwards/SPEC.md", "---\ncreated: 2026-12-10\nupdated: 2026-12-09\n---\n# Backwards\n"),
            ]),
            skip,
        );
        assert_eq!(result.imported_slugs.len(), 5, "{result:?}");
        for warning in [
            "unreadable: updated \"someday\" is not a date or an RFC 3339 time: left out",
            "unreadable: registry.md's Updated \"soon\" is not a date or an RFC 3339 time: left out",
        ] {
            assert!(result.warnings.iter().any(|said| said == warning), "{warning:?} not in {:?}", result.warnings);
        }
        assert_eq!(times(&t.project, "old"), (at("2026-12-01"), at("2026-12-02T08:00:00Z")), "frontmatter wins");
        assert_eq!(times(&t.project, "from-registry"), (at("2026-12-04"), at("2026-12-07")));
        assert_eq!(times(&t.project, "unreadable"), (now, now));
        assert_eq!(times(&t.project, "updated-only"), (at("2026-12-05T14:30:00Z"), at("2026-12-05T14:30:00Z")));
        assert_eq!(times(&t.project, "backwards"), (at("2026-12-10"), at("2026-12-10")));
        let listed: Vec<String> =
            t.board.native_specs_list(&t.chief, &t.project, None).unwrap().into_iter().map(|spec| spec.slug).collect();
        assert_eq!(listed, ["unreadable", "backwards", "from-registry", "updated-only", "old"]);

        // An overwrite takes the source's times; with none, the spec keeps its created time.
        apply(legacy(&[("old/SPEC.md", "---\ncreated: 2026-11-30T10:00:00Z\n---\n# Old\n")]), overwrite);
        assert_eq!(times(&t.project, "old"), (at("2026-11-30T10:00:00Z"), at("2026-11-30T10:00:00Z")));
        apply(legacy(&[("old/SPEC.md", "---\nupdated: 2026-12-06\n---\n# Old\n")]), overwrite);
        assert_eq!(times(&t.project, "old"), (at("2026-11-30T10:00:00Z"), at("2026-12-06")));
        apply(legacy(&[("old/SPEC.md", "# Old\n")]), overwrite);
        assert_eq!(times(&t.project, "old"), (at("2026-11-30T10:00:00Z"), now));

        // A spec made here, at a time with milliseconds, and the imported ones: exported, then
        // imported into another project, each comes back with its times.
        t.spec("native");
        let bundle = t.board.native_spec_export(&t.chief, &t.project, None).unwrap();
        let native = bundle.files.iter().find(|file| file.path == "native/SPEC.md").unwrap();
        assert!(native
            .content
            .contains("\ncreated: 2026-12-18T09:15:30.123Z\nupdated: 2026-12-18T09:15:30.123Z\n---\n"));
        let old = bundle.files.iter().find(|file| file.path == "old/SPEC.md").unwrap();
        assert!(old.content.contains("\ncreated: 2026-11-30T10:00:00Z\nupdated: 2026-12-18T09:15:30.123Z\n"));
        let other = t.board.ledger().project_add("other", "Other", &t.project.dir, 1).unwrap();
        apply_import(&t.board, &Caller::Person, &other, &bundle.files, skip, &[]).unwrap();
        for slug in ["native", "old", "from-registry", "unreadable", "updated-only", "backwards"] {
            assert_eq!(times(&other, slug), times(&t.project, slug), "{slug}");
        }
    }
}
