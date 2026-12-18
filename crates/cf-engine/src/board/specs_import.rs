//! Previewed, validated import of Native Specs (`[NS-05]`) from an untouched legacy `.specs/`
//! folder or a portable Markdown export bundle.
//!
//! Both sources become one [`SpecImportFiles`]: UTF-8 files by relative path, plus the entries
//! already turned away while gathering them. One set of rules admits files and one parser reads
//! them, so every file either becomes part of a spec or is named in `unsupported_files` with its
//! reason. Criteria arrive unaccepted, and no Board task or CF4 Memory travels with a spec.
//!
//! How a spec file reads:
//! - Frontmatter `id`, `title`, `status`, `priority`, `created` and `updated`; a root `registry.md`
//!   table fills in what it leaves out but `created`. The title falls back to the first
//!   `# Heading`, then the registry, then the slug. A time is a date (its midnight in UTC) or an
//!   RFC 3339 time; either one alone stands for both, and with neither the spec is dated now.
//! - `## Objective` or `## Overview`: its first paragraph is the objective; the rest opens the body.
//! - `## Milestones` in the portable form (`- **Title** (id) [status]: summary`) gives milestones;
//!   without it, Specmint `## Phase N: Title [status]` headings (or `### Phase` headings under
//!   `## Phases`) do, and their sections stay in the body.
//! - `## Acceptance Criteria` checkboxes are the criteria, all unaccepted; text in code there is
//!   a note in the body, never a criterion.
//! - A `Linked Tasks` or `Linked Memory` section, at any heading level and in any file of the
//!   spec, is left out; every other section is the body.
//! - Other Markdown in the spec's folder is appended to the body under `## Related Markdown`, each
//!   file under `### <path in the folder>` with its headings three levels lower, so no heading of
//!   it reads as a section of the spec or as another file. An export splits them back out.
//! - An empty spec file, and a Markdown file holding NUL bytes, is turned away.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use cf_ledger::{encode_spec_milestones, NewProjectSpec, Project, SpecCriterionInputRow};
use cf_proto::{
    check_native_spec_slug, NativeSpecPriority, NativeSpecStatus, SpecExportFile, SpecImportCollisionPolicy,
    SpecImportItemPreview, SpecImportPreview, SpecImportResult, SpecImportUnsupportedFile, SpecMilestoneView,
};

use super::{refused, require_spec_importer, Board, BoardError, Caller, BLIND_SPEC_DENIED};
use crate::history::utc_ms;

/// Deepest folder level read below the source root.
pub const MAX_IMPORT_DEPTH: usize = 6;
/// Most files one import looks at.
pub const MAX_IMPORT_FILES: usize = 400;
/// Largest file one import reads.
pub const MAX_IMPORT_FILE_BYTES: usize = 512 * 1024;
/// Most bytes one import reads in all.
pub const MAX_IMPORT_TOTAL_BYTES: usize = 16 * 1024 * 1024;

const REGISTRY_MD: &str = "registry.md";
const SPEC_MD: &str = "SPEC.md";
const RELATED_HEADING: &str = "## Related Markdown";
const EMPTY_SPEC: &str = "spec file is empty";
const CHECKED_NOTE: &str = "checked in the source: imported unaccepted, to be accepted explicitly on the host";

/// What an import source holds, gathered before it is read as specs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpecImportFiles {
    /// Names the source in a preview.
    pub label: String,
    /// UTF-8 files by `/`-separated path relative to the source root.
    pub files: Vec<SpecExportFile>,
    /// Entries turned away while gathering, each with its reason.
    pub unsupported: Vec<SpecImportUnsupportedFile>,
    /// What gathering has to say of the source as a whole (a missing folder, a limit reached).
    pub warnings: Vec<String>,
    /// Every file and link looked at, turned away or not.
    pub total_files_scanned: u32,
}

impl SpecImportFiles {
    /// A portable export bundle as uploaded. Its files are admitted by the same rules as a
    /// folder's when it is read.
    pub fn portable(files: Vec<SpecExportFile>) -> Self {
        Self {
            label: "portable export bundle".to_owned(),
            total_files_scanned: u32::try_from(files.len()).unwrap_or(u32::MAX),
            files,
            ..Self::default()
        }
    }
}

/// Why `path` cannot name a file of an import, or `None` for a relative `/`-separated path of
/// plain segments that Windows can hold too.
pub fn import_path_problem(path: &str) -> Option<&'static str> {
    if path.is_empty() {
        return Some("the path is empty");
    }
    if path.starts_with('/') {
        return Some("the path is absolute");
    }
    if path.contains('\\') {
        return Some("the path uses a backslash");
    }
    if path.contains(':') {
        return Some("the path holds a colon (a drive letter or stream name)");
    }
    if path.chars().any(char::is_control) {
        return Some("the path holds a control character");
    }
    for segment in path.split('/') {
        match segment {
            "" => return Some("the path has an empty segment"),
            "." | ".." => return Some("the path has a `.` or `..` segment"),
            _ if is_windows_device_name(segment) => return Some("the path uses a reserved Windows device name"),
            _ => {}
        }
    }
    None
}

/// `con`, `prn`, `aux`, `nul`, `com1`-`com9` or `lpt1`-`lpt9`, in any case, with or without an
/// extension: names Windows keeps for devices.
fn is_windows_device_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or_default().trim_end().to_ascii_lowercase();
    match stem.as_bytes() {
        b"con" | b"prn" | b"aux" | b"nul" => true,
        [b'c', b'o', b'm', digit] | [b'l', b'p', b't', digit] => (b'1'..=b'9').contains(digit),
        _ => false,
    }
}

/// Why a file is not imported for its kind, or `None` for Markdown (`.md`), the one kind read.
pub fn unimported_kind(path: &str) -> Option<String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase());
    let kind = match ext.as_deref() {
        Some("md") => return None,
        Some("html" | "htm") => "HTML file",
        Some("js" | "mjs" | "cjs" | "ts") => "script",
        Some("css") => "stylesheet",
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "avif" | "tif" | "tiff") => "image",
        Some("pdf") => "PDF",
        Some("json" | "yaml" | "yml" | "toml" | "csv") => "data file",
        _ => "file type",
    };
    Some(format!("{kind}: not imported, only Markdown (.md) is"))
}

/// One spec read from a source, ready to preview or store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ImportedSpec {
    pub slug: String,
    pub title: String,
    pub status: NativeSpecStatus,
    pub priority: NativeSpecPriority,
    pub objective: String,
    pub body_md: String,
    pub milestones: Vec<SpecMilestoneView>,
    pub criteria: Vec<SpecCriterionInputRow>,
    pub created_at_ms: Option<u64>,
    pub updated_at_ms: Option<u64>,
    pub related_files: Vec<String>,
    pub source_path: String,
    pub warnings: Vec<String>,
}

/// A source read as specs: each spec by slug, and everything said of what was not imported.
#[derive(Debug, Clone, Default)]
pub(super) struct ReadSource {
    pub label: String,
    pub specs: BTreeMap<String, ImportedSpec>,
    pub unsupported: Vec<SpecImportUnsupportedFile>,
    pub warnings: Vec<String>,
    pub total_files_scanned: u32,
}

impl ReadSource {
    /// The specs `slugs` asks for in slug order (all when empty); refused when one is not a
    /// valid slug or not in the source.
    fn select(&self, slugs: &[String]) -> Result<Vec<&ImportedSpec>, BoardError> {
        if slugs.is_empty() {
            return Ok(self.specs.values().collect());
        }
        let mut wanted = Vec::with_capacity(slugs.len());
        for raw in slugs {
            let slug = check_native_spec_slug(raw).map_err(BoardError::Refused)?;
            if !self.specs.contains_key(&slug) {
                return refused(format!("the import source has no spec {slug:?}"));
            }
            wanted.push(slug);
        }
        wanted.sort();
        wanted.dedup();
        Ok(wanted.iter().filter_map(|slug| self.specs.get(slug)).collect())
    }
}

/// A row of a root `registry.md` table: what it says of one spec.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct RegistryRow {
    title: Option<String>,
    status: Option<String>,
    priority: Option<String>,
    updated: Option<String>,
}

/// Reads `source` as specs. Files are admitted by path, kind, size and the source's limits;
/// each spec is `<slug>/SPEC.md` with the other Markdown of its folder, or a root `<slug>.md`.
pub(super) fn read_source(source: &SpecImportFiles) -> ReadSource {
    let mut read = ReadSource {
        label: source.label.clone(),
        unsupported: source.unsupported.clone(),
        warnings: source.warnings.clone(),
        total_files_scanned: source.total_files_scanned,
        ..ReadSource::default()
    };
    let admitted = admit(&source.files, &mut read.unsupported, &mut read.warnings);
    let mut turn_away = |path: &str, reason: String| {
        read.unsupported.push(SpecImportUnsupportedFile { path: path.to_owned(), reason });
    };

    let registry = admitted
        .iter()
        .find(|(path, _)| path.eq_ignore_ascii_case(REGISTRY_MD))
        .map(|(_, text)| parse_registry(text))
        .unwrap_or_default();

    // Spec folders: a first segment holding a `SPEC.md` of its own.
    let mut folders: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    for (path, &text) in &admitted {
        if let Some((folder, name)) = path.split_once('/') {
            if name.eq_ignore_ascii_case(SPEC_MD) {
                folders.insert(folder, (path.as_str(), text));
            }
        }
    }
    let mut related: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    let mut standalone: Vec<(&str, &str)> = Vec::new();
    for (path, &text) in &admitted {
        let path = path.as_str();
        match path.split_once('/') {
            None if path.eq_ignore_ascii_case(REGISTRY_MD) || path.eq_ignore_ascii_case("INDEX.md") => {}
            None => standalone.push((path, text)),
            Some((folder, _)) => match folders.get(folder) {
                Some((spec_path, _)) if *spec_path == path => {}
                Some(_) => related.entry(folder).or_default().push((path, text)),
                None => {
                    turn_away(path, "Markdown outside a spec folder: its top-level folder has no SPEC.md".to_owned())
                }
            },
        }
    }

    for (folder, (spec_path, text)) in folders {
        let files = related.remove(folder).unwrap_or_default();
        if is_blank(text) {
            turn_away(spec_path, EMPTY_SPEC.to_owned());
            for (path, _) in &files {
                turn_away(path, "its folder's SPEC.md is empty".to_owned());
            }
            continue;
        }
        let slug = check_native_spec_slug(folder).and_then(|slug| {
            if slug == folder {
                Ok(slug)
            } else {
                Err("it has surrounding spaces".to_owned())
            }
        });
        match slug {
            Ok(slug) => {
                let spec = parse_spec(&slug, spec_path, text, registry.get(&slug), &files);
                read.specs.insert(slug, spec);
            }
            Err(why) => {
                for path in std::iter::once(spec_path).chain(files.iter().map(|(path, _)| *path)) {
                    turn_away(path, format!("the folder name is not a valid spec slug: {why}"));
                }
            }
        }
    }

    for (path, text) in standalone {
        if is_blank(text) {
            turn_away(path, EMPTY_SPEC.to_owned());
            continue;
        }
        let (frontmatter, body) = split_frontmatter(text);
        let stem = &path[..path.len() - ".md".len()];
        let named =
            if stem.eq_ignore_ascii_case("SPEC") { frontmatter.get("id").map_or("", String::as_str) } else { stem };
        match check_native_spec_slug(named) {
            Ok(slug) if read.specs.contains_key(&slug) => {
                turn_away(path, format!("spec {slug:?} is already read from another file of this source"));
            }
            Ok(slug) if !frontmatter.is_empty() || title_line(body).is_some() => {
                let spec = parse_spec(&slug, path, text, registry.get(&slug), &[]);
                read.specs.insert(slug, spec);
            }
            Ok(_) => turn_away(path, "root Markdown file is not a spec: no frontmatter and no # title".to_owned()),
            Err(why) => turn_away(path, format!("root Markdown file is not a spec: {why}")),
        }
    }

    for slug in registry.keys().filter(|slug| !read.specs.contains_key(*slug)) {
        read.warnings.push(format!("registry.md lists {slug:?}, but the source has no {slug}/SPEC.md"));
    }
    read.unsupported.sort_by(|a, b| a.path.cmp(&b.path));
    read
}

/// The files of `files` that may be read, by path; each other one is added to `unsupported` with
/// its reason. Limits that stop admission are said once in `warnings`.
fn admit<'a>(
    files: &'a [SpecExportFile],
    unsupported: &mut Vec<SpecImportUnsupportedFile>,
    warnings: &mut Vec<String>,
) -> BTreeMap<String, &'a str> {
    let mut admitted = BTreeMap::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut total = 0usize;
    let mut warn_once = |warning: String| {
        if !warnings.contains(&warning) {
            warnings.push(warning);
        }
    };
    for (index, file) in files.iter().enumerate() {
        let reason = if index >= MAX_IMPORT_FILES {
            warn_once(format!("the source holds more than {MAX_IMPORT_FILES} files: the rest are not imported"));
            Some(format!("beyond the {MAX_IMPORT_FILES}-file import limit"))
        } else if let Some(problem) = import_path_problem(&file.path) {
            Some(problem.to_owned())
        } else if let Some(kind) = unimported_kind(&file.path) {
            Some(kind)
        } else if !seen.insert(file.path.to_lowercase()) {
            Some("another file has the same path apart from letter case".to_owned())
        } else if file.content.len() > MAX_IMPORT_FILE_BYTES {
            Some(format!("larger than the {} KiB file limit", MAX_IMPORT_FILE_BYTES / 1024))
        } else if file.content.contains('\0') {
            Some("Markdown file contains binary NUL bytes".to_owned())
        } else if total + file.content.len() > MAX_IMPORT_TOTAL_BYTES {
            let limit = MAX_IMPORT_TOTAL_BYTES / (1024 * 1024);
            warn_once(format!("the source holds more than {limit} MiB: the rest is not imported"));
            Some(format!("beyond the {limit} MiB total import limit"))
        } else {
            None
        };
        match reason {
            Some(reason) => unsupported.push(SpecImportUnsupportedFile { path: file.path.clone(), reason }),
            None => {
                total += file.content.len();
                admitted.insert(file.path.clone(), file.content.as_str());
            }
        }
    }
    admitted
}

/// Whether `text` holds nothing but white space (a byte-order mark too).
fn is_blank(text: &str) -> bool {
    text.trim_start_matches('\u{feff}').trim().is_empty()
}

/// The rows of the first table in `registry.md` that has an id column (`id`, `slug` or `spec`),
/// by valid slug.
fn parse_registry(text: &str) -> HashMap<String, RegistryRow> {
    let mut columns: Option<HashMap<&'static str, usize>> = None;
    let mut rows = HashMap::new();
    for line in text.lines() {
        let Some(cells) = table_cells(line) else {
            if columns.is_some() {
                break;
            }
            continue;
        };
        let Some(columns) = &columns else {
            let mut found = HashMap::new();
            for (index, cell) in cells.iter().enumerate() {
                let key = match cell.to_ascii_lowercase().as_str() {
                    "id" | "slug" | "spec" | "spec id" => "id",
                    "title" | "name" => "title",
                    "status" => "status",
                    "priority" => "priority",
                    "updated" => "updated",
                    _ => continue,
                };
                found.entry(key).or_insert(index);
            }
            if found.contains_key("id") {
                columns = Some(found);
            }
            continue;
        };
        if cells.iter().all(|cell| !cell.is_empty() && cell.chars().all(|ch| matches!(ch, '-' | ':' | ' '))) {
            continue;
        }
        let cell = |key: &str| {
            columns.get(key).and_then(|&index| cells.get(index)).map(|text| text.trim()).filter(|text| !text.is_empty())
        };
        let Some(Ok(slug)) = cell("id").map(check_native_spec_slug) else { continue };
        let row = RegistryRow {
            title: cell("title").map(str::to_owned),
            status: cell("status").map(str::to_owned),
            priority: cell("priority").map(str::to_owned),
            updated: cell("updated").map(str::to_owned),
        };
        rows.entry(slug).or_insert(row);
    }
    rows
}

/// The cells of a Markdown table row, or `None` for a line that is not one.
fn table_cells(line: &str) -> Option<Vec<&str>> {
    let inner = line.trim().strip_prefix('|')?;
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    Some(inner.split('|').map(str::trim).collect())
}

/// Whether each line, read in order, is inside a fenced code block (fence lines included), as
/// CommonMark reads fences: three or more backticks or tildes open one (backticks with no
/// backtick after them), and only a run of the same character at least as long, with nothing
/// after it and indented at most three more than the opening fence, closes it. A fence indented
/// four or more sits in a list item, so a line indented less ends that item and its code.
#[derive(Default)]
pub(super) struct Fences(Option<Fence>);

/// An open fence: its character, its length and its indent.
#[derive(Clone, Copy)]
struct Fence {
    ch: char,
    len: usize,
    indent: usize,
}

impl Fences {
    pub(super) fn in_code(&mut self, line: &str) -> bool {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let run = trimmed.chars().next().filter(|ch| matches!(ch, '`' | '~')).and_then(|ch| {
            let rest = trimmed.trim_start_matches(ch);
            let len = trimmed.len() - rest.len();
            (len >= 3).then_some((ch, len, rest))
        });
        if let Some(open) = self.0 {
            let closes = run.is_some_and(|(ch, len, rest)| {
                ch == open.ch && len >= open.len && rest.trim().is_empty() && indent <= open.indent + 3
            });
            if closes {
                self.0 = None;
                return true;
            }
            if open.indent < 4 || trimmed.is_empty() || indent >= open.indent {
                return true;
            }
            // Out of the list item: this line is read afresh.
            self.0 = None;
        }
        match run {
            Some((ch, len, info)) if ch == '~' || !info.contains('`') => {
                self.0 = Some(Fence { ch, len, indent });
                true
            }
            _ => false,
        }
    }

    /// The line that closes the block still open, if any.
    fn closer(&self) -> Option<String> {
        self.0.map(|open| format!("{}{}", " ".repeat(open.indent), open.ch.to_string().repeat(open.len)))
    }
}

/// `markdown` with a fence still open at its end closed, so nothing after it reads as code.
pub(super) fn close_open_fence(markdown: &mut String) {
    let mut fences = Fences::default();
    for line in markdown.lines() {
        fences.in_code(line);
    }
    if let Some(closer) = fences.closer() {
        markdown.push('\n');
        markdown.push_str(&closer);
    }
}

/// An ATX heading line: `#` to `######` after at most three spaces, then a space, a tab or the
/// end of the line. Whether it is in code is for the caller to tell.
struct Heading<'a> {
    indent: usize,
    level: usize,
    /// What follows the `#`s, its leading space included.
    text: &'a str,
}

fn atx_heading(line: &str) -> Option<Heading<'_>> {
    let rest = line.trim_start_matches(' ');
    let indent = line.len() - rest.len();
    let text = rest.trim_start_matches('#');
    let level = rest.len() - text.len();
    let heading = indent <= 3 && (1..=6).contains(&level) && (text.is_empty() || text.starts_with([' ', '\t']));
    heading.then_some(Heading { indent, level, text })
}

/// A heading's text as compared: without a leading `3.` number, closing `#`s and a trailing
/// colon, in lowercase.
fn heading_name(text: &str) -> String {
    let heading = text.trim();
    let unnumbered = heading
        .trim_start_matches(|ch: char| ch.is_ascii_digit())
        .strip_prefix(['.', ')'])
        .filter(|rest| rest.starts_with(' ') && heading.starts_with(|ch: char| ch.is_ascii_digit()))
        .unwrap_or(heading);
    unnumbered.trim().trim_end_matches('#').trim().trim_end_matches(':').trim().to_lowercase()
}

/// `markdown` with each ATX heading outside code `by` levels lower (negative: higher), kept
/// within `#` to `######`; every other line as it is.
fn shift_headings(markdown: &str, by: isize) -> String {
    let mut fences = Fences::default();
    let mut out: Vec<String> = Vec::new();
    for line in markdown.lines() {
        let heading = if fences.in_code(line) { None } else { atx_heading(line) };
        match heading {
            Some(Heading { indent, level, text }) => {
                let level = level.saturating_add_signed(by).clamp(1, 6);
                out.push(format!("{}{}{text}", " ".repeat(indent), "#".repeat(level)));
            }
            None => out.push(line.to_owned()),
        }
    }
    out.join("\n")
}

/// `text` without the blank lines at its start and the white space at its end; the indent of
/// its first line kept, so an indented line never becomes a heading.
fn trim_blank_lines(text: &str) -> &str {
    let mut rest = text;
    while let Some((first, after)) = rest.split_once('\n') {
        if !first.trim().is_empty() {
            break;
        }
        rest = after;
    }
    if rest.trim().is_empty() {
        ""
    } else {
        rest.trim_end()
    }
}

/// `markdown` without its `Linked Tasks` and `Linked Memory` sections, each at any heading level
/// and up to the next heading of its level or higher, outside code and HTML comments; and the
/// headings left out. A leading UTF-8 BOM is stripped first so a heading on line 1 is always
/// recognized, and inline HTML comments on a heading line (e.g. `## Linked Tasks <!-- auto -->`)
/// never bypass matching.
fn without_private_sections(markdown: &str) -> (String, Vec<String>) {
    let markdown = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let mut fences = Fences::default();
    let mut comments = HtmlComments::default();
    let mut kept: Vec<&str> = Vec::new();
    let mut left_out = Vec::new();
    let mut skipping: Option<usize> = None;
    for line in markdown.lines() {
        let code = fences.in_code(line);
        let heading = if code {
            None
        } else {
            let was_in_comment = comments.is_open();
            let (visible, _) = comments.strip_line(line);
            if was_in_comment {
                None
            } else {
                atx_heading(&visible).map(|h| (h.level, heading_name(h.text)))
            }
        };
        if let Some((level, name)) = heading {
            if skipping.is_some_and(|skip_level| level <= skip_level) {
                skipping = None;
            }
            if skipping.is_none() && matches!(name.as_str(), "linked tasks" | "linked memory") {
                skipping = Some(level);
                left_out.push(line.trim().to_owned());
            }
        }
        if skipping.is_none() {
            kept.push(line);
        }
    }
    (kept.join("\n"), left_out)
}

/// The warning for a private section left out of the spec, or of its related file `in_file`.
fn private_section_warning(heading: &str, in_file: Option<&str>) -> String {
    let place = in_file.map(|path| format!(" in {path}")).unwrap_or_default();
    format!("its {heading:?} section{place} is not imported: Board tasks and CF4 Memory stay private to their project")
}

/// Whether `path` may name a related file of a spec's folder: a Markdown file other than its
/// `SPEC.md`, by a path an import admits.
fn is_related_path(path: &str) -> bool {
    import_path_problem(path).is_none() && unimported_kind(path).is_none() && !path.eq_ignore_ascii_case(SPEC_MD)
}

/// A spec's body as its `SPEC.md` carries it, and the related Markdown an import appended to it
/// under `## Related Markdown`: each file by its path in the spec's folder, its headings raised
/// back. `None` when the body does not end in such a section of well-formed, distinct files.
pub(super) fn split_related_markdown(body_md: &str) -> Option<(&str, Vec<(&str, String)>)> {
    // The last heading of level 1 or 2 outside code opens the section.
    let mut fences = Fences::default();
    let mut section_at = None;
    let mut at = 0;
    for line in body_md.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if !fences.in_code(bare) && atx_heading(bare).is_some_and(|heading| heading.level <= 2) {
            section_at = Some(at);
        }
        at += line.len();
    }
    if fences.closer().is_some() {
        return None;
    }
    let (primary, section) = body_md.split_at(section_at?);
    let mut lines = section.lines();
    if lines.next()? != RELATED_HEADING {
        return None;
    }
    let mut files: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut seen = HashSet::new();
    let mut fences = Fences::default();
    for line in lines {
        let heading = if fences.in_code(line) { None } else { atx_heading(line) };
        match heading {
            Some(heading) if heading.level == 3 => {
                let path = line
                    .strip_prefix("### ")
                    .filter(|path| is_related_path(path) && seen.insert(path.to_lowercase()))?;
                files.push((path, Vec::new()));
            }
            _ => match files.last_mut() {
                Some((_, text)) => text.push(line),
                None if line.trim().is_empty() => {}
                None => return None,
            },
        }
    }
    if files.is_empty() {
        return None;
    }
    let files = files.into_iter().map(|(path, text)| (path, shift_headings(trim_blank_lines(&text.join("\n")), -3)));
    Some((primary.trim_end(), files.collect()))
}

/// YAML frontmatter as lowercase `key: value` pairs (values unquoted), and the text after it.
fn split_frontmatter(text: &str) -> (HashMap<String, String>, &str) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut pairs = HashMap::new();
    let Some(rest) = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) else {
        return (pairs, text);
    };
    let mut start = 0;
    for line in rest.split_inclusive('\n') {
        let end = start + line.len();
        if matches!(line.trim_end(), "---" | "...") {
            for entry in rest[..start].lines() {
                if entry.starts_with([' ', '\t', '#', '-']) {
                    continue;
                }
                if let Some((key, value)) = entry.split_once(':') {
                    pairs.entry(key.trim().to_ascii_lowercase()).or_insert_with(|| unquote(value));
                }
            }
            return (pairs, &rest[end..]);
        }
        start = end;
    }
    (HashMap::new(), text)
}

/// A frontmatter value without its quotes: `"…"` with Rust or JSON escapes (as an export writes
/// it), or `'…'` with `''` for a quote.
fn unquote(value: &str) -> String {
    let value = value.trim();
    if let Some(inner) = value.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')) {
        return unescape(inner);
    }
    if let Some(inner) = value.strip_prefix('\'').and_then(|rest| rest.strip_suffix('\'')) {
        return inner.replace("''", "'");
    }
    value.to_owned()
}

fn unescape(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut rest = inner;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let escaped = &rest[at + 1..];
        let Some(code) = escaped.chars().next() else {
            out.push('\\');
            return out;
        };
        rest = &escaped[code.len_utf8()..];
        match code {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '0' => out.push('\0'),
            'u' => {
                // `\u{…}` as Rust writes it, or `\uXXXX` as JSON does.
                let hex = match rest.strip_prefix('{') {
                    Some(braced) => braced.split_once('}'),
                    None => rest.get(..4).zip(rest.get(4..)),
                };
                let decoded = hex
                    .filter(|(hex, _)| !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()))
                    .and_then(|(hex, after)| Some((char::from_u32(u32::from_str_radix(hex, 16).ok()?)?, after)));
                match decoded {
                    Some((ch, after)) => {
                        out.push(ch);
                        rest = after;
                    }
                    None => out.push_str("\\u"),
                }
            }
            other => out.push(other),
        }
    }
    out.push_str(rest);
    out
}

/// A `## ` section of a spec's body: its heading line, if any (none for what precedes the first),
/// its lines, whether the heading itself left an HTML comment open across the newline, and any
/// HTML comment fragments stripped from the heading line (kept body-only).
struct Section<'a> {
    heading: Option<&'a str>,
    lines: Vec<&'a str>,
    starts_in_comment: bool,
    heading_comments: Vec<String>,
}

impl Section<'_> {
    /// The heading as compared (see [`heading_name`]), with any inline HTML comments stripped.
    fn name(&self) -> String {
        let raw = self.heading.and_then(|line| line.strip_prefix("##")).unwrap_or_default();
        let (visible, _) = HtmlComments::default().strip_line(raw);
        heading_name(&visible)
    }

    /// Whether this is an `## Acceptance Criteria` section, a note in parentheses after it allowed.
    fn holds_criteria(name: &str) -> bool {
        name == "acceptance criteria" || name.starts_with("acceptance criteria (")
    }

    /// The section as written, its heading first; blank lines at either end left out.
    fn text(&self) -> String {
        let lines = self.lines.join("\n");
        match self.heading {
            Some(heading) => format!("{heading}\n{lines}").trim().to_owned(),
            None => lines.trim().to_owned(),
        }
    }
}

/// Tracks single-line and multi-line HTML comments (`<!-- ... -->`) outside code fences so
/// commented-out headings, sections, and inline notes never become acceptance criteria or titles.
#[derive(Default)]
struct HtmlComments(bool);

impl HtmlComments {
    /// Returns `(visible_without_comments, comment_fragments)` for `line` and updates open state.
    fn strip_line(&mut self, line: &str) -> (String, Vec<String>) {
        let mut visible = String::with_capacity(line.len());
        let mut comments = Vec::new();
        let mut rest = line;
        while !rest.is_empty() {
            if self.0 {
                if let Some(end) = rest.find("-->") {
                    let close = end + 3;
                    comments.push(rest[..close].to_owned());
                    rest = &rest[close..];
                    self.0 = false;
                } else {
                    comments.push(rest.to_owned());
                    break;
                }
            } else if let Some(start) = rest.find("<!--") {
                visible.push_str(&rest[..start]);
                let after_open = &rest[start + 4..];
                if let Some(end) = after_open.find("-->") {
                    let close = start + 4 + end + 3;
                    comments.push(rest[start..close].to_owned());
                    rest = &rest[close..];
                } else {
                    comments.push(rest[start..].to_owned());
                    self.0 = true;
                    break;
                }
            } else {
                visible.push_str(rest);
                break;
            }
        }
        (visible, comments)
    }

    fn is_open(&self) -> bool {
        self.0
    }
}

/// `body` cut at each `## ` heading outside code and HTML comments, skipping `title_line` (`# Title`).
fn sections<'a>(body: &'a str, title_line: Option<usize>) -> Vec<Section<'a>> {
    let mut out =
        vec![Section { heading: None, lines: Vec::new(), starts_in_comment: false, heading_comments: Vec::new() }];
    let mut fences = Fences::default();
    let mut comments = HtmlComments::default();
    for (index, line) in body.lines().enumerate() {
        let code = fences.in_code(line);
        let was_in_comment = comments.is_open();
        let (visible, extracted) = if code {
            (None, Vec::new())
        } else {
            let (v, c) = comments.strip_line(line);
            (Some(v), c)
        };
        if Some(index) == title_line {
            continue;
        }
        let heading = !code
            && !was_in_comment
            && visible.as_deref().is_some_and(|v| v.starts_with("## ") || v.trim_end() == "##");
        if heading {
            out.push(Section {
                heading: Some(line.trim_end()),
                lines: Vec::new(),
                starts_in_comment: comments.is_open(),
                heading_comments: extracted,
            });
        } else if let Some(section) = out.last_mut() {
            section.lines.push(line);
        }
    }
    out
}

/// The line index of the first `# Heading` before any `## ` section, outside code and HTML comments.
fn title_line(body: &str) -> Option<usize> {
    let mut fences = Fences::default();
    let mut comments = HtmlComments::default();
    for (index, line) in body.lines().enumerate() {
        if fences.in_code(line) {
            continue;
        }
        let was_in_comment = comments.is_open();
        let (visible, _) = comments.strip_line(line);
        if was_in_comment {
            continue;
        }
        if visible.starts_with("## ") {
            return None;
        }
        if visible.starts_with("# ") && !visible[2..].trim().is_empty() {
            return Some(index);
        }
    }
    None
}

/// Reads one spec: `text` is its file at `source_path`, and `related` the other Markdown of its
/// folder by path.
fn parse_spec(
    slug: &str,
    source_path: &str,
    text: &str,
    registry: Option<&RegistryRow>,
    related: &[(&str, &str)],
) -> ImportedSpec {
    let text = text.replace("\r\n", "\n");
    let (frontmatter, body) = split_frontmatter(&text);
    let mut warnings = Vec::new();
    let field = |key: &str| frontmatter.get(key).map(String::as_str).filter(|value| !value.is_empty());

    if let Some(id) = field("id").filter(|id| *id != slug) {
        warnings.push(format!("its frontmatter id {id:?} differs from its file name: imported as {slug:?}"));
    }
    let (body, private) = without_private_sections(body);
    warnings.extend(private.iter().map(|heading| private_section_warning(heading, None)));
    let body = body.as_str();
    let heading_at = title_line(body);
    let mut title_comments: Vec<String> = Vec::new();
    let mut clean_title = |raw: &str| -> Option<String> {
        let mut comments = HtmlComments::default();
        let mut visible_parts = Vec::new();
        for line in raw.lines() {
            let (visible, extracted) = comments.strip_line(line);
            title_comments.extend(extracted);
            if !visible.trim().is_empty() {
                visible_parts.push(visible.trim().to_owned());
            }
        }
        let cleaned = visible_parts.join(" ");
        (!cleaned.is_empty()).then_some(cleaned)
    };
    let title = field("title")
        .and_then(&mut clean_title)
        .or_else(|| {
            heading_at
                .and_then(|at| body.lines().nth(at))
                .map(|line| line.strip_prefix("# ").unwrap_or(line).trim())
                .and_then(&mut clean_title)
        })
        .or_else(|| registry.and_then(|row| row.title.as_deref()).and_then(&mut clean_title))
        .unwrap_or_else(|| slug.to_owned());
    let status_word = field("status").map(str::to_owned).or_else(|| registry.and_then(|row| row.status.clone()));
    let status = match status_word.as_deref().map(str::to_ascii_lowercase).as_deref() {
        None | Some("active" | "in-progress" | "in_progress") => NativeSpecStatus::Active,
        Some("paused") => NativeSpecStatus::Paused,
        Some("completed" | "done") => NativeSpecStatus::Completed,
        Some("archived") => NativeSpecStatus::Archived,
        Some(other) => {
            warnings.push(format!("status {other:?} is not known: imported as active"));
            NativeSpecStatus::Active
        }
    };
    let mut time = |key: &str, value: Option<&str>| {
        let value = value?;
        let at_ms = utc_ms(value);
        if at_ms.is_none() {
            warnings.push(format!("{key} {value:?} is not a date or an RFC 3339 time: left out"));
        }
        at_ms
    };
    let created_at_ms = time("created", field("created"));
    let updated_at_ms = time("updated", field("updated"))
        .or_else(|| time("registry.md's Updated", registry.and_then(|row| row.updated.as_deref())));
    let priority_word = field("priority").map(str::to_owned).or_else(|| registry.and_then(|row| row.priority.clone()));
    let priority = match priority_word.as_deref().map(str::to_ascii_lowercase).as_deref() {
        Some("high") => NativeSpecPriority::High,
        None | Some("medium") => NativeSpecPriority::Medium,
        Some("low") => NativeSpecPriority::Low,
        Some("critical") => {
            warnings.push("priority \"critical\" is imported as high, the highest a spec has".to_owned());
            NativeSpecPriority::High
        }
        Some(other) => {
            warnings.push(format!("priority {other:?} is not known: imported as medium"));
            NativeSpecPriority::Medium
        }
    };

    let mut objective = None;
    let mut listed_milestones: Vec<SpecMilestoneView> = Vec::new();
    let mut phase_milestones: Vec<SpecMilestoneView> = Vec::new();
    let mut criteria = Criteria::default();
    let mut body_parts: Vec<String> = Vec::new();
    if !title_comments.is_empty() {
        body_parts.push(title_comments.join("\n"));
    }
    for section in sections(body, heading_at) {
        let name = section.name();
        match name.as_str() {
            "objective" | "objectives" | "overview" if objective.is_none() => {
                if !section.heading_comments.is_empty() {
                    body_parts.push(section.heading_comments.join("\n"));
                }
                let (first, rest) = first_paragraph(&section.lines, section.starts_in_comment);
                objective = Some(first);
                body_parts.push(rest);
            }
            "milestones" => match listed(&section.lines) {
                Some(milestones) => listed_milestones.extend(milestones),
                None => body_parts.push(section.text()),
            },
            name if Section::holds_criteria(name) => {
                criteria.notes.extend(section.heading_comments);
                criteria.read(&section.lines, section.starts_in_comment);
            }
            _ => {
                for milestone in phases(&section) {
                    if !phase_milestones.iter().any(|known| known.id == milestone.id) {
                        phase_milestones.push(milestone);
                    }
                }
                body_parts.push(section.text());
            }
        }
    }
    if !criteria.notes.is_empty() {
        body_parts.push(format!("## Acceptance Criteria Notes\n\n{}", trim_blank_lines(&criteria.notes.join("\n"))));
    }
    let mut body_md = body_parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n");
    if !related.is_empty() {
        close_open_fence(&mut body_md);
        let folder = format!("{slug}/");
        let _ = write!(body_md, "{}{RELATED_HEADING}", if body_md.is_empty() { "" } else { "\n\n" });
        for (path, text) in related {
            let name = path.strip_prefix(&folder).unwrap_or(path);
            let (text, private) = without_private_sections(&text.replace("\r\n", "\n"));
            warnings.extend(private.iter().map(|heading| private_section_warning(heading, Some(name))));
            let mut text = shift_headings(&text, 3);
            close_open_fence(&mut text);
            let _ = write!(body_md, "\n\n### {name}\n\n{}", trim_blank_lines(&text));
        }
    }
    if criteria.checked > 0 {
        let checked = match criteria.checked {
            1 => "1 acceptance criterion was".to_owned(),
            many => format!("{many} acceptance criteria were"),
        };
        warnings.push(format!("{checked} {CHECKED_NOTE}"));
    }
    warnings.extend(criteria.warnings);
    if criteria.rows.is_empty() {
        warnings.push("no acceptance criteria were found: it is imported without criteria".to_owned());
    }

    ImportedSpec {
        slug: slug.to_owned(),
        title,
        status,
        priority,
        objective: objective.unwrap_or_default(),
        body_md,
        milestones: if listed_milestones.is_empty() { phase_milestones } else { listed_milestones },
        criteria: criteria.rows,
        created_at_ms,
        updated_at_ms,
        related_files: related.iter().map(|(path, _)| (*path).to_owned()).collect(),
        source_path: source_path.to_owned(),
        warnings,
    }
}

/// The first visible paragraph of `lines` (HTML comments moved to the body so they never leak into
/// a `--blind` objective), and what follows it, each trimmed.
fn first_paragraph(lines: &[&str], starts_in_comment: bool) -> (String, String) {
    let mut fences = Fences::default();
    let mut comments = HtmlComments(starts_in_comment);
    let mut obj_lines: Vec<String> = Vec::new();
    let mut rest_lines: Vec<String> = Vec::new();
    let mut started = false;
    let mut done = false;
    for line in lines {
        if done {
            rest_lines.push((*line).to_owned());
            continue;
        }
        let code = fences.in_code(line);
        if code {
            if started {
                done = true;
            }
            rest_lines.push((*line).to_owned());
            continue;
        }
        let was_in_comment = comments.is_open();
        let (visible, extracted) = comments.strip_line(line);
        if was_in_comment {
            rest_lines.push((*line).to_owned());
            continue;
        }
        if !extracted.is_empty() {
            rest_lines.extend(extracted);
        }
        if visible.trim().is_empty() {
            if started {
                done = true;
            }
        } else {
            started = true;
            obj_lines.push(visible.trim().to_owned());
        }
    }
    (obj_lines.join("\n").trim().to_owned(), trim_blank_lines(&rest_lines.join("\n")).to_owned())
}

/// The milestones of a portable `## Milestones` list, or `None` when a line is not one.
fn listed(lines: &[&str]) -> Option<Vec<SpecMilestoneView>> {
    lines.iter().filter(|line| !line.trim().is_empty()).map(|line| milestone_item(line)).collect()
}

/// `- **Title** (id) [status]: summary`, status and summary optional.
fn milestone_item(line: &str) -> Option<SpecMilestoneView> {
    let rest = line.trim().strip_prefix("- **")?;
    let (title, rest) = rest.split_once("** (")?;
    let (id, rest) = rest.split_once(')')?;
    let (status, rest) = match rest.strip_prefix(" [") {
        Some(bracketed) => bracketed.split_once(']')?,
        None => ("", rest),
    };
    let summary = match rest.strip_prefix(':') {
        Some(summary) => Some(summary.trim().to_owned()).filter(|summary| !summary.is_empty()),
        None if rest.trim().is_empty() => None,
        None => return None,
    };
    Some(SpecMilestoneView {
        id: id.trim().to_owned(),
        title: title.trim().to_owned(),
        status: status.trim().to_owned(),
        summary,
    })
}

/// The Specmint phases a section names: its own `## Phase N…` heading and each `### Phase N…`
/// heading in it, outside code.
fn phases(section: &Section<'_>) -> Vec<SpecMilestoneView> {
    let own = section.heading.and_then(|line| line.strip_prefix("## ")).and_then(phase);
    let mut fences = Fences::default();
    let nested = section.lines.iter().filter(|line| !fences.in_code(line)).filter_map(|line| line.strip_prefix("### "));
    own.into_iter().chain(nested.filter_map(phase)).collect()
}

/// `Phase N: Title [status] *(note)*` as milestone `phase-n`, the status (also in backticks) and
/// the trailing italic note optional. `N` is a number, a letter after it allowed (`1B`).
fn phase(heading: &str) -> Option<SpecMilestoneView> {
    let heading = heading.trim();
    let after = heading.get(..5).filter(|word| word.eq_ignore_ascii_case("phase")).map(|_| &heading[5..])?;
    let after = after.strip_prefix(' ')?.trim_start();
    let number_len = after.find(|ch: char| !ch.is_ascii_alphanumeric()).unwrap_or(after.len());
    let number = &after[..number_len];
    if !number.starts_with(|ch: char| ch.is_ascii_digit()) {
        return None;
    }
    let rest = after[number_len..].trim_start_matches([':', '-', '.', ' ', '—', '–']);
    let (rest, note) = match rest.trim_end().strip_suffix(")*").and_then(|rest| rest.rsplit_once("*(")) {
        Some((rest, note)) => (rest, Some(note.trim().to_owned()).filter(|note| !note.is_empty())),
        None => (rest, None),
    };
    let (title, status) = match rest.trim_end().trim_end_matches('`').strip_suffix(']').and_then(|r| r.rsplit_once('['))
    {
        Some((title, status)) => (title.trim_end().trim_end_matches('`'), status.trim()),
        None => (rest, ""),
    };
    let title = title.trim();
    Some(SpecMilestoneView {
        id: format!("phase-{}", number.to_ascii_lowercase()),
        title: if title.is_empty() { heading.to_owned() } else { title.to_owned() },
        status: status.to_owned(),
        summary: note,
    })
}

/// The criteria of `## Acceptance Criteria` sections as read so far.
#[derive(Default)]
struct Criteria {
    rows: Vec<SpecCriterionInputRow>,
    seqs: HashSet<u32>,
    checked: usize,
    notes: Vec<String>,
    warnings: Vec<String>,
}

impl Criteria {
    /// Each unindented checkbox line, and each unindented list item, is a criterion; a plain
    /// indented prose line under one continues its text. Fenced code blocks, HTML comments
    /// (inline or multi-line, including ones opened on the section heading), and indented
    /// subordinate bullets/notes always stay in `notes` (body-only, never exposed as criteria to
    /// `--blind` tasks).
    fn read(&mut self, lines: &[&str], starts_in_comment: bool) {
        let mut fences = Fences::default();
        let mut comments = HtmlComments(starts_in_comment);
        let mut continues = false;
        for line in lines {
            let code = fences.in_code(line);
            if code {
                continues = false;
                self.notes.push((*line).to_owned());
                continue;
            }
            let was_in_comment = comments.is_open();
            let (visible, extracted) = comments.strip_line(line);
            if was_in_comment {
                continues = false;
                self.notes.push((*line).to_owned());
                continue;
            }
            if !extracted.is_empty() && visible.trim().is_empty() {
                continues = false;
                self.notes.push((*line).to_owned());
                continue;
            }
            if !extracted.is_empty() {
                self.notes.extend(extracted);
            }
            let opened_unclosed = comments.is_open();
            if let Some((checked, text)) = checkbox(&visible).or_else(|| list_item(&visible).map(|text| (false, text)))
            {
                continues = self.add(checked, text) && !opened_unclosed;
            } else if visible.trim().is_empty() {
                continues = false;
                if !self.notes.is_empty() {
                    self.notes.push(String::new());
                }
            } else if continues && visible.starts_with([' ', '\t']) {
                let trimmed = visible.trim_start();
                let is_subordinate =
                    checkbox(trimmed).is_some() || list_item(trimmed).is_some() || trimmed.starts_with(['>', '#']);
                if is_subordinate {
                    continues = false;
                    self.notes.push((*line).to_owned());
                } else if let Some(last) = self.rows.last_mut() {
                    last.text.push(' ');
                    last.text.push_str(trimmed.trim_end());
                    if opened_unclosed {
                        continues = false;
                    }
                }
            } else {
                continues = false;
                self.notes.push((*line).to_owned());
            }
        }
    }

    /// Adds one criterion; `false` when its text is empty and it is left out.
    fn add(&mut self, checked: bool, text: &str) -> bool {
        let (number, text) = numbered(text);
        let text = text
            .trim()
            .trim_end_matches("*(accepted before; needs recheck)*")
            .trim_end_matches("*(needs recheck)*")
            .trim()
            .to_owned();
        if text.is_empty() {
            self.warnings.push("an empty acceptance criterion is not imported".to_owned());
            return false;
        }
        let seq = number.filter(|&seq| seq > 0 && self.seqs.insert(seq));
        if let (Some(number), None) = (number, seq) {
            self.warnings.push(format!("criterion ({number}) is renumbered: its number is zero or already taken"));
        }
        self.checked += usize::from(checked);
        self.rows.push(SpecCriterionInputRow { seq, text });
        true
    }
}

/// Unindented `- [ ] text` or `- [x] text` (`*` or `+` for `-` too): whether checked, and the text.
fn checkbox(line: &str) -> Option<(bool, &str)> {
    let rest = line.strip_prefix(['-', '*', '+'])?.strip_prefix(' ')?;
    let checked = match rest.get(..3)? {
        "[ ]" => false,
        "[x]" | "[X]" => true,
        _ => return None,
    };
    let text = &rest[3..];
    (text.is_empty() || text.starts_with(' ')).then_some((checked, text))
}

/// The text of an unindented `- `, `* `, `+ ` or `1. ` list item.
fn list_item(line: &str) -> Option<&str> {
    if let Some(text) = line.strip_prefix(['-', '*', '+']).and_then(|rest| rest.strip_prefix(' ')) {
        return Some(text);
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let rest = line[digits..].strip_prefix(['.', ')'])?.strip_prefix(' ');
    rest.filter(|_| digits > 0)
}

/// A criterion's `(N)` number as an export writes it, and the text after it.
fn numbered(text: &str) -> (Option<u32>, &str) {
    if let Some((digits, rest)) = text.trim_start().strip_prefix('(').and_then(|rest| rest.split_once(')')) {
        let number = digits.bytes().all(|b| b.is_ascii_digit()).then(|| digits.parse().ok()).flatten();
        if let Some(number) = number.filter(|_| rest.is_empty() || rest.starts_with(' ')) {
            return (Some(number), rest);
        }
    }
    (None, text)
}

/// `spec` as a preview row.
fn preview_item(
    spec: &ImportedSpec,
    already_exists: bool,
    collision: SpecImportCollisionPolicy,
) -> SpecImportItemPreview {
    SpecImportItemPreview {
        slug: spec.slug.clone(),
        title: spec.title.clone(),
        status: spec.status,
        priority: spec.priority,
        objective: spec.objective.clone(),
        criteria_count: u32::try_from(spec.criteria.len()).unwrap_or(u32::MAX),
        milestones_count: u32::try_from(spec.milestones.len()).unwrap_or(u32::MAX),
        related_files: spec.related_files.clone(),
        source_path: spec.source_path.clone(),
        already_exists,
        will_import: !already_exists || collision == SpecImportCollisionPolicy::OverwriteExisting,
        warnings: spec.warnings.clone(),
    }
}

impl Board {
    /// The live project and caller of an import: the person, the Chief or a Lead, never from a
    /// `--blind` task. Applying refuses an archived project and asks of a Lead what writing a
    /// spec does.
    fn begin_spec_import(
        &self,
        caller: &Caller,
        project: &Project,
        applying: bool,
    ) -> Result<(Project, Caller), BoardError> {
        if self.blind_caller_task(caller)?.is_some() {
            return Err(BoardError::NotAllowed(BLIND_SPEC_DENIED.to_owned()));
        }
        require_spec_importer(caller)?;
        if applying {
            self.begin_spec_write(caller, project)
        } else {
            self.begin_spec_read(caller, project)
        }
    }

    /// Reads the source `load` gathers for the live project, once the caller may import.
    fn read_import_source(
        &self,
        caller: &Caller,
        project: &Project,
        applying: bool,
        load: impl FnOnce(&Project) -> Result<SpecImportFiles, BoardError>,
    ) -> Result<ReadSource, BoardError> {
        let (live_project, _) = self.ledger.read_snapshot(|| self.begin_spec_import(caller, project, applying))?;
        Ok(read_source(&load(&live_project)?))
    }

    /// Previews importing the specs `slugs` names (all when empty) from the source `load`
    /// gathers: what each would become, whether it exists here already and would be imported
    /// under `collision`, and every file that is not imported. Writes nothing.
    pub fn native_spec_import_preview(
        &self,
        caller: &Caller,
        project: &Project,
        load: impl FnOnce(&Project) -> Result<SpecImportFiles, BoardError>,
        collision: SpecImportCollisionPolicy,
        slugs: &[String],
    ) -> Result<SpecImportPreview, BoardError> {
        let read = self.read_import_source(caller, project, false, load)?;
        let selected = read.select(slugs)?;
        self.ledger.read_snapshot(|| {
            let (live_project, live_caller) = self.begin_spec_import(caller, project, false)?;
            // A Lead creates a spec only while it holds exactly one open feature, as apply asks.
            let creation_refused = match self.lead_feature_for_new_spec(&live_caller, &live_project) {
                Ok(_) => None,
                Err(BoardError::NotAllowed(why)) => Some(why),
                Err(other) => return Err(other),
            };
            let mut specs = Vec::with_capacity(selected.len());
            for spec in &selected {
                let existing = self.ledger.spec_get_by_slug(live_project.id, &spec.slug)?;
                let mut item = preview_item(spec, existing.is_some(), collision);
                match existing {
                    None => {
                        if let Some(why) = &creation_refused {
                            item.will_import = false;
                            item.warnings.push(format!("creating this new spec will be refused on apply: {why}"));
                        }
                    }
                    Some(existing) => {
                        if collision == SpecImportCollisionPolicy::OverwriteExisting
                            && self.require_lead_spec_scope(&live_caller, &live_project, existing.id).is_err()
                        {
                            item.will_import = false;
                            item.warnings.push(
                                "outside your feature scope: overwriting this spec will be refused on apply (select only your own specs with --slug)"
                                    .to_owned(),
                            );
                        }
                    }
                }
                specs.push(item);
            }
            Ok(SpecImportPreview {
                source_label: read.label.clone(),
                valid: !specs.is_empty(),
                specs,
                unsupported_files: read.unsupported.clone(),
                warnings: read.warnings.clone(),
                skipped_private_history: true,
                total_files_scanned: read.total_files_scanned,
            })
        })
    }

    /// Imports the specs `slugs` names (all when empty) from the source `load` gathers, in one
    /// transaction: a new slug is created (by a Lead, linked to its one open feature); an
    /// existing one is skipped or, under `OverwriteExisting`, replaced in place with its links
    /// kept, its criteria unaccepted, and its tasks held or released as its status now says.
    /// Refused when the source holds no spec to import.
    pub fn native_spec_import_apply(
        &self,
        caller: &Caller,
        project: &Project,
        load: impl FnOnce(&Project) -> Result<SpecImportFiles, BoardError>,
        collision: SpecImportCollisionPolicy,
        slugs: &[String],
    ) -> Result<SpecImportResult, BoardError> {
        let read = self.read_import_source(caller, project, true, load)?;
        let selected = read.select(slugs)?;
        if selected.is_empty() {
            let why = read.warnings.first().map_or("the import source holds no spec", String::as_str);
            return refused(format!("nothing to import: {why}"));
        }
        let mut prepared = Vec::with_capacity(selected.len());
        for spec in selected {
            prepared.push((spec, encode_spec_milestones(&spec.milestones)?));
        }
        self.ledger.atomic(|| {
            let (live_project, live_caller) = self.begin_spec_import(caller, project, true)?;
            let mut result = SpecImportResult {
                imported_slugs: Vec::new(),
                skipped_slugs: Vec::new(),
                overwritten_slugs: Vec::new(),
                warnings: read.warnings.clone(),
                unsupported_files: read.unsupported.clone(),
            };
            let mut lead_feature = None;
            let mut resumed = false;
            for (spec, milestones_json) in &prepared {
                let new = NewProjectSpec {
                    project_id: live_project.id,
                    slug: &spec.slug,
                    title: &spec.title,
                    status: spec.status,
                    priority: spec.priority,
                    objective: &spec.objective,
                    body_md: &spec.body_md,
                    milestones_json,
                    criteria: &spec.criteria,
                    created_at_ms: spec.created_at_ms,
                    updated_at_ms: spec.updated_at_ms,
                    now_ms: self.now(),
                };
                result.warnings.extend(spec.warnings.iter().map(|warning| format!("{}: {warning}", spec.slug)));
                match self.ledger.spec_get_by_slug(live_project.id, &spec.slug)? {
                    None => {
                        let feature = match lead_feature {
                            Some(feature) => feature,
                            None => *lead_feature.insert(self.lead_feature_for_new_spec(&live_caller, &live_project)?),
                        };
                        let created = self.ledger.spec_create(&new)?;
                        if let Some(feature_id) = feature {
                            self.ledger.spec_link_task(live_project.id, created.id, feature_id)?;
                            if created.status == NativeSpecStatus::Paused {
                                self.hold_queued_tasks_for_paused_spec(live_project.id, created.id)?;
                            }
                        }
                        result.imported_slugs.push(spec.slug.clone());
                    }
                    Some(_) if collision == SpecImportCollisionPolicy::SkipExisting => {
                        result.skipped_slugs.push(spec.slug.clone());
                    }
                    Some(existing) => {
                        self.require_lead_spec_scope(&live_caller, &live_project, existing.id)?;
                        self.ledger.spec_replace_for_import(existing.id, &new)?.ok_or_else(|| {
                            BoardError::NotFound(format!("no spec named {:?} in this project", spec.slug))
                        })?;
                        if spec.status == NativeSpecStatus::Paused {
                            self.hold_queued_tasks_for_paused_spec(live_project.id, existing.id)?;
                        } else if existing.status == NativeSpecStatus::Paused {
                            resumed = true;
                        }
                        result.overwritten_slugs.push(spec.slug.clone());
                    }
                }
            }
            if resumed {
                // As a resume does: the routing guard rechecks every linked spec and `--needs`.
                self.dispatch_all_free_slots(live_project.id)?;
            }
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, content: &str) -> SpecExportFile {
        SpecExportFile { path: path.to_owned(), content: content.to_owned() }
    }

    fn reasons(read: &ReadSource) -> Vec<(&str, &str)> {
        read.unsupported.iter().map(|file| (file.path.as_str(), file.reason.as_str())).collect()
    }

    const SPECMINT: &str = "---\nid: auth\ntitle: \"Auth: \\\"tokens\\\" \\u{e9}\"\nstatus: in-progress\ncreated: 2026-12-01\npriority: critical\ntags: [a, b]\n---\n\n# Auth heading\n\nIntro before the overview.\n\n## Overview\n\nRotate tokens\nsafely.\n\nSecond overview paragraph, see [notes](./notes.md).\n\n## Phase 1: Storage [completed]\n\n- [x] [A-01] Task box, not a criterion.\n\n## Phase 2 — Rotation [in-progress]\n\n- [ ] [A-02] Rotate.\n\n```md\n## Acceptance Criteria\n- [x] fenced, not a criterion\n```\n\n## Acceptance Criteria\n\nAll must hold.\n\n- [x] [AC-1] Tokens rotate\n  within an hour.\n- [ ] (7) Old tokens fail.\n- [X] (7) Duplicate number.\n- [ ]\n\n## Linked Tasks\n\n- T-9 private\n\n## Decision Log\n\n| Date | Decision |\n";

    #[test]
    fn a_specmint_spec_reads_into_one_neutral_spec_with_nothing_lost() {
        let source = SpecImportFiles {
            label: "legacy folder .specs".into(),
            files: vec![
                file("registry.md", "| ID | Title | Status | Priority |\n|---|---|---|---|\n| auth | Registry Auth | paused | low |\n| billing | Billing | paused | low |\n| ghost | Ghost | active | high |\n"),
                file("auth/SPEC.md", SPECMINT),
                file("auth/notes.md", "# Notes\n\n## Findings\n\nSee [spec](./SPEC.md).\n\n```\n# not a heading\n```\n"),
                file("auth/archive/old.md", "##### Deep\n"),
                file("billing/SPEC.md", "# Billing plan\n\nNo frontmatter.\n"),
            ],
            ..SpecImportFiles::default()
        };
        let read = read_source(&source);
        assert_eq!(read.specs.keys().collect::<Vec<_>>(), ["auth", "billing"]);
        assert_eq!(read.warnings, ["registry.md lists \"ghost\", but the source has no ghost/SPEC.md"]);
        assert!(read.unsupported.is_empty(), "{:?}", read.unsupported);

        let auth = &read.specs["auth"];
        assert_eq!(auth.title, "Auth: \"tokens\" é");
        assert_eq!(auth.status, NativeSpecStatus::Active, "frontmatter wins over the registry");
        assert_eq!(auth.priority, NativeSpecPriority::High);
        assert_eq!(
            (auth.created_at_ms, auth.updated_at_ms),
            (utc_ms("2026-12-01"), None),
            "the registry has no Updated"
        );
        assert_eq!(auth.objective, "Rotate tokens\nsafely.");
        assert_eq!(auth.related_files, ["auth/archive/old.md", "auth/notes.md"]);
        assert_eq!(auth.source_path, "auth/SPEC.md");
        assert_eq!(
            auth.milestones,
            [
                SpecMilestoneView {
                    id: "phase-1".into(),
                    title: "Storage".into(),
                    status: "completed".into(),
                    summary: None
                },
                SpecMilestoneView {
                    id: "phase-2".into(),
                    title: "Rotation".into(),
                    status: "in-progress".into(),
                    summary: None
                },
            ]
        );
        let criteria: Vec<_> = auth.criteria.iter().map(|c| (c.seq, c.text.as_str())).collect();
        assert_eq!(
            criteria,
            [
                (None, "[AC-1] Tokens rotate within an hour."),
                (Some(7), "Old tokens fail."),
                (None, "Duplicate number.")
            ]
        );
        assert!(auth.body_md.starts_with("Intro before the overview.\n\nSecond overview paragraph, see [notes](./notes.md).\n\n## Phase 1: Storage [completed]\n\n- [x] [A-01] Task box"), "{}", auth.body_md);
        assert!(auth.body_md.contains("```md\n## Acceptance Criteria\n- [x] fenced, not a criterion\n```"));
        assert!(auth.body_md.contains("## Decision Log\n\n| Date | Decision |"));
        assert!(auth.body_md.contains("## Acceptance Criteria Notes\n\nAll must hold."));
        assert!(!auth.body_md.contains("T-9 private") && !auth.body_md.contains("Linked Tasks"));
        assert!(!auth.body_md.contains("# Auth heading"), "the title line is not body");
        assert!(auth.body_md.ends_with(
            "## Related Markdown\n\n### archive/old.md\n\n###### Deep\n\n### notes.md\n\n#### Notes\n\n##### Findings\n\nSee [spec](./SPEC.md).\n\n```\n# not a heading\n```"
        ), "{}", auth.body_md);
        let warnings = auth.warnings.join("\n");
        for expected in [
            "priority \"critical\" is imported as high",
            "\"## Linked Tasks\" section is not imported",
            "2 acceptance criteria were checked in the source: imported unaccepted",
            "criterion (7) is renumbered",
            "an empty acceptance criterion is not imported",
        ] {
            assert!(warnings.contains(expected), "{expected:?} in {warnings}");
        }

        let billing = &read.specs["billing"];
        assert_eq!(
            (billing.title.as_str(), billing.status, billing.priority),
            ("Billing plan", NativeSpecStatus::Paused, NativeSpecPriority::Low)
        );
        assert_eq!(billing.body_md, "No frontmatter.");
        assert_eq!(billing.warnings, ["no acceptance criteria were found: it is imported without criteria"]);
    }

    #[test]
    fn every_file_not_imported_is_named_with_its_reason() {
        let mut files = vec![
            file("INDEX.md", "# Specs"),
            file("good/SPEC.md", "# Good"),
            file("good/SPEC.html", "<html>"),
            file("good/app.js", "x"),
            file("good/style.css", "x"),
            file("good/shot.png", "x"),
            file("good/data.json", "{}"),
            file("good/README", "x"),
            file("GOOD/SPEC.md", "case twin"),
            file("good/big.md", &"x".repeat(MAX_IMPORT_FILE_BYTES + 1)),
            file("/abs.md", "x"),
            file("a\\b.md", "x"),
            file("c:/x.md", "x"),
            file("good/../x.md", "x"),
            file("good//x.md", "x"),
            file("good/./x.md", "x"),
            file("good/\u{7}.md", "x"),
            file("good/CON.md", "x"),
            file("good/lpt9/x.md", "x"),
            file("Bad_Name/SPEC.md", "# Bad"),
            file("Bad_Name/more.md", "x"),
            file("loose/notes.md", "x"),
            file("loose/deeper/SPEC.md", "# Nested"),
            file("README.md", "# Read me"),
            file("notes.md", "plain text, no title"),
            file("good.md", "# Twin of good/SPEC.md"),
            file("solo.md", "---\nid: solo\n---\nbody"),
        ];
        files.push(file("good/com1.txt", "x"));
        let read = read_source(&SpecImportFiles::portable(files));
        assert_eq!(read.specs.keys().collect::<Vec<_>>(), ["good", "solo"]);
        assert_eq!(read.total_files_scanned, 28);
        let reasons = reasons(&read);
        let expect = |path: &str, reason: &str| {
            assert!(
                reasons.iter().any(|(p, r)| *p == path && r.contains(reason)),
                "{path}: {reason:?} not in {reasons:#?}"
            );
        };
        expect("good/SPEC.html", "HTML file: not imported");
        expect("good/app.js", "script");
        expect("good/style.css", "stylesheet");
        expect("good/shot.png", "image");
        expect("good/data.json", "data file");
        expect("good/README", "file type");
        expect("GOOD/SPEC.md", "same path apart from letter case");
        expect("good/big.md", "larger than the 512 KiB file limit");
        expect("/abs.md", "absolute");
        expect("a\\b.md", "backslash");
        expect("c:/x.md", "colon");
        expect("good/../x.md", "`..` segment");
        expect("good//x.md", "empty segment");
        expect("good/./x.md", "`.` or `..` segment");
        expect("good/\u{7}.md", "control character");
        expect("good/CON.md", "reserved Windows device name");
        expect("good/lpt9/x.md", "reserved Windows device name");
        expect("good/com1.txt", "reserved Windows device name");
        expect("Bad_Name/SPEC.md", "not a valid spec slug");
        expect("Bad_Name/more.md", "not a valid spec slug");
        expect("loose/notes.md", "its top-level folder has no SPEC.md");
        expect("loose/deeper/SPEC.md", "its top-level folder has no SPEC.md");
        expect("README.md", "root Markdown file is not a spec");
        expect("notes.md", "no frontmatter and no # title");
        expect("good.md", "already read from another file");
        // Every file but INDEX.md and the three specs' own is named.
        assert_eq!(reasons.len(), 28 - 3);
    }

    #[test]
    fn limits_name_what_they_leave_out_and_warn_once() {
        let mut files: Vec<_> = (0..MAX_IMPORT_FILES + 2).map(|n| file(&format!("s/{n:03}.md"), "x")).collect();
        files.insert(0, file("s/SPEC.md", "# S"));
        let read = read_source(&SpecImportFiles::portable(files));
        let beyond: Vec<_> = read.unsupported.iter().filter(|f| f.reason.contains("400-file")).collect();
        assert_eq!(beyond.len(), 3);
        assert_eq!(read.warnings, ["the source holds more than 400 files: the rest are not imported"]);
        assert_eq!(read.specs["s"].related_files.len(), MAX_IMPORT_FILES - 1);

        let chunk = "x".repeat(MAX_IMPORT_FILE_BYTES);
        let files: Vec<_> = std::iter::once(file("t/SPEC.md", "# T"))
            .chain((0..40).map(|n| file(&format!("t/{n:02}.md"), &chunk)))
            .collect();
        let read = read_source(&SpecImportFiles::portable(files));
        let over: Vec<_> = read.unsupported.iter().filter(|f| f.reason.contains("16 MiB total")).collect();
        assert_eq!(over.len(), 40 - 31, "31 chunks and the spec fit in 16 MiB");
        assert_eq!(read.warnings, ["the source holds more than 16 MiB: the rest is not imported"]);
    }

    #[test]
    fn an_objective_reads_as_its_first_paragraph_and_the_rest_opens_the_body() {
        let read = |text: &str| parse_spec("x", "x/SPEC.md", text, None, &[]);
        let headed = read("# X\n\n## Objective\n\nShort aim.\n\n## Design\n\nBody.");
        assert_eq!((headed.objective.as_str(), headed.body_md.as_str()), ("Short aim.", "## Design\n\nBody."));
        let plain = read("# X\n\n## Objective\n\nShort aim.\n\nBody text first.\n\n## Design\n\nMore.");
        assert_eq!(
            (plain.objective.as_str(), plain.body_md.as_str()),
            ("Short aim.", "Body text first.\n\n## Design\n\nMore.")
        );
        let none = read("# X\n\nOnly body.");
        assert_eq!((none.objective.as_str(), none.body_md.as_str(), none.title.as_str()), ("", "Only body.", "X"));
    }

    #[test]
    fn portable_milestones_win_over_phases_and_a_loose_milestones_section_stays_body() {
        let read = |text: &str| parse_spec("x", "x/SPEC.md", text, None, &[]);
        let both =
            read("## Phase 1: A [done]\n\nwork\n\n## Milestones\n\n- **One** (m1) [done]: first\n- **Two** (m2)\n");
        assert_eq!(
            both.milestones,
            [
                SpecMilestoneView {
                    id: "m1".into(),
                    title: "One".into(),
                    status: "done".into(),
                    summary: Some("first".into())
                },
                SpecMilestoneView { id: "m2".into(), title: "Two".into(), status: String::new(), summary: None },
            ]
        );
        assert_eq!(both.body_md, "## Phase 1: A [done]\n\nwork");
        let loose = read(
            "## Milestones\n\nWe will see.\n\n## 9. Phases & Tasks\n\n\
             ### Phase 1 — Plan `[completed]` *(target: `a.36`)*\n### Phase 1B (`a.2`): Tools [deferred to `x`]\n\
             ### Phase 1 — verified again\n### Phase Dependency Flow\n### Phase two\n### Phaseout\n\
             ### Phase 4 — Cleanup (Safe After `[A2-11]`)\n",
        );
        let milestone = |id: &str, title: &str, status: &str, summary: Option<&str>| SpecMilestoneView {
            id: id.into(),
            title: title.into(),
            status: status.into(),
            summary: summary.map(str::to_owned),
        };
        assert_eq!(
            loose.milestones,
            [
                milestone("phase-1", "Plan", "completed", Some("target: `a.36`")),
                milestone("phase-1b", "(`a.2`): Tools", "deferred to `x`", None),
                milestone("phase-4", "Cleanup (Safe After `[A2-11]`)", "", None),
            ]
        );
        assert!(loose.body_md.starts_with("## Milestones\n\nWe will see.\n\n## 9. Phases & Tasks"));
    }

    #[test]
    fn numbered_and_annotated_headings_and_plain_list_criteria_read_as_specmint_writes_them() {
        let spec = parse_spec(
            "x",
            "x/SPEC.md",
            "# X\n\n## 1. Overview\n\nAim.\n\n## 3. Acceptance Criteria (Updated with `m-1`)\n\n### Group\n\n\
             - **AC-01 (One):** first\n  - with detail\n1. Second.\n---\n\n## Acceptance criteria notes\n\nKept.\n",
            None,
            &[],
        );
        assert_eq!(spec.objective, "Aim.");
        let texts: Vec<_> = spec.criteria.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["**AC-01 (One):** first", "Second."]);
        assert_eq!(
            spec.body_md,
            "## Acceptance criteria notes\n\nKept.\n\n## Acceptance Criteria Notes\n\n### Group\n\n  - with detail\n---"
        );
        assert!(spec.warnings.is_empty(), "{:?}", spec.warnings);
        let objectives = parse_spec("y", "y/SPEC.md", "## Objectives\n\nGoal.", None, &[]);
        assert_eq!(objectives.objective, "Goal.");
    }

    #[test]
    fn frontmatter_values_unquote_as_an_export_or_yaml_writes_them() {
        assert_eq!(unquote(r#""a \"b\" \\ \n \u{1f600} \u00e9 \x""#), "a \"b\" \\ \n 😀 é x");
        assert_eq!(unquote("'it''s'"), "it's");
        assert_eq!(unquote("  plain  "), "plain");
        assert_eq!(unquote(r#""bad \u{zz} \u12""#), "bad \\u{zz} \\u12");
        let (pairs, rest) = split_frontmatter("---\nTitle: \"T\"\n  nested: no\n- item\n---\nbody");
        assert_eq!((pairs.get("title").map(String::as_str), pairs.len(), rest), (Some("T"), 1, "body"));
        let (pairs, rest) = split_frontmatter("---\nno end");
        assert!(pairs.is_empty());
        assert_eq!(rest, "---\nno end");
    }

    #[test]
    fn code_and_comments_under_acceptance_criteria_are_notes_and_never_criteria() {
        let spec = parse_spec(
            "x",
            "x/SPEC.md",
            "# X\n\n## Acceptance Criteria\n\n- [ ] Genuine.\n  ```text\n  - [x] PRIOR_VERDICT_FAILED indented\n  ```\n\n\
             ````md\n```\n- [x] PRIOR_VERDICT_FAILED nested\n```\n- [x] PRIOR_VERDICT_FAILED after the inner fence\n````\n\n\
             ~~~\n- [X] PRIOR_VERDICT_FAILED tilde\n~~~\n\n```md\n    ```\n- [x] PRIOR_VERDICT_FAILED past a deep closer\n```\n\n\
             <!--\n- [x] PRIOR_VERDICT_FAILED commented out\n-->\n\
             <!-- - [x] PRIOR_VERDICT_FAILED inline comment -->\n\n- [ ] Also genuine.\n",
            None,
            &[],
        );
        let texts: Vec<_> = spec.criteria.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["Genuine.", "Also genuine."]);
        assert!(spec.warnings.is_empty(), "nothing checked was read: {:?}", spec.warnings);
        assert!(spec
            .body_md
            .starts_with("## Acceptance Criteria Notes\n\n  ```text\n  - [x] PRIOR_VERDICT_FAILED indented"));
        for kept in [
            "after the inner fence\n````",
            "tilde\n~~~",
            "past a deep closer\n```",
            "commented out\n-->",
            "inline comment -->",
        ] {
            assert!(spec.body_md.contains(kept), "{kept:?} kept as a note in {}", spec.body_md);
        }
    }

    #[test]
    fn private_sections_are_left_out_at_any_level_up_to_a_heading_as_high_outside_code() {
        let (kept, left_out) = without_private_sections(
            "# Notes\n\nSafe intro.\n\n## Linked Tasks\n\n- T-9 private\n\n### Detail\n\nT-10 private\n\n\
             ## Findings\n\nSafe findings.\n\n   #### 2. Linked memory: ##\n\nM-3 private\n\n#### Next\n\nSafe next.\n\n\
             ```\n## Linked Tasks\nfenced stays\n```\n\n###### Linked Memory\n```\n# T-11 in code, still private\n```\n",
        );
        assert_eq!(
            kept,
            "# Notes\n\nSafe intro.\n\n## Findings\n\nSafe findings.\n\n#### Next\n\nSafe next.\n\n\
             ```\n## Linked Tasks\nfenced stays\n```\n"
        );
        assert_eq!(left_out, ["## Linked Tasks", "#### 2. Linked memory: ##", "###### Linked Memory"]);
        // A fence indented as in a list item ends with the item: what follows it is read again.
        let (kept, left_out) = without_private_sections("Text\n    ```\n## Linked Tasks\n\n- T-9 private\n");
        assert_eq!((kept.as_str(), left_out.as_slice()), ("Text\n    ```", ["## Linked Tasks".to_owned()].as_slice()));
    }

    #[test]
    fn related_markdown_is_appended_unambiguously_and_splits_back_out_as_imported() {
        let related = [
            ("x/a.md", "    ### evil.md\n\n   # Spaced\n\n## Linked Tasks\n\nT-1\n\n# Back\n\n```\n### in code\n"),
            ("x/sub/b.md", "#### Four\n\n####### seven is no heading\n\n[up](../SPEC.md)\n"),
        ];
        let spec = parse_spec("x", "x/SPEC.md", "# X\n\nBody.\n\n```\nleft open", None, &related);
        assert_eq!(
            spec.body_md,
            "Body.\n\n```\nleft open\n```\n\n## Related Markdown\n\n### a.md\n\n    ### evil.md\n\n   #### Spaced\n\n\
             #### Back\n\n```\n### in code\n```\n\n### sub/b.md\n\n###### Four\n\n####### seven is no heading\n\n[up](../SPEC.md)"
        );
        assert!(spec.warnings.iter().any(|w| w.contains("\"## Linked Tasks\" section in a.md is not imported")));
        let (primary, files) = split_related_markdown(&spec.body_md).unwrap();
        assert_eq!(primary, "Body.\n\n```\nleft open\n```");
        assert_eq!(
            files,
            [
                ("a.md", "    ### evil.md\n\n   # Spaced\n\n# Back\n\n```\n### in code\n```".to_owned()),
                ("sub/b.md", "### Four\n\n####### seven is no heading\n\n[up](../SPEC.md)".to_owned()),
            ]
        );
        // Read again, each file comes back to the same body.
        let again: Vec<_> = files.iter().map(|(path, text)| (format!("x/{path}"), text.clone())).collect();
        let again: Vec<_> = again.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
        assert_eq!(parse_spec("x", "x/SPEC.md", "# X\n\nBody.\n\n```\nleft open", None, &again).body_md, spec.body_md);

        // A body not ending in a well-formed section of distinct files is no related Markdown.
        for body in [
            "Body.",
            "## Related Markdown\n\n### a.md\n\nA\n\n## Later\n\nB",
            "## Related Markdown\n\nprose first\n\n### a.md\n\nA",
            "## Related Markdown\n\n### Notes\n\nA",
            "## Related Markdown\n\n### SPEC.md\n\nA",
            "## Related Markdown\n\n### ../a.md\n\nA",
            "## Related Markdown\n\n### a.md\n\nA\n\n### A.md\n\nB",
            "## Related Markdown\n\n  ### a.md\n\nA",
            "## Related Markdown\n\n### a.md\n\n```\nopen",
            "## Related Markdown",
        ] {
            assert_eq!(split_related_markdown(body), None, "{body:?}");
        }
    }

    #[test]
    fn an_empty_spec_file_or_one_holding_nul_bytes_is_turned_away_with_its_folder() {
        let read = read_source(&SpecImportFiles::portable(vec![
            file("auth/SPEC.md", "\u{feff} \n\t\n"),
            file("auth/notes.md", "# Notes"),
            file("bin/SPEC.md", "# Bin"),
            file("bin/binary.md", "PK\0\0"),
            file("blank.md", ""),
        ]));
        assert_eq!(read.specs.keys().collect::<Vec<_>>(), ["bin"]);
        assert!(read.specs["bin"].related_files.is_empty() && !read.specs["bin"].body_md.contains("PK"));
        assert_eq!(
            reasons(&read),
            [
                ("auth/SPEC.md", EMPTY_SPEC),
                ("auth/notes.md", "its folder's SPEC.md is empty"),
                ("bin/binary.md", "Markdown file contains binary NUL bytes"),
                ("blank.md", EMPTY_SPEC),
            ]
        );
    }

    #[test]
    fn selection_names_only_specs_the_source_holds() {
        let read = read_source(&SpecImportFiles::portable(vec![file("a/SPEC.md", "# A"), file("b/SPEC.md", "# B")]));
        let slugs = |wanted: &[&str]| {
            read.select(&wanted.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
                .map(|specs| specs.iter().map(|s| s.slug.clone()).collect::<Vec<_>>())
        };
        assert_eq!(slugs(&[]).unwrap(), ["a", "b"]);
        assert_eq!(slugs(&["b", "a", "b"]).unwrap(), ["a", "b"]);
        assert!(matches!(slugs(&["c"]), Err(BoardError::Refused(why)) if why.contains("no spec \"c\"")));
        assert!(matches!(slugs(&["Bad"]), Err(BoardError::Refused(_))));
    }
}
