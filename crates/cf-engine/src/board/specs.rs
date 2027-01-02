//! Domain rules of the Native Specs the threads of a store share, derived progress, portable Markdown
//! export, transactional archive enforcement, and strictly allowlisted `--blind`
//! projection (`[NS-01]..[NS-04]`).
//!
//! Stream B owns this module cleanly without touching `cf-host/src/server.rs` or Stream A modules.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use cf_ledger::{
    decode_spec_milestones, encode_spec_milestones, LedgerError, Member, MemoryRecord, NewProjectSpec, Project,
    ProjectSpec, SpecCriterion, SpecCriterionInputRow, SpecMemoryEntry, UpdateProjectSpec,
};
use cf_proto::board::{task_label, PERSON};
use cf_proto::memory::memory_label;
use cf_proto::{
    check_native_spec_slug, MemberRole, NativeSpecPriority, NativeSpecStatus, NativeSpecSummary, NativeSpecView,
    SpecCriterionInput, SpecCriterionView, SpecExportBundle, SpecExportFile, SpecLinkedMemoryView, SpecLinkedTaskView,
    SpecMilestoneView, SpecProgressView, TaskState,
};

use super::memory::origin_thread;
use super::{compact_preview, refused, Board, BoardError, Caller};
use crate::text::Channel;

#[path = "specs_markdown.rs"]
pub mod markdown;
use markdown::{close_open_fence, split_related_markdown, Fences};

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
    /// The revision of the spec the change was made from.
    pub expected_revision: u32,
    pub title: Option<&'a str>,
    pub priority: Option<NativeSpecPriority>,
    pub objective: Option<&'a str>,
    pub body_md: Option<&'a str>,
    pub milestones: Option<&'a [SpecMilestoneView]>,
    pub criteria: Option<&'a [SpecCriterionInput]>,
    pub recheck_seqs: &'a [u32],
}

fn require_spec_writer(caller: &Caller) -> Result<(), BoardError> {
    match caller {
        Caller::Person => Ok(()),
        Caller::Member(member) if member.role == MemberRole::Chief => Ok(()),
        Caller::Member(_) => {
            Err(BoardError::NotAllowed("only the user or the Chief may modify project specs".to_owned()))
        }
    }
}

fn require_spec_exporter(caller: &Caller) -> Result<(), BoardError> {
    match caller {
        Caller::Person => Ok(()),
        Caller::Member(_) => Err(BoardError::NotAllowed("only the user may export project specs".to_owned())),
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
            TaskState::Finished => progress.tasks_finished += 1,
            TaskState::Cancelled => progress.tasks_cancelled += 1,
            _ => progress.tasks_active += 1,
        }
    }
    progress
}

/// `spec` as its portable `SPEC.md`, its body `body` (without the related Markdown it ends in). A
/// code fence the body leaves open is closed, so the sections after it read.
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
    let mut out = format!("# Specs of {}\n\n", project.said());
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
/// Markdown its body ends in, each as a file of its own.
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

/// UTF-8 byte budget for the entire context attached to one task delivery.
pub(crate) const TASK_SPEC_CONTEXT_MAX_BYTES: usize = 2_560;
const PROJECT_MEMORY_CONTEXT_MAX_ENTRIES: usize = 8;
const PROJECT_MEMORY_CONTEXT_MAX_BYTES: usize = 1_536;

fn context_preview(text: &str, bytes: usize) -> String {
    let (mut preview, _) = compact_preview(text, bytes);
    if preview.len() > bytes {
        preview.truncate(preview.floor_char_boundary(bytes - '…'.len_utf8()));
        preview.truncate(preview.trim_end().len());
        preview.push('…');
    }
    preview
}

/// Keep complete rows and reserve the omission count before spending the last bytes. Gives how many were kept.
fn context_rows(
    out: &mut String,
    rows: impl Iterator<Item = String>,
    total: usize,
    label: &str,
    limit: usize,
) -> usize {
    let mut remaining = total;
    for row in rows {
        let left = remaining - 1;
        let reserve = if left == 0 { 0 } else { format!("\n    (+{left} more {label})").len() };
        if out.len() + row.len() + reserve > limit {
            break;
        }
        out.push_str(&row);
        remaining = left;
    }
    if remaining > 0 {
        let _ = write!(out, "\n    (+{remaining} more {label})");
    }
    total - remaining
}

/// The bytes a row gives the name of the thread an entry came from.
const ORIGIN_THREAD_MAX_BYTES: usize = 24;

/// `record` as the thread `project_id` is told it.
fn memory_context_row(record: &MemoryRecord, project_id: i64) -> String {
    let mut row = format!("\n    {} [{}/{}", memory_label(record.seq), record.kind.word(), record.topic.word());
    if let Some(verdict) = record.verdict {
        let _ = write!(row, " · {}", verdict.word());
    }
    if let Some(thread) = origin_thread(record, project_id) {
        let _ = write!(row, " · from {}", context_preview(&thread, ORIGIN_THREAD_MAX_BYTES));
    }
    row.push(']');
    let summary = context_preview(record.summary.as_deref().unwrap_or_default(), 220 - row.len());
    if !summary.is_empty() {
        let _ = write!(row, " {summary}");
    }
    row
}

/// Keep whole, searchable headings. Count any omitted suffix within the same byte allowance.
fn section_line(body: &str, budget: usize) -> String {
    const PREFIX: &str = "\n  Sections: ";
    if budget <= PREFIX.len() {
        return String::new();
    }
    let headings = markdown::headings(body);
    let level = markdown::outline_level(&headings);
    let titles = headings.iter().filter(|h| h.level == level && !h.title.is_empty() && !h.title.contains('\r'));
    let total = titles.clone().count();
    let mut line = PREFIX.to_owned();
    let mut best = String::new();
    for (index, heading) in titles.enumerate() {
        if index > 0 {
            line.push_str(", ");
        }
        if line.len() + heading.title.len() > budget {
            break;
        }
        line.push_str(heading.title);
        let left = total - index - 1;
        if left == 0 {
            return line;
        }
        let suffix = format!(", +{left} more");
        if line.len() + suffix.len() <= budget {
            best.clone_from(&line);
            best.push_str(&suffix);
        }
    }
    best
}

/// Writes what a task is told of one linked spec. Gives how many of `memory`'s entries it has room for, those
/// of the task's own prerequisites first.
fn append_spec_context(
    out: &mut String,
    project_id: i64,
    spec: &ProjectSpec,
    criteria: &[SpecCriterion],
    memory: &mut [SpecMemoryEntry],
    needs: &HashSet<i64>,
    limit: usize,
) -> usize {
    let _ = write!(
        out,
        "\n- {} [{} · {}] — {}",
        spec.slug,
        spec.status.word(),
        spec.priority.word(),
        context_preview(&spec.title, 180)
    );
    let objective = context_preview(&spec.objective, 220);
    if !objective.is_empty() {
        let _ = write!(out, "\n  Objective: {objective}");
    }

    memory.sort_unstable_by_key(|m| {
        let direct = m.record.source_task_id.is_some_and(|id| needs.contains(&id));
        let own_thread = m.record.project_id == Some(project_id);
        std::cmp::Reverse((direct, own_thread, m.record.seq))
    });
    let mut entries = memory.iter().map(|m| memory_context_row(&m.record, project_id)).peekable();
    // Keep room for the highest-priority memory even on a spec with many open criteria.
    const MEMORY_HEADING: &str = "\n  Linked memory:";
    let mut reserve = entries.peek().map_or(0, |row| MEMORY_HEADING.len() + row.len());
    if entries.len() > 1 {
        reserve += format!("\n    (+{} more linked memory entries)", entries.len() - 1).len();
    }

    let total = criteria.len();
    let open: Vec<_> = criteria.iter().filter(|c| !c.accepted || c.needs_recheck).collect();
    if !open.is_empty() {
        let _ = write!(out, "\n  Open criteria ({}/{total} remaining):", open.len());
        let rows = open.iter().map(|c| {
            let suffix = if c.needs_recheck { " [recheck]" } else { "" };
            let prefix = format!("\n    ({}) ", c.seq);
            let text = context_preview(&c.text, 180 - prefix.len() - suffix.len());
            format!("{prefix}{text}{suffix}")
        });
        context_rows(out, rows, open.len(), "open criteria", limit.saturating_sub(reserve));
    } else if total > 0 {
        let _ = write!(out, "\n  Criteria: all {total} accepted.");
    }
    if memory.is_empty() {
        return 0;
    }
    out.push_str(MEMORY_HEADING);
    context_rows(out, entries, memory.len(), "linked memory entries", limit)
}

impl Board {
    /// Compact context for a newly delivered task. Unclassified and blind tasks must never
    /// probe even the existence of links.
    pub fn task_spec_context(
        &self,
        project: &Project,
        task_id: i64,
        channel: Channel,
    ) -> Result<Option<String>, BoardError> {
        // Read classification, links, entries and omission counts from the same snapshot.
        self.ledger.read_snapshot(|| self.task_spec_context_snapshot(project, task_id, channel))
    }

    fn task_spec_context_snapshot(
        &self,
        project: &Project,
        task_id: i64,
        channel: Channel,
    ) -> Result<Option<String>, BoardError> {
        let Some(task) = self.ledger.task(task_id)? else { return Ok(None) };
        if task.project_id != project.id || task.blind != Some(false) {
            return Ok(None);
        }
        let ids = self.ledger.task_spec_ids(project.id, task.id)?;
        let needs: HashSet<_> = self.ledger.task_dependencies_of(task.id)?.into_iter().collect();
        let of_a_need = |record: &MemoryRecord| record.source_task_id.is_some_and(|id| needs.contains(&id));
        let mut extra = if !needs.is_empty() || !ids.is_empty() {
            self.ledger.task_context_memory(project.id, task.id, !ids.is_empty())?
        } else {
            Vec::new()
        };
        let (spec_cmd, memory_cmd) = match channel {
            Channel::Cli => ("`cf4 spec get <slug> --section \"<heading>\"`", "`cf4 memory search`"),
            Channel::Mcp => ("`spec_get` with `section`", "`memory_search`"),
        };
        if ids.is_empty() {
            let memory = self.ledger.memory_current_for_project(project.id, PROJECT_MEMORY_CONTEXT_MAX_ENTRIES + 1)?;
            if memory.is_empty() {
                return Ok(None);
            }
            let total = if memory.len() > PROJECT_MEMORY_CONTEXT_MAX_ENTRIES {
                self.ledger.memory_current_count(project.id)?
            } else {
                memory.len()
            };
            let mut out = format!("Project memory context (auto-attached; use {memory_cmd} only for missing details):");
            let fallback = memory.iter().filter(|m| !of_a_need(m));
            let entries = extra
                .iter()
                .chain(fallback)
                .take(PROJECT_MEMORY_CONTEXT_MAX_ENTRIES)
                .map(|record| memory_context_row(record, project.id));
            context_rows(&mut out, entries, total, "project memory entries", PROJECT_MEMORY_CONTEXT_MAX_BYTES);
            return Ok(Some(out));
        }

        // Assign each record to its first linked spec before counting omissions or reserving tail space.
        let mut spec_of = HashMap::new();
        let mut linked = Vec::with_capacity(ids.len());
        for (index, id) in ids.into_iter().enumerate() {
            let mut memory = self.ledger.spec_current_memory(project.id, id)?;
            memory.retain(|m| *spec_of.entry(m.record.seq).or_insert(index) == index);
            linked.push((id, memory));
        }
        // A spec shows or counts the memory it has. That of the task's prerequisites goes to the tail where its spec
        // is left out.
        extra.retain(|m| of_a_need(m) || !spec_of.contains_key(&m.seq));
        let extra: Vec<(Option<usize>, String)> =
            extra.iter().map(|m| (spec_of.get(&m.seq).copied(), memory_context_row(m, project.id))).collect();
        let tail_without = |first_left_out: usize| {
            extra.iter().filter(move |(spec, _)| spec.is_none_or(|spec| spec >= first_left_out)).map(|(_, row)| row)
        };

        // Reserve only what fits in the tail's initial allowance. It can use any spare space below.
        const EXTRA_HEADING: &str = "\nDependency and project memory:";
        const MAX_RESERVE: usize = 512;
        let reserve_without = |first_left_out: usize| match tail_without(first_left_out).map(String::len).sum() {
            0 => 0,
            rows => MAX_RESERVE.min(EXTRA_HEADING.len() + rows),
        };

        let mut out =
            format!("Linked spec context (auto-attached; read missing details only via {spec_cmd} or {memory_cmd}):");
        let mut outlines = Vec::new();
        // Keep each heading together with its sections or count the entire spec as omitted.
        let total = linked.len();
        let mut left_out = total;
        for (index, (id, mut memory)) in linked.into_iter().enumerate() {
            let Some(spec) = self.ledger.spec_get(project.id, id)? else { continue };
            let criteria = self.ledger.spec_criteria_list(project.id, id)?;
            let more = format!("\n(+{} more linked spec(s))", total - index);
            // The specs after this one may be left out: room is kept for what the tail holds then.
            let limit = TASK_SPEC_CONTEXT_MAX_BYTES
                - reserve_without(index + 1)
                - if index + 1 < total { more.len() } else { 0 };
            let start = out.len();
            let shown = append_spec_context(&mut out, project.id, &spec, &criteria, &mut memory, &needs, limit);
            // One with no room for what a prerequisite left is left out as well: the tail tells that.
            if out.len() > limit || shown == 0 && memory.iter().any(|m| of_a_need(&m.record)) {
                out.truncate(start);
                out.push_str(&more);
                left_out = index;
                break;
            }
            outlines.push((out.len(), spec.body_md));
        }
        let in_the_tail = tail_without(left_out).count();
        if in_the_tail > 0 {
            out.push_str(EXTRA_HEADING);
            let rows = tail_without(left_out).cloned();
            context_rows(&mut out, rows, in_the_tail, "entries", TASK_SPEC_CONTEXT_MAX_BYTES);
        }
        // Defer all outlines so even a later spec or a tail memory always takes priority.
        let mut inserted = 0;
        for (position, body) in outlines {
            let line = section_line(&body, (TASK_SPEC_CONTEXT_MAX_BYTES - out.len()).min(200));
            out.insert_str(position + inserted, &line);
            inserted += line.len();
        }
        Ok(Some(out))
    }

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
    /// (Person or Chief).
    pub(super) fn begin_spec_write(&self, caller: &Caller, project: &Project) -> Result<(Project, Caller), BoardError> {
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
        Ok((live_project, live_caller))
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
            revision: 0,
            milestones: Vec::new(),
            criteria,
            linked_tasks: Vec::new(),
            tasks_elsewhere: 0,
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

        // As Memory search shows by default, only current records: a superseded, withdrawn, or
        // cancelled-source record is history, and this view has no field to mark it so.
        let linked_memory = if include_memory {
            self.ledger
                .spec_current_memory(project.id, spec.id)?
                .into_iter()
                .map(|SpecMemoryEntry { record, explicit_link, via_task_id }| SpecLinkedMemoryView {
                    origin_thread: origin_thread(&record, project.id),
                    handle: memory_label(record.seq),
                    kind: record.kind,
                    topic: record.topic,
                    author: record.author_name,
                    author_role: record.author_role,
                    created_at_ms: record.created_at_ms,
                    summary: record.summary,
                    basis: record.basis,
                    limitation: record.limitation,
                    verdict: record.verdict,
                    attempt: record.attempt,
                    explicit_link,
                    via_task_id: via_task_id.map(task_label),
                })
                .collect()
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
            revision: spec.revision,
            milestones: parse_milestones(&spec.milestones_json),
            criteria: criteria.into_iter().map(criterion_view).collect(),
            linked_tasks,
            tasks_elsewhere: self.ledger.spec_open_tasks_elsewhere(project.id, spec.id)?,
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

    /// Create a Native Spec with no implicit links.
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
            let (live_project, _) = self.begin_spec_write(caller, project)?;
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
            self.build_native_spec_view(&live_project, created, true)
        })
    }

    /// Updates metadata, Markdown body, milestones, and/or criteria of an existing Native Spec. Refused
    /// where it was updated since the caller read it.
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
            let (live_project, _) = self.begin_spec_write(caller, project)?;
            let spec = self
                .ledger
                .spec_get_by_slug(live_project.id, &slug)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            if spec.revision != input.expected_revision {
                return refused(format!(
                    "spec {slug:?} changed since you read it: it is at revision {} now. Read it again with \
                     cf4 spec get {slug}, then update it from that revision.",
                    spec.revision
                ));
            }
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

    /// Changes a Native Spec's lifecycle status (`active`, `paused`, `completed`, `archived`). Pausing holds,
    /// and resuming releases, the linked tasks of every thread that shares the spec.
    pub fn native_spec_set_status(
        &self,
        caller: &Caller,
        project: &Project,
        slug: &str,
        status: NativeSpecStatus,
    ) -> Result<NativeSpecView, BoardError> {
        let slug = check_native_spec_slug(slug).map_err(BoardError::Refused)?;
        self.ledger.atomic(|| {
            let (live_project, _) = self.begin_spec_write(caller, project)?;
            let spec = self
                .ledger
                .spec_get_by_slug(live_project.id, &slug)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            let updated = self
                .ledger
                .spec_set_status(live_project.id, spec.id, status, self.now())?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            if status == NativeSpecStatus::Paused {
                for thread in self.ledger.threads_of_store(live_project.id)? {
                    self.hold_queued_tasks_for_paused_spec(thread.id, spec.id)?;
                }
            } else if spec.status == NativeSpecStatus::Paused {
                // Resumed: the routing guard rechecks every other linked spec and each `--needs`,
                // and only lined tasks start, so cancelled work stays cancelled.
                for thread in self.ledger.threads_of_store(live_project.id)? {
                    self.dispatch_all_free_slots(thread.id)?;
                }
            }
            self.build_native_spec_view(&live_project, updated, true)
        })
    }

    /// Holds every task of the thread `project_id` linked to the paused `spec_id` that is given but not yet
    /// read (`Queued`) back at the head of its member's line, the same member and route kept, then gives each
    /// slot this frees its next task that may start (`m-4662` #1). Work under way is not
    /// touched, nor a task sent back for rework or moved on after its member read it: that
    /// work has started, and its unread instruction carries what it needs.
    ///
    /// Its unread messages are retired as replaced, as an exhausted dispatch's are on
    /// reassignment: never read, so the next give is not taken for a send-back. Unread notes
    /// from people are kept in the brief (never for a `--blind` task).
    pub(super) fn hold_queued_tasks_for_paused_spec(&self, project_id: i64, spec_id: i64) -> Result<(), BoardError> {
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
            self.park_unread_task(&task, holder, now)?;
            held_any = true;
        }
        if held_any {
            self.dispatch_all_free_slots(project_id)?;
        }
        Ok(())
    }

    /// Explicitly accepts or unaccepts one acceptance criterion.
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

    /// Links a Board task of `project`'s own (`task_id`) to a Native Spec its store holds.
    pub fn native_spec_link_task(
        &self,
        caller: &Caller,
        project: &Project,
        slug: &str,
        task_id: i64,
    ) -> Result<NativeSpecView, BoardError> {
        let slug = check_native_spec_slug(slug).map_err(BoardError::Refused)?;
        self.ledger.atomic(|| {
            let (live_project, _) = self.begin_spec_write(caller, project)?;
            let spec = self
                .ledger
                .spec_get_by_slug(live_project.id, &slug)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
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
            let (live_project, _) = self.begin_spec_write(caller, project)?;
            let spec = self
                .ledger
                .spec_get_by_slug(live_project.id, &slug)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            let unlinked = self.ledger.spec_unlink_task(live_project.id, spec.id, task_id)?;
            if unlinked && spec.status == NativeSpecStatus::Paused {
                self.dispatch_all_free_slots(live_project.id)?;
            }
            self.build_native_spec_view(&live_project, spec, true)
        })
    }

    /// Links a CF4 Memory record (`memory_seq`) to a Native Spec: both of the store `project` shares with its
    /// other threads, whichever wrote them.
    pub fn native_spec_link_memory(
        &self,
        caller: &Caller,
        project: &Project,
        slug: &str,
        memory_seq: i64,
    ) -> Result<NativeSpecView, BoardError> {
        let slug = check_native_spec_slug(slug).map_err(BoardError::Refused)?;
        self.ledger.atomic(|| {
            let (live_project, _) = self.begin_spec_write(caller, project)?;
            let spec = self
                .ledger
                .spec_get_by_slug(live_project.id, &slug)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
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
            let (live_project, _) = self.begin_spec_write(caller, project)?;
            let spec = self
                .ledger
                .spec_get_by_slug(live_project.id, &slug)?
                .ok_or_else(|| BoardError::NotFound(format!("no spec named {slug:?} in this project")))?;
            let _ = self.ledger.spec_unlink_memory(live_project.id, spec.id, memory_seq)?;
            self.build_native_spec_view(&live_project, spec, true)
        })
    }

    /// Exports one or all host-stored Native Specs of `project` as a portable Markdown bundle,
    /// in slug order: `<slug>/SPEC.md` for each, followed by the related Markdown its body ends
    /// in, each back at `<slug>/<path>`; and for a whole-project export an `INDEX.md` first.
    /// Carries no private Board tasks and no CF4 Memory. Each reference, from any file, that does
    /// not travel with the bundle (a local path or file, an attachment, Markdown outside it, an
    /// HTML image, a `data:` URI) is kept as written and named in `warnings`. Only the user may
    /// export specs, including on archived projects.
    pub fn native_spec_export(
        &self,
        caller: &Caller,
        project: &Project,
        slug: Option<&str>,
    ) -> Result<SpecExportBundle, BoardError> {
        require_spec_exporter(caller)?;
        self.ledger.read_snapshot(|| {
            let (live_project, _) = self.begin_spec_read(caller, project)?;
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

    use crate::{text, TaskNewOptions};
    use cf_base::time::ManualClock;
    use cf_ledger::{Ledger, Message, NewMember, Task};
    use cf_proto::{
        MemoryAttempt, MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic,
        MemoryVerdict, SpecMilestoneView,
    };
    use cf_proto::{MessageKind, Withheld};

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
                    tier: role.takes_tasks().then_some(cf_proto::Tier::Complex),
                    roles: &[],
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
        memory_of_kind(board, project_id, MemoryKind::Verification, summary, source_task_id, supersedes_id)
    }

    /// A record of `kind`, from `source_task_id`'s work when given, superseding `supersedes_id`
    /// when given; a verification's verdict is a fail.
    fn memory_of_kind(
        board: &Board,
        project_id: i64,
        kind: MemoryKind,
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
                kind,
                topic: MemoryTopic::Test,
                summary: Some(summary),
                limitation: MemoryLimitation::NoneStated,
                basis: MemoryBasis::Observed,
                task_outcome: None,
                attempt: (kind == MemoryKind::Attempt).then_some(MemoryAttempt::Tried),
                verdict: (kind == MemoryKind::Verification).then_some(MemoryVerdict::Fail),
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

        /// A task the person writes and gives to `to` at once.
        fn given(&self, title: &str, to: &str) -> Task {
            self.board.task_new_given(&Caller::Person, &self.project, title, "Do it.", to).unwrap()
        }

        /// A written task the person gives to `to` by name.
        fn assign(&self, task: &Task, to: &str) -> Task {
            let (task, member) = self.board.may_assign(&Caller::Person, &self.project, task.id, to).unwrap();
            self.board.assigned(&Caller::Person, &task, &member).unwrap()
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
    fn new_task_spec_links_are_deduplicated_and_fail_atomically() {
        let t = team();
        let ledger = t.board.ledger();
        let other = ledger.project_add("other", "Other", &t.project.dir, 1).unwrap();
        t.board
            .native_spec_create(
                &Caller::Person,
                &other,
                &NativeSpecCreateInput {
                    slug: "foreign",
                    title: "Other",
                    priority: NativeSpecPriority::Medium,
                    objective: "",
                    body_md: "",
                    milestones: &[],
                    criteria: &[],
                },
            )
            .unwrap();
        let slugs = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
        for slug in slugs {
            t.spec(slug);
        }
        let create = |specs: &[&str]| {
            t.board.task_new_with_options(
                &t.chief,
                &t.project,
                "Plan",
                "Do it.",
                TaskNewOptions { specs, ..Default::default() },
            )
        };
        for slug in ["../bad", "missing", "foreign"] {
            assert!(
                matches!(create(&["a", slug]), Err(BoardError::Refused(msg)) if msg == "spec is not available on this board")
            );
        }
        assert!(matches!(create(&slugs), Err(BoardError::Refused(msg)) if msg == "a task may link at most 8 specs"));
        assert!(ledger.tasks(t.project.id).unwrap().is_empty());
        assert!(t.board.native_spec_get(&t.chief, &t.project, "a").unwrap().linked_tasks.is_empty());
        let task = create(&["a", "b", "c", "d", "e", "f", "g", "h", " a "]).unwrap();
        assert_eq!(task.state, TaskState::Backlog);
        assert_eq!(ledger.task_spec_ids(t.project.id, task.id).unwrap().len(), 8);
    }

    #[test]
    fn paused_spec_holds_new_named_and_continuation_tasks_before_any_delivery() {
        let t = team();
        let previous = t.given("First", "w1");
        t.board.inbox(&t.w1, &t.project).unwrap();
        t.board.task_finish(&t.w1, Some(previous.id), "Done.").unwrap();
        t.board.accepted(previous.id).unwrap();
        t.spec("active");
        t.spec("held");
        t.set_status("held", NativeSpecStatus::Paused);
        let opts = TaskNewOptions { specs: &["active", "held"], ..Default::default() };
        let named = t
            .board
            .task_new_given_with_options(&Caller::Person, &t.project, "Named", "Do it.", "w2", None, opts)
            .unwrap();
        let after = t
            .board
            .task_new_after_with_options(&t.chief, &t.project, "Continue", "Next.", previous.id, None, opts)
            .unwrap();
        assert_eq!(after.continue_from_task_id, Some(previous.id));
        for task in [&named, &after] {
            assert!(t.board.ledger().task_dependencies_unfinished(task.id).unwrap().is_empty());
            assert_eq!(t.board.ledger().task_spec_ids(t.project.id, task.id).unwrap().len(), 2);
            assert_eq!(task.state, TaskState::Lined);
            assert!(t.gives(task).is_empty());
        }
        t.set_status("held", NativeSpecStatus::Active);
        for (task, holder) in [(&named, &t.w2), (&after, &t.w1)] {
            let released = t.task(task);
            assert_eq!((released.state, released.assignee), (TaskState::Queued, Some(Team::id_of(holder))));
            assert_eq!(t.gives(task).len(), 1);
        }
    }

    #[test]
    fn blind_routed_creation_honours_pause_and_exposes_only_neutral_spec_details() {
        let t = team();
        let mut reviewer = add_member(&t.board, t.project.id, "review", MemberRole::Reviewer);
        t.board
            .native_spec_create(
                &t.chief,
                &t.project,
                &NativeSpecCreateInput {
                    slug: "review",
                    title: "Review",
                    priority: NativeSpecPriority::High,
                    objective: "Verify.",
                    body_md: "Secret body",
                    milestones: &[],
                    criteria: &[],
                },
            )
            .unwrap();
        let memory = seed_memory(&t.board, t.project.id, "Secret finding");
        t.board.native_spec_link_memory(&t.chief, &t.project, "review", memory.seq).unwrap();
        t.set_status("review", NativeSpecStatus::Paused);
        let opts = TaskNewOptions { blind: true, specs: &["review"], ..Default::default() };
        let task = t
            .board
            .task_new_routed_with_options(&t.chief, &t.project, "Review", "Check it.", MemberRole::Reviewer, None, opts)
            .unwrap();
        assert_eq!((task.state, task.assignee), (TaskState::Lined, None));
        assert!(t.gives(&task).is_empty());
        assert_eq!(t.board.task_spec_context(&t.project, task.id, Channel::Mcp).unwrap(), None);
        t.set_status("review", NativeSpecStatus::Active);
        let released = t.task(&task);
        assert_eq!((released.state, released.assignee), (TaskState::Queued, Some(reviewer.id)));
        reviewer.scope = Some(task.id);
        let caller = Caller::Member(reviewer);
        t.board.inbox(&caller, &t.project).unwrap();
        let view = t.board.native_spec_get(&caller, &t.project, "review").unwrap();
        assert!(view.blind_projected);
        assert_eq!(view.objective, "Verify.");
        assert!(view.body_md.is_empty() && view.linked_memory.is_empty() && view.linked_tasks.is_empty());
        assert_eq!(t.board.task_spec_context(&t.project, task.id, Channel::Cli).unwrap(), None);
    }

    #[test]
    fn paused_spec_does_not_bypass_blind_runner_validation() {
        let mut t = team();
        t.board = t.board.with_names_conversation(Arc::new(|_, args| args.iter().any(|arg| arg == "--resume")));
        for name in ["w1", "w2"] {
            t.board
                .member_change(&Caller::Person, &t.project, name, "codex", None, &["--resume".into(), "old".into()])
                .unwrap();
        }
        t.spec("held");
        t.set_status("held", NativeSpecStatus::Paused);
        let opts = TaskNewOptions { blind: true, specs: &["held"], ..Default::default() };
        let result = t.board.task_new_routed_with_options(
            &t.chief,
            &t.project,
            "Blind",
            "Check it.",
            MemberRole::Worker,
            None,
            opts,
        );
        assert!(matches!(result, Err(BoardError::Refused(msg)) if msg.contains("resume flag")));
        assert!(t.board.ledger().tasks(t.project.id).unwrap().is_empty());
        assert!(t.board.native_spec_get(&t.chief, &t.project, "held").unwrap().linked_tasks.is_empty());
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
    fn an_update_from_a_revision_that_is_no_longer_the_specs_changes_nothing() {
        let t = team();
        t.spec("auth");
        let read = || t.board.native_spec_get(&t.chief, &t.project, "auth").unwrap();
        let retitle = |expected_revision, title| {
            let edit = NativeSpecUpdateInput { expected_revision, title: Some(title), ..Default::default() };
            t.board.native_spec_update(&t.chief, &t.project, "auth", &edit)
        };
        assert_eq!(read().revision, 1);
        assert_eq!(retitle(1, "First").unwrap().revision, 2);

        let before = read();
        let why = retitle(1, "Second").unwrap_err().to_string();
        assert_eq!(
            why,
            "spec \"auth\" changed since you read it: it is at revision 2 now. Read it again with \
             cf4 spec get auth, then update it from that revision."
        );
        assert_eq!(read(), before);

        // A change of its status is no update.
        assert_eq!(t.set_status("auth", NativeSpecStatus::Paused).revision, 2);
        assert_eq!(retitle(2, "Second").unwrap().title, "Second");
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
        let edit = NativeSpecUpdateInput {
            expected_revision: 1,
            objective: Some("Planned while paused."),
            ..NativeSpecUpdateInput::default()
        };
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
            .task_new_given_as(&Caller::Person, &t.project, "Needing", "Then this.", "w1", None, &[needed.id])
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
    fn task_spec_context_only_uses_direct_links_in_its_project() {
        let t = team();
        let ledger = t.board.ledger();
        let other = ledger.project_add("other", "Other", &t.project.dir, 1).unwrap();
        let linked = ledger.task_add(t.project.id, "Linked", "b", 1).unwrap();
        let other_task = t.given("Independent", "w1");
        let context = |project, id| t.board.task_spec_context(project, id, Channel::Mcp).unwrap();
        assert_eq!(context(&t.project, -1), None);
        assert_eq!(context(&t.project, other_task.id), None);
        t.spec("linked");
        t.link("linked", &linked);
        let memory = seed_memory(&t.board, t.project.id, "Linked decision");
        t.board.native_spec_link_memory(&t.chief, &t.project, "linked", memory.seq).unwrap();
        assert!(context(&t.project, linked.id).unwrap().contains("Linked decision"));
        let fallback = context(&t.project, other_task.id).unwrap();
        assert!(fallback.starts_with("Project memory context") && fallback.contains("Linked decision"));
        assert_eq!(context(&other, linked.id), None);
        let foreign = ledger.task_add(other.id, "Other", "b", 1).unwrap();
        assert_eq!(context(&other, foreign.id), None);

        t.spec("direct");
        t.link("direct", &other_task);
        ledger.task_set_blind(other_task.id, true).unwrap();
        assert_eq!(context(&t.project, other_task.id), None);
        ledger.task_clear_blind_for_test(other_task.id).unwrap();
        assert_eq!(context(&t.project, other_task.id), None);
        ledger.task_set_blind(other_task.id, false).unwrap();
        let direct = context(&t.project, other_task.id).unwrap();
        assert!(direct.ends_with("\n- direct [active · medium] — direct"));
        assert!(!direct.contains("linked") && !direct.contains("Linked decision"));
    }

    #[test]
    fn new_routed_task_sees_every_kind_from_the_linked_task_and_its_outcome() {
        let t = team();
        t.spec("shared");
        let opts = TaskNewOptions { specs: &["shared"], ..Default::default() };
        let source = t.board.task_new_with_options(&t.chief, &t.project, "Source", "Build.", opts).unwrap();
        for kind in MemoryKind::ALL {
            memory_of_kind(&t.board, t.project.id, kind, "Note", Some(source.id), None);
        }
        seed_memory(&t.board, t.project.id, "Repo convention");
        let task = t
            .board
            .task_new_routed_with_options(&t.chief, &t.project, "Follow up", "Check.", MemberRole::Worker, None, opts)
            .unwrap();
        assert_eq!(task.state, TaskState::Queued);
        let context = t.board.task_spec_context(&t.project, task.id, Channel::Mcp).unwrap().unwrap();
        assert!(context.starts_with("Linked spec context"));
        for tag in ["[decision/test]", "[finding/test]", "[attempt/test]", "[verification/test · fail]"] {
            assert!(context.contains(tag), "{context}");
        }
        assert!(context.contains("Repo convention"));
    }

    fn shared_prerequisite(criteria_count: usize, records: usize) -> (Team, Task) {
        let t = team();
        let task = t.given("Verify", "w1");
        let build = t.given("Build", "w2");
        t.board.ledger().task_dependencies_add(task.id, &[build.id]).unwrap();
        let long = "x".repeat(300);
        let criteria = vec![SpecCriterionInput { seq: None, text: long.clone() }; criteria_count];
        let input = NativeSpecCreateInput {
            slug: "a",
            title: "A",
            priority: NativeSpecPriority::High,
            objective: "",
            body_md: "",
            milestones: &[],
            criteria: &criteria,
        };
        t.board.native_spec_create(&t.chief, &t.project, &input).unwrap();
        t.link("a", &task);
        t.link("a", &build);
        for _ in 0..records {
            memory_record(&t.board, t.project.id, &long, Some(build.id), None);
        }
        (t, task)
    }

    #[test]
    fn shared_prerequisite_omissions_are_never_reprinted_in_the_tail() {
        let (t, task) = shared_prerequisite(20, 3);
        let text = t.board.task_spec_context(&t.project, task.id, Channel::Cli).unwrap().unwrap();
        assert!(text.len() <= TASK_SPEC_CONTEXT_MAX_BYTES);
        assert!(text.contains("Open criteria (20/20 remaining)") && text.contains("more open criteria"));
        assert_eq!(text.matches("\n    M-").count(), 1, "{text}");
        assert!(text.contains("M-3 [") && text.contains("(+2 more linked memory entries)"), "{text}");
        assert!(!text.contains("Dependency and project memory:"), "{text}");
    }

    /// Where a later spec is left out, what a prerequisite saved under it is told in the tail; where that spec is
    /// shown, under it alone.
    #[test]
    fn a_prerequisites_memory_is_told_where_its_spec_is_left_out() {
        let t = team();
        let [task, build] = [("Verify", "w1"), ("Build", "w2")].map(|(title, to)| t.given(title, to));
        t.board.ledger().task_dependencies_add(task.id, &[build.id]).unwrap();
        let long = "x".repeat(300);
        let spec = |slug, criteria: &[SpecCriterionInput]| {
            let input = NativeSpecCreateInput {
                slug,
                title: &long,
                priority: NativeSpecPriority::High,
                objective: &long,
                body_md: "",
                milestones: &[],
                criteria,
            };
            t.board.native_spec_create(&t.chief, &t.project, &input).unwrap();
            t.link(slug, &task);
        };
        spec("first", &vec![SpecCriterionInput { seq: None, text: long.clone() }; 20]);
        spec("second", &[]);
        t.link("second", &build);
        memory_record(&t.board, t.project.id, "Needed.", Some(build.id), None);
        memory_record(&t.board, t.project.id, "Of the task itself.", Some(task.id), None);

        let context = || t.board.task_spec_context(&t.project, task.id, Channel::Cli).unwrap().unwrap();
        let crowded = context();
        assert!(crowded.len() <= TASK_SPEC_CONTEXT_MAX_BYTES);
        assert!(crowded.contains("- first [") && !crowded.contains("- second ["), "{crowded}");
        let tail =
            "\n(+1 more linked spec(s))\nDependency and project memory:\n    M-1 [verification/test · fail] Needed.";
        assert!(crowded.ends_with(tail), "{crowded}");

        for seq in 1..=20 {
            t.board.native_spec_criterion_accept(&t.chief, &t.project, "first", seq, true).unwrap();
        }
        let roomy = context();
        assert!(roomy.contains("- second [") && !roomy.contains("Dependency and project memory:"), "{roomy}");
        assert_eq!(roomy.matches("M-1 [").count(), 1, "{roomy}");
    }

    #[test]
    fn attached_sections_use_searchable_titles_outside_code_only_on_informed_tasks() {
        let t = team();
        let task = t.given("Build", "w1");
        t.spec("contract");
        t.link("contract", &task);
        let body = "# Top\r\n## Inputs ##\r\n- ```md\n  ## fake\n  ```\n~~~\n## hidden\n~~~\n## Résumé\n### Nested";
        let update = NativeSpecUpdateInput { expected_revision: 1, body_md: Some(body), ..Default::default() };
        t.board.native_spec_update(&t.chief, &t.project, "contract", &update).unwrap();
        let context = |channel| t.board.task_spec_context(&t.project, task.id, channel).unwrap();
        for channel in [Channel::Cli, Channel::Mcp] {
            assert!(context(channel).unwrap().ends_with("\n  Sections: Inputs, Résumé"));
        }
        t.board.ledger().task_set_blind(task.id, true).unwrap();
        assert_eq!(context(Channel::Cli), None);
        t.board.ledger().task_clear_blind_for_test(task.id).unwrap();
        assert_eq!(context(Channel::Mcp), None);
    }

    #[test]
    fn section_line_counts_whole_titles_or_omits_the_line() {
        let body = "# α\n# Longer title\n# Third";
        let short = "\n  Sections: α, +2 more";
        assert_eq!(section_line(body, short.len()), short);
        assert_eq!(section_line(body, short.len() - 1), "");
        assert_eq!(section_line("# α\n# B", short.len()), "\n  Sections: α, B");
        assert_eq!(section_line("No headings", 200), "");
    }

    #[test]
    fn shared_prerequisite_leaves_room_for_all_criteria_and_a_second_spec() {
        let (t, task) = shared_prerequisite(10, 1);
        let title = "B".repeat(180);
        let input = NativeSpecCreateInput {
            slug: "b",
            title: &title,
            priority: NativeSpecPriority::High,
            objective: "",
            body_md: "",
            milestones: &[],
            criteria: &[],
        };
        t.board.native_spec_create(&t.chief, &t.project, &input).unwrap();
        t.link("b", &task);
        let context = || t.board.task_spec_context(&t.project, task.id, Channel::Cli).unwrap().unwrap();
        let text = context();
        assert!(text.len() <= TASK_SPEC_CONTEXT_MAX_BYTES);
        assert_eq!(text.matches("\n    (").count(), 10, "{text}");
        assert_eq!(text.matches("M-1 [").count(), 1);
        assert!(text.ends_with(&format!("- b [active · high] — {title}")), "{text}");
        assert!(!text.contains("(+") && !text.contains("Dependency and project memory:"));

        // The same memory linked again still belongs to a. A short convention only needs its own bytes.
        t.board.native_spec_link_memory(&t.chief, &t.project, "b", 1).unwrap();
        seed_memory(&t.board, t.project.id, "Use tabs.");
        let with_note = context();
        assert!(with_note.len() <= TASK_SPEC_CONTEXT_MAX_BYTES);
        assert!(with_note.starts_with(&text) && with_note.ends_with("Use tabs."), "{with_note}");
        assert_eq!(with_note.matches("M-1 [").count(), 1);

        // A full outline in the first spec would displace the second spec and project memory.
        let headings = format!("## {}\n## End", "é".repeat(85));
        let update = NativeSpecUpdateInput { expected_revision: 1, body_md: Some(&headings), ..Default::default() };
        t.board.native_spec_update(&t.chief, &t.project, "a", &update).unwrap();
        assert_eq!(context(), with_note);
    }

    #[test]
    fn linked_context_keeps_prerequisites_and_worker_updates_under_memory_pressure() {
        let t = team();
        let ledger = t.board.ledger();
        let task = t.given("Verify", "w1");
        let build = t.given("Build", "w2");
        let prep = ledger.task_add(t.project.id, "Prepare", "b", 1).unwrap();
        ledger.task_dependencies_add(task.id, &[build.id, prep.id]).unwrap();
        t.spec("shared");
        t.link("shared", &task);
        t.link("shared", &build);
        for _ in 0..15 {
            let old = seed_memory(&t.board, t.project.id, &"🦀".repeat(240));
            t.board.native_spec_link_memory(&t.chief, &t.project, "shared", old.seq).unwrap();
        }
        memory_record(&t.board, t.project.id, "Direct outside spec", Some(prep.id), None);
        memory_record(&t.board, t.project.id, "Direct inside spec", Some(build.id), None);
        memory_record(&t.board, t.project.id, "Latest linked task", Some(task.id), None);
        seed_memory(&t.board, t.project.id, "Repository convention");
        for channel in [Channel::Cli, Channel::Mcp] {
            let text = t.board.task_spec_context(&t.project, task.id, channel).unwrap().unwrap();
            assert!(text.len() <= TASK_SPEC_CONTEXT_MAX_BYTES);
            for summary in ["Direct inside spec", "Direct outside spec", "Latest linked task", "Repository convention"]
            {
                assert_eq!(text.matches(summary).count(), 1, "{text}");
            }
            assert!(text.find("Direct inside spec").unwrap() < text.find("Latest linked task").unwrap());
            assert!(text.find("Latest linked task").unwrap() < text.find('🦀').unwrap());
            let omitted = 15 - text.lines().filter(|row| row.contains('🦀')).count();
            assert!(omitted > 0 && text.contains(&format!("(+{omitted} more linked memory entries)")), "{text}");
        }
        ledger.task_set_blind(task.id, true).unwrap();
        assert_eq!(t.board.task_spec_context(&t.project, task.id, Channel::Cli).unwrap(), None);
        ledger.task_clear_blind_for_test(task.id).unwrap();
        assert_eq!(t.board.task_spec_context(&t.project, task.id, Channel::Mcp).unwrap(), None);
    }

    #[test]
    fn unlinked_context_promotes_older_direct_needs_before_project_scope_without_duplicates() {
        let t = team();
        let task = t.given("Verify", "w1");
        let build = t.given("Build", "w2");
        t.board.ledger().task_dependencies_add(task.id, &[build.id]).unwrap();
        for summary in ["Older prerequisite", "Newer prerequisite"] {
            memory_record(&t.board, t.project.id, summary, Some(build.id), None);
        }
        seed_memory(&t.board, t.project.id, "Project convention");
        for i in 1..=12 {
            memory_record(&t.board, t.project.id, &format!("Other {i}"), Some(task.id), None);
        }
        let text = t.board.task_spec_context(&t.project, task.id, Channel::Mcp).unwrap().unwrap();
        let rows: Vec<_> = text.lines().filter_map(|row| row.split_once("] ").map(|(_, summary)| summary)).collect();
        assert_eq!(
            rows,
            [
                "Newer prerequisite",
                "Older prerequisite",
                "Project convention",
                "Other 12",
                "Other 11",
                "Other 10",
                "Other 9",
                "Other 8"
            ]
        );
        assert!(text.ends_with("(+7 more project memory entries)"));
    }

    #[test]
    fn unlinked_context_prioritizes_project_scope_and_caps_rows_and_utf8_bytes() {
        let t = team();
        let task = t.given("Read", "w1");
        let source = t.given("Source", "w2");
        let context = |channel| t.board.task_spec_context(&t.project, task.id, channel).unwrap();
        assert_eq!(context(Channel::Cli), None);
        for summary in ["Older", "Newer"] {
            seed_memory(&t.board, t.project.id, summary);
        }
        for i in 1..=10 {
            memory_record(&t.board, t.project.id, &format!("Task {i}"), Some(source.id), None);
        }
        for (channel, hint) in [(Channel::Cli, "`cf4 memory search`"), (Channel::Mcp, "`memory_search`")] {
            let text = context(channel).unwrap();
            assert!(text
                .starts_with(&format!("Project memory context (auto-attached; use {hint} only for missing details):")));
            let rows: Vec<_> =
                text.lines().filter_map(|row| row.split_once("] ").map(|(_, summary)| summary)).collect();
            assert_eq!(rows, ["Newer", "Older", "Task 10", "Task 9", "Task 8", "Task 7", "Task 6", "Task 5"]);
            assert!(text.ends_with("(+4 more project memory entries)"));
        }

        for _ in 0..8 {
            seed_memory(&t.board, t.project.id, &"🦀".repeat(250));
        }
        let text = context(Channel::Cli).unwrap();
        let shown = text.matches("\n    M-").count();
        assert!((1..8).contains(&shown) && text.len() <= 1_536, "{text}");
        assert_eq!(text.matches('…').count(), shown);
        assert!(text.ends_with(&format!("(+{} more project memory entries)", 20 - shown)));
        t.board.ledger().task_set_blind(task.id, true).unwrap();
        assert_eq!(context(Channel::Cli), None);
        t.board.ledger().task_clear_blind_for_test(task.id).unwrap();
        assert_eq!(context(Channel::Mcp), None);
    }

    #[test]
    fn task_spec_context_caps_multibyte_fields_and_counts_omitted_rows_and_specs() {
        let t = team();
        let task = t.given("Build", "w1");
        let long = "🦀".repeat(250);
        let criteria = vec![SpecCriterionInput { seq: None, text: long.clone() }; 20];
        let input = NativeSpecCreateInput {
            slug: "large",
            title: &long,
            priority: NativeSpecPriority::High,
            objective: &long,
            body_md: "",
            milestones: &[],
            criteria: &criteria,
        };
        t.board.native_spec_create(&t.chief, &t.project, &input).unwrap();
        t.link("large", &task);
        for _ in 0..10 {
            let record = seed_memory(&t.board, t.project.id, &long);
            t.board.native_spec_link_memory(&t.chief, &t.project, "large", record.seq).unwrap();
        }
        for slug in ["second", "third"] {
            t.board.native_spec_create(&t.chief, &t.project, &NativeSpecCreateInput { slug, ..input.clone() }).unwrap();
            t.link(slug, &task);
        }
        for channel in [Channel::Cli, Channel::Mcp] {
            let context = t.board.task_spec_context(&t.project, task.id, channel).unwrap().unwrap();
            assert!(context.len() <= TASK_SPEC_CONTEXT_MAX_BYTES, "{context}");
            let shown = context.matches("\n    (").count() - context.matches("\n    (+").count();
            assert!(shown > 0);
            assert!(context.contains(&format!("(+{} more open criteria)", 20 - shown)), "{context}");
            assert!(context.contains("M-10 [verification/test · fail] 🦀"));
            assert!(context.contains("(+9 more linked memory entries)"), "{context}");
            assert!(context.ends_with("(+2 more linked spec(s))"), "{context}");
            for line in context.lines().filter(|l| l.contains('🦀')) {
                assert!(line.ends_with('…'), "{line}");
                assert!(line.len() <= 240, "{line}");
            }
        }

        for _ in 0..10 {
            seed_memory(&t.board, t.project.id, &"🦊".repeat(250));
        }
        let text = t.board.task_spec_context(&t.project, task.id, Channel::Cli).unwrap().unwrap();
        assert!(text.len() <= TASK_SPEC_CONTEXT_MAX_BYTES);
        let shown = text.lines().filter(|row| row.contains('🦊')).count();
        assert!((2..10).contains(&shown), "{text}");
        assert!(text.ends_with(&format!("(+{} more entries)", 10 - shown)), "{text}");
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
        let edit =
            NativeSpecUpdateInput { expected_revision: 1, criteria: Some(&edited), ..NativeSpecUpdateInput::default() };
        let view = t.board.native_spec_update(&t.chief, &t.project, "evidence", &edit).unwrap();
        let flags: Vec<(bool, bool)> = view.criteria.iter().map(|c| (c.accepted, c.needs_recheck)).collect();
        assert_eq!(flags, [(true, false), (true, true), (false, false)]);
        assert_eq!(view.progress.criteria_accepted, 1);

        let withdrawn = seed_memory(&t.board, t.project.id, "Withdrawn.");
        t.board.native_spec_link_memory(&t.chief, &t.project, "evidence", withdrawn.seq).unwrap();
        t.board.memory_withdraw(&Caller::Person, &t.project, withdrawn.seq).unwrap();
        let derived = memory_record(&t.board, t.project.id, "Task\n finding.", Some(built.id), None);
        let context = |channel| t.board.task_spec_context(&t.project, built.id, channel).unwrap().unwrap();
        // Only open criteria and current memory, newest first regardless of link provenance.
        let body = format!(
            "\n- evidence [active · high] — Evidence\
             \n  Open criteria (2/3 remaining):\
             \n    (2) Safe under load [recheck]\
             \n    (3) Small\
             \n  Linked memory:\
             \n    M-{} [verification/test · fail] Task finding.\
             \n    M-{} [verification/test · fail] Newer finding.\
             \n    M-{} [verification/test · fail] Current finding.",
            derived.seq, newer.seq, current.seq
        );
        for (channel, hint) in [
            (Channel::Cli, "`cf4 spec get <slug> --section \"<heading>\"` or `cf4 memory search`"),
            (Channel::Mcp, "`spec_get` with `section` or `memory_search`"),
        ] {
            assert_eq!(
                context(channel),
                format!("Linked spec context (auto-attached; read missing details only via {hint}):{body}")
            );
        }
        for seq in [2, 3] {
            t.board.native_spec_criterion_accept(&t.chief, &t.project, "evidence", seq, true).unwrap();
        }
        assert!(context(Channel::Cli).contains("Criteria: all 3 accepted."));
    }

    #[test]
    fn linked_task_memory_shows_once_beside_hand_links_and_never_leaks() {
        let t = team();
        let criteria = [SpecCriterionInput { seq: None, text: "Holds".into() }];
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
        let built = t.given("Build", "w1");
        let decision =
            memory_of_kind(&t.board, t.project.id, MemoryKind::Decision, "PRIVATE-DECISION", Some(built.id), None);
        let finding = memory_of_kind(&t.board, t.project.id, MemoryKind::Finding, "Slow disk.", Some(built.id), None);
        let provenance = |view: &NativeSpecView| -> Vec<(String, bool, Option<String>)> {
            let entries = view.linked_memory.iter();
            entries.map(|entry| (entry.handle.clone(), entry.explicit_link, entry.via_task_id.clone())).collect()
        };
        let (decision_handle, finding_handle) = (memory_label(decision.seq), memory_label(finding.seq));
        let via_built = Some(task_label(built.id));
        let get = || t.board.native_spec_get(&t.chief, &t.project, "evidence").unwrap();
        let link_memory = |seq| t.board.native_spec_link_memory(&t.chief, &t.project, "evidence", seq).unwrap();
        assert!(get().linked_memory.is_empty());

        // The link reply already includes both records with their task provenance.
        let view = t.link("evidence", &built);
        assert_eq!(
            provenance(&view),
            [(decision_handle.clone(), false, via_built.clone()), (finding_handle.clone(), false, via_built.clone())]
        );
        link_memory(decision.seq);
        let both =
            [(decision_handle.clone(), true, via_built.clone()), (finding_handle.clone(), true, via_built.clone())];
        assert_eq!(provenance(&link_memory(finding.seq)), both);

        // Unlinking the record by hand keeps it derived; unlinking the task keeps it linked by hand.
        let view = t.board.native_spec_unlink_memory(&t.chief, &t.project, "evidence", decision.seq).unwrap();
        let derived =
            [(decision_handle.clone(), false, via_built.clone()), (finding_handle.clone(), true, via_built.clone())];
        assert_eq!(provenance(&view), derived);
        link_memory(decision.seq);
        let by_hand = [(decision_handle.clone(), true, None), (finding_handle.clone(), true, None)];
        assert_eq!(provenance(&t.unlink("evidence", &built)), by_hand);
        t.link("evidence", &built);

        // The linked task finished and accepted accepts no criterion.
        t.board.inbox(&t.w1, &t.project).unwrap();
        t.board.task_finish(&t.w1, Some(built.id), "Built.").unwrap();
        t.board.accepted(built.id).unwrap();
        let view = get();
        assert_eq!(provenance(&view), both);
        assert!(!view.criteria[0].accepted);
        assert_eq!(view.progress.criteria_accepted, 0);

        // The export carries no memory, derived or linked.
        let bundle = t.board.native_spec_export(&Caller::Person, &t.project, None).unwrap();
        for file in &bundle.files {
            for private_text in ["PRIVATE-DECISION", &decision_handle, &finding_handle] {
                assert!(!file.content.contains(private_text), "{} carries {private_text}", file.path);
            }
        }

        // A blind task linked to the spec sees its neutral view, and an unclassified one no memory.
        let scoped = |caller: &Caller, task: &Task| {
            let Caller::Member(member) = caller else { panic!("the person holds no task") };
            Caller::Member(Member { scope: Some(task.id), ..member.clone() })
        };
        let ledger = t.board.ledger();
        let blind = ledger.task_add_with_blind(t.project.id, "Blind review", "b", true, 20).unwrap();
        ledger.task_set_assignee(blind.id, Some(Team::id_of(&t.w2)), 20).unwrap();
        ledger.task_set_state(blind.id, TaskState::Working, 20).unwrap();
        t.link("evidence", &blind);
        let projected = t.board.native_spec_get(&scoped(&t.w2, &blind), &t.project, "evidence").unwrap();
        assert!(projected.blind_projected && projected.linked_memory.is_empty());
        let legacy = ledger.task_add(t.project.id, "Legacy", "b", 30).unwrap();
        ledger.task_clear_blind_for_test(legacy.id).unwrap();
        ledger.task_set_assignee(legacy.id, Some(Team::id_of(&t.w1)), 30).unwrap();
        ledger.task_set_state(legacy.id, TaskState::Working, 30).unwrap();
        let unclassified = t.board.native_spec_get(&scoped(&t.w1, &legacy), &t.project, "evidence").unwrap();
        assert!(!unclassified.blind_projected && unclassified.linked_memory.is_empty());
        assert!(!unclassified.linked_tasks.is_empty());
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
        let recheck =
            NativeSpecUpdateInput { expected_revision: 1, recheck_seqs: &[1], ..NativeSpecUpdateInput::default() };
        t.board.native_spec_update(&t.chief, &t.project, "alpha", &recheck).unwrap();
        t.set_status("zeta", NativeSpecStatus::Paused);
        // Private Board and Memory records linked to the specs never travel.
        let private = t.given("PRIVATE-TASK-TITLE", "w1");
        let memory = seed_memory(&t.board, t.project.id, "PRIVATE-MEMORY-SUMMARY");
        for slug in ["alpha", "zeta"] {
            t.link(slug, &private);
            t.board.native_spec_link_memory(&t.chief, &t.project, slug, memory.seq).unwrap();
        }

        let bundle = t.board.native_spec_export(&Caller::Person, &t.project, None).unwrap();
        assert_eq!(bundle, t.board.native_spec_export(&Caller::Person, &t.project, None).unwrap(), "deterministic");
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
        let one = t.board.native_spec_export(&Caller::Person, &t.project, Some("alpha")).unwrap();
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
                &NativeSpecUpdateInput { expected_revision: 1, recheck_seqs: &[2], ..NativeSpecUpdateInput::default() },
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

        for caller in [&chief_caller, &Caller::Member(counsel), &Caller::Member(worker.clone())] {
            assert!(matches!(board.native_spec_export(caller, &project, None), Err(BoardError::NotAllowed(_))));
        }
        assert_eq!(board.native_spec_export(&Caller::Person, &project, None).unwrap().spec_count, 1);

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
        assert_eq!(board.task_spec_context(&project, blind_task.id, Channel::Mcp).unwrap(), None);
        let projected = board.native_spec_get(&blind_caller, &project, "auth-flow").unwrap();
        assert!(projected.blind_projected);
        assert_eq!((projected.revision, projected.tasks_elsewhere), (0, 0));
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
        board.native_spec_link_task(&chief_caller, &project, "auth-flow", legacy_task.id).unwrap();
        assert_eq!(board.task_spec_context(&project, legacy_task.id, Channel::Cli).unwrap(), None);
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
    fn only_chief_and_person_write_specs_and_archiving_stops_all_writes() {
        let ledger = Ledger::in_memory().unwrap();
        let clock = Arc::new(ManualClock::at(2_000));
        let board = Board::new(ledger, clock);
        let project = board.ledger().project_add("demo", "Demo", "/work/demo", 1).unwrap();
        let chief = add_member(&board, project.id, "chief", MemberRole::Chief);
        let w1 = add_member(&board, project.id, "w1", MemberRole::Worker);
        let counsel = add_member(&board, project.id, "counsel", MemberRole::Counsel);

        let chief_caller = Caller::Member(chief.clone());
        let worker = Caller::Member(w1);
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

        let f1 = board.task_new(&chief_caller, &project, "First", "b").unwrap();
        let f2 = board.task_new(&chief_caller, &project, "Second", "b").unwrap();
        board.native_spec_link_task(&chief_caller, &project, "chief-spec", f1.id).unwrap();
        board.native_spec_link_memory(&Caller::Person, &project, "chief-spec", mem.seq).unwrap();
        for agent in [&worker, &counsel_caller] {
            assert!(matches!(
                board.native_spec_create(
                    agent,
                    &project,
                    &NativeSpecCreateInput {
                        slug: "forbidden",
                        title: "Forbidden",
                        priority: NativeSpecPriority::High,
                        objective: "",
                        body_md: "",
                        milestones: &[],
                        criteria: &[]
                    }
                ),
                Err(BoardError::NotAllowed(_))
            ));
            assert!(matches!(
                board.native_spec_criterion_accept(agent, &project, "chief-spec", 1, false),
                Err(BoardError::NotAllowed(_))
            ));
            assert!(matches!(
                board.native_spec_update(
                    agent,
                    &project,
                    "chief-spec",
                    &NativeSpecUpdateInput {
                        expected_revision: 1,
                        title: Some("Hijack"),
                        ..NativeSpecUpdateInput::default()
                    },
                ),
                Err(BoardError::NotAllowed(_))
            ));
            assert!(matches!(
                board.native_spec_set_status(agent, &project, "chief-spec", NativeSpecStatus::Archived),
                Err(BoardError::NotAllowed(_))
            ));
            assert!(matches!(
                board.native_spec_link_memory(agent, &project, "chief-spec", mem.seq),
                Err(BoardError::NotAllowed(_))
            ));
            assert!(matches!(
                board.native_spec_link_task(agent, &project, "chief-spec", f2.id),
                Err(BoardError::NotAllowed(_))
            ));
            assert!(matches!(
                board.native_spec_unlink_task(agent, &project, "chief-spec", f1.id),
                Err(BoardError::NotAllowed(_))
            ));
        }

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
                "chief-spec",
                &NativeSpecUpdateInput { expected_revision: 1, title: Some("X"), ..NativeSpecUpdateInput::default() },
            ),
            Err(BoardError::Refused(_))
        ));
        assert!(matches!(
            board.native_spec_set_status(&Caller::Person, &project, "chief-spec", NativeSpecStatus::Paused),
            Err(BoardError::Refused(_))
        ));
        assert!(matches!(
            board.native_spec_criterion_accept(&Caller::Person, &project, "chief-spec", 1, false),
            Err(BoardError::Refused(_))
        ));
        assert!(matches!(
            board.native_spec_link_task(&Caller::Person, &project, "chief-spec", f2.id),
            Err(BoardError::Refused(_))
        ));
        assert!(matches!(
            board.native_spec_unlink_task(&Caller::Person, &project, "chief-spec", f1.id),
            Err(BoardError::Refused(_))
        ));
        assert!(matches!(
            board.native_spec_link_memory(&Caller::Person, &project, "chief-spec", mem.seq),
            Err(BoardError::Refused(_))
        ));
        assert!(matches!(
            board.native_spec_unlink_memory(&Caller::Person, &project, "chief-spec", mem.seq),
            Err(BoardError::Refused(_))
        ));

        // Agent reads refused on archived project.
        for agent in [&chief_caller, &worker, &counsel_caller] {
            assert!(matches!(board.native_specs_list(agent, &project, None), Err(BoardError::NotAllowed(_))));
            assert!(matches!(board.native_spec_get(agent, &project, "chief-spec"), Err(BoardError::NotAllowed(_))));
            assert!(matches!(board.native_spec_export(agent, &project, None), Err(BoardError::NotAllowed(_))));
        }

        // Person reads and export still succeed on archived project.
        assert_eq!(board.native_specs_list(&Caller::Person, &project, None).unwrap().len(), 1);
        assert_eq!(board.native_spec_get(&Caller::Person, &project, "chief-spec").unwrap().slug, "chief-spec");
        assert_eq!(board.native_spec_export(&Caller::Person, &project, None).unwrap().spec_count, 1);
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
        let bundle = t.board.native_spec_export(&Caller::Person, &t.project, Some("checked")).unwrap();
        assert_eq!(
            bundle.warnings,
            [
                "checked/SPEC.md: criterion 1 references a file this export does not include: report.pdf",
                "checked/SPEC.md: criterion 2 links to a local absolute path: /tmp/a.png",
            ]
        );
    }

    #[test]
    fn list_blockquote_keeps_the_following_fence_in_the_list_for_outline_and_export() {
        let body = "- Run\n  > note\n\n  ~~~md\n  code\n    ~~~\n\n## Related Markdown\n\n### a.md\nContent";
        assert_eq!(section_line(body, 200), "\n  Sections: Related Markdown");
        // A top-level quote ends the list, so four spaces no longer close the fence.
        assert_eq!(section_line(&body.replace("  > note", "> note"), 200), "");
        let (primary, related) = split_related_markdown(body).unwrap();
        assert_eq!(primary, "- Run\n  > note\n\n  ~~~md\n  code\n    ~~~");
        assert_eq!(related, [("a.md", "Content".to_owned())]);

        let t = team();
        let input = NativeSpecCreateInput {
            slug: "run",
            title: "Run",
            priority: NativeSpecPriority::Medium,
            objective: "",
            body_md: body,
            milestones: &[],
            criteria: &[SpecCriterionInput { seq: None, text: "Ready".into() }],
        };
        t.board.native_spec_create(&t.chief, &t.project, &input).unwrap();
        let bundle = t.board.native_spec_export(&Caller::Person, &t.project, Some("run")).unwrap();
        let [spec, file] = bundle.files.as_slice() else { panic!("{:?}", bundle.files) };
        assert_eq!(file.path, "run/a.md");
        assert_eq!(file.content, "Content\n");
        assert!(spec.content.ends_with(&format!("{primary}\n\n## Acceptance Criteria\n\n- [ ] (1) Ready\n")));
    }

    /// A body ending in `## Related Markdown` leaves as files of its own, so their links and the
    /// spec's links to them resolve within the bundle; a section naming a path no bundle may hold
    /// stays in `SPEC.md` as written.
    #[test]
    fn related_markdown_is_exported_as_its_own_files_with_no_broken_link() {
        let t = team();
        let create = |slug: &str, objective: &str, body_md: &str, criteria: &[SpecCriterionInput]| {
            let input = NativeSpecCreateInput {
                slug,
                title: slug,
                priority: NativeSpecPriority::Medium,
                objective,
                body_md,
                milestones: &[],
                criteria,
            };
            t.board.native_spec_create(&Caller::Person, &t.project, &input).unwrap();
        };
        let body = "See [notes](./notes.md) and [the archive](./archive/2026-12-01.md).\n\n\
                    ## Related Markdown\n\n\
                    ### archive/2026-12-01.md\n\n#### Old notes\n\n\
                    Back to [the spec](../SPEC.md) and [notes](../notes.md#findings).\n\n\
                    ### notes.md\n\n#### Notes\n\nBack to [the spec](./SPEC.md).\n\n##### Findings\n\n###### Deep";
        let criteria = [SpecCriterionInput { seq: None, text: "Tokens rotate.".into() }];
        create("auth", "Rotate tokens.", body, &criteria);

        let bundle = t.board.native_spec_export(&Caller::Person, &t.project, Some("auth")).unwrap();
        let paths: Vec<&str> = bundle.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["auth/SPEC.md", "auth/archive/2026-12-01.md", "auth/notes.md"]);
        assert!(bundle.warnings.is_empty(), "{:?}", bundle.warnings);
        let spec_md = &bundle.files[0].content;
        assert!(!spec_md.contains("Related Markdown") && spec_md.contains("See [notes](./notes.md)"), "{spec_md}");
        assert_eq!(
            bundle.files[1].content,
            "# Old notes\n\nBack to [the spec](../SPEC.md) and [notes](../notes.md#findings).\n"
        );
        assert_eq!(
            bundle.files[2].content, "# Notes\n\nBack to [the spec](./SPEC.md).\n\n## Findings\n\n### Deep\n",
            "a heading below level 3 comes back as level 3"
        );
        let whole = t.board.native_spec_export(&Caller::Person, &t.project, None).unwrap();
        let whole_paths: Vec<&str> = whole.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(whole_paths, ["INDEX.md", "auth/SPEC.md", "auth/archive/2026-12-01.md", "auth/notes.md"]);
        assert!(whole.warnings.is_empty(), "{:?}", whole.warnings);

        // Each related file's links resolve from its own folder; one to a file not exported is named.
        create(
            "links",
            "",
            "## Related Markdown\n\n### sub/x.md\n\n[up](../SPEC.md) [gone](./gone.md) [sibling](../sub/x.md)",
            &[],
        );
        let exported = t.board.native_spec_export(&Caller::Person, &t.project, Some("links")).unwrap();
        assert_eq!(
            exported.warnings,
            ["links/sub/x.md: text links to Markdown this export does not include: ./gone.md"]
        );

        // A path that would leave the spec's folder is never a file of the bundle.
        create("escape", "", "Body.\n\n## Related Markdown\n\n### ../x.md\n\nOutside.", &[]);
        let escape = t.board.native_spec_export(&Caller::Person, &t.project, Some("escape")).unwrap();
        let paths: Vec<&str> = escape.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["escape/SPEC.md"]);
        assert!(escape.files[0].content.contains("## Related Markdown\n\n### ../x.md\n\nOutside."));
    }

    /// An export writes each spec's created and updated times in RFC 3339, milliseconds too.
    #[test]
    fn an_export_writes_each_spec_s_times_to_the_millisecond() {
        // 2026-12-18T09:15:30.123Z
        let t = team_at(1_797_585_330_123);
        t.spec("native");
        let bundle = t.board.native_spec_export(&Caller::Person, &t.project, None).unwrap();
        let native = bundle.files.iter().find(|file| file.path == "native/SPEC.md").unwrap();
        assert!(
            native.content.contains("\ncreated: 2026-12-18T09:15:30.123Z\nupdated: 2026-12-18T09:15:30.123Z\n---\n"),
            "{}",
            native.content
        );
    }

    #[test]
    fn task_new_rejects_archived_spec_and_rolls_back_mixed_list_without_delivery() {
        let t = team();
        t.spec("active-spec");
        t.spec("archived-spec");
        t.board.native_spec_set_status(&t.chief, &t.project, "archived-spec", NativeSpecStatus::Archived).unwrap();

        let err = t
            .board
            .task_new_routed_with_options(
                &t.chief,
                &t.project,
                "Mixed spec link",
                "Must roll back completely.",
                MemberRole::Worker,
                Some(cf_proto::Tier::Standard),
                crate::TaskNewOptions { specs: &["active-spec", "archived-spec"], ..Default::default() },
            )
            .unwrap_err();
        assert!(
            matches!(err, BoardError::Refused(ref msg) if msg == "spec is not available on this board"),
            "expected Refused(spec unavailable), got {err:?}"
        );
        assert!(
            t.board.ledger().tasks(t.project.id).unwrap().is_empty(),
            "mixed [active, archived] must create 0 tasks"
        );
        assert!(
            t.board.ledger().messages_of(t.project.id).unwrap().is_empty(),
            "mixed [active, archived] must send 0 deliveries"
        );
        let active_view = t.board.native_spec_get(&t.chief, &t.project, "active-spec").unwrap();
        assert!(active_view.linked_tasks.is_empty(), "active spec must keep 0 links after rollback");
    }
}
