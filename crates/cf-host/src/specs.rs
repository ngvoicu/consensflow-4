//! Safe host-side reading of a project's legacy specs folder (`SpecsTree`, `SpecsFile`, and the
//! source of a Native Specs import), and the compact specs summary a Switch handover carries.
//!
//! Canonicalizes the project directory and specs folder, rejects symlink escapes outside the
//! specs folder, bounds recursion depth and entry count, caps file reads at 512 KiB, and
//! prepares self-contained `rendered_html` with local `assets/spec-styles.css` and
//! `assets/spec-runtime.js` inlined + strict CSP for sandboxed `srcDoc` previewing over both
//! local and remote SSH host connections. Nothing here writes to the folder.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use cf_engine::board::specs::{
    import_path_problem, unimported_kind, SpecImportFiles, MAX_IMPORT_DEPTH, MAX_IMPORT_FILES, MAX_IMPORT_FILE_BYTES,
    MAX_IMPORT_TOTAL_BYTES,
};
use cf_proto::{
    check_specs_folder, EffectiveSpecs, NativeSpecPriority, NativeSpecStatus, NativeSpecSummary, SpecEntry,
    SpecExportFile, SpecImportUnsupportedFile, SpecsFileView, SpecsTreeView,
};

const MAX_DEPTH: usize = MAX_IMPORT_DEPTH;
const MAX_ENTRIES: usize = MAX_IMPORT_FILES;
const MAX_FILE_BYTES: usize = MAX_IMPORT_FILE_BYTES;
const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_ASSET_BYTES: usize = 512 * 1024;
const MAX_HANDOVER_SPEC_ROWS: usize = 8;
const MAX_HANDOVER_SPEC_TITLE_CHARS: usize = 80;
const MAX_HANDOVER_SPEC_CHARS: usize = 1000;

fn image_mime_for(path: &str) -> Option<&'static str> {
    let ext = path.rsplit('.').next()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

const SPECS_HTML_CSP: &str = r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:;">"#;

fn canonical_specs_root(project_dir: &Path, folder: &str) -> Result<Option<PathBuf>, String> {
    let checked = check_specs_folder(folder)?;
    let canon_project =
        fs::canonicalize(project_dir).map_err(|why| format!("Project folder is not accessible: {why}"))?;
    let candidate = canon_project.join(&checked);
    if !candidate.exists() {
        return Ok(None);
    }
    let canon_specs =
        fs::canonicalize(&candidate).map_err(|why| format!("Specs folder `{checked}` cannot be opened: {why}"))?;
    if !canon_specs.starts_with(&canon_project) {
        return Err(format!("Specs folder `{checked}` escapes the project directory."));
    }
    if !canon_specs.is_dir() {
        return Err(format!("Specs path `{checked}` is not a directory."));
    }
    Ok(Some(canon_specs))
}

fn should_skip(name: &str) -> bool {
    matches!(name, ".DS_Store" | "Thumbs.db" | ".git" | "node_modules")
}

fn walk_dir(
    root: &Path,
    dir: &Path,
    rel_prefix: &str,
    depth: usize,
    count: &mut usize,
    truncated: &mut bool,
) -> Result<Vec<SpecEntry>, String> {
    let read_dir = fs::read_dir(dir).map_err(|why| format!("Could not read specs folder: {why}"))?;
    let mut items = Vec::new();
    for entry in read_dir {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if should_skip(&name) {
            continue;
        }
        let full = entry.path();
        let Ok(canon) = fs::canonicalize(&full) else { continue };
        if !canon.starts_with(root) {
            continue;
        }
        let Ok(meta) = fs::metadata(&canon) else { continue };
        let rel = if rel_prefix.is_empty() { name.clone() } else { format!("{rel_prefix}/{name}") };
        if *count >= MAX_ENTRIES {
            *truncated = true;
            break;
        }
        *count += 1;
        if meta.is_dir() {
            let children = if depth < MAX_DEPTH {
                walk_dir(root, &canon, &rel, depth + 1, count, truncated)?
            } else {
                *truncated = true;
                Vec::new()
            };
            items.push(SpecEntry { name, path: rel, kind: "dir".to_owned(), size: None, entries: children });
        } else if meta.is_file() {
            items.push(SpecEntry {
                name,
                path: rel,
                kind: "file".to_owned(),
                size: Some(meta.len()),
                entries: Vec::new(),
            });
        }
    }
    items.sort_by_key(|a| sort_key(a, depth));
    Ok(items)
}

fn sort_key(entry: &SpecEntry, depth: usize) -> (u8, String) {
    let rank = if depth == 0 && entry.kind == "file" && entry.name.eq_ignore_ascii_case("registry.md") {
        0
    } else if depth == 0 && entry.kind == "dir" && entry.name == "assets" {
        3
    } else if entry.kind == "file" && (entry.name == "SPEC.html" || entry.name == "SPEC.md") {
        0
    } else if entry.kind == "dir" {
        1
    } else {
        2
    };
    let cmp_name = entry.name.to_ascii_lowercase();
    (rank, cmp_name)
}

/// Lists the project's effective specs folder safely without following escaping symlinks.
pub fn read_specs_tree(project_dir: &Path, effective: EffectiveSpecs) -> Result<SpecsTreeView, String> {
    let folder = effective.folder.clone();
    let Some(root) = canonical_specs_root(project_dir, &folder)? else {
        return Ok(SpecsTreeView { folder, effective, exists: false, entries: Vec::new(), truncated: false });
    };
    let mut count = 0usize;
    let mut truncated = false;
    let entries = walk_dir(&root, &root, "", 0, &mut count, &mut truncated)?;
    Ok(SpecsTreeView { folder, effective, exists: true, entries, truncated })
}

/// Reads one UTF-8 file inside `project_dir/<folder>/<rel_path>` safely.
pub fn read_specs_file(project_dir: &Path, folder: &str, rel_path: &str) -> Result<SpecsFileView, String> {
    let safe_rel = check_specs_folder(rel_path).map_err(|_| "Invalid file path inside the specs folder.".to_owned())?;
    let Some(root) = canonical_specs_root(project_dir, folder)? else {
        return Err(format!("Specs folder `{folder}` does not exist yet."));
    };
    let candidate = root.join(&safe_rel);
    let canon = fs::canonicalize(&candidate).map_err(|_| format!("Spec file `{safe_rel}` was not found."))?;
    if !canon.starts_with(&root) {
        return Err("Spec file path escapes the specs folder.".to_owned());
    }
    let meta = fs::metadata(&canon).map_err(|why| format!("Could not inspect `{safe_rel}`: {why}"))?;
    if !meta.is_file() {
        return Err(format!("`{safe_rel}` is not a file."));
    }
    let size = meta.len();
    if let Some(mime) = image_mime_for(&safe_rel) {
        if size as usize > MAX_IMAGE_BYTES {
            return Err(format!("`{safe_rel}` is too large to display ({size} bytes; limit is 2 MB)."));
        }
        let raw = fs::read(&canon).map_err(|why| format!("Could not read `{safe_rel}`: {why}"))?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&raw);
        let text_content = if mime == "image/svg+xml" && raw.len() <= MAX_FILE_BYTES {
            String::from_utf8(raw).unwrap_or_default()
        } else {
            String::new()
        };
        return Ok(SpecsFileView {
            folder: folder.to_owned(),
            path: safe_rel,
            content: text_content,
            rendered_html: None,
            is_html: false,
            image_base64: Some(encoded),
            image_mime: Some(mime.to_owned()),
            size,
            truncated: false,
        });
    }
    let mut buf = Vec::new();
    File::open(&canon)
        .map_err(|why| format!("Could not open `{safe_rel}`: {why}"))?
        .take((MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|why| format!("Could not read `{safe_rel}`: {why}"))?;
    let truncated = buf.len() > MAX_FILE_BYTES;
    if truncated {
        buf.truncate(MAX_FILE_BYTES);
        // Trim any trailing broken UTF-8 sequence when capped mid-character.
        while !buf.is_empty() && std::str::from_utf8(&buf).is_err() {
            buf.pop();
        }
    }
    let content = String::from_utf8(buf).map_err(|_| format!("`{safe_rel}` is not a UTF-8 text file."))?;
    let lower = safe_rel.to_ascii_lowercase();
    let is_html = lower.ends_with(".html") || lower.ends_with(".htm");
    let rendered_html = if is_html && !truncated {
        Some(inline_local_spec_assets(&root, canon.parent().unwrap_or(&root), &content))
    } else {
        None
    };
    Ok(SpecsFileView {
        folder: folder.to_owned(),
        path: safe_rel,
        content,
        rendered_html,
        is_html,
        image_base64: None,
        image_mime: None,
        size,
        truncated,
    })
}

/// Gathers the untouched legacy specs folder `folder` of `project_dir` as the source of a Native
/// Specs import (`[NS-05]`), reading and never writing. Every file it looks at is either read as
/// UTF-8 Markdown or named with its reason: a link (never followed), another kind of file, a
/// name Windows cannot hold, an oversized or non-UTF-8 file, an entry that cannot be read, or
/// one beyond a limit. Only `.DS_Store` and `Thumbs.db` are passed over. A folder that does not
/// exist yet gives an empty source that says so; one reached through a link, even a link inside
/// the project, or that is not a folder is refused.
pub fn scan_legacy_specs(project_dir: &Path, folder: &str) -> Result<SpecImportFiles, String> {
    let folder = check_specs_folder(folder)?;
    if let Some(problem) = import_path_problem(&folder) {
        return Err(format!("Specs folder `{folder}` cannot be imported: {problem}."));
    }
    let mut scan = LegacyScan {
        found: SpecImportFiles { label: format!("legacy folder {folder}"), ..SpecImportFiles::default() },
        total_bytes: 0,
        stopped: false,
    };
    let Some(root) = legacy_specs_root(project_dir, &folder)? else {
        scan.found.warnings.push("legacy specs folder does not exist".to_owned());
        return Ok(scan.found);
    };
    scan.walk(&root, &root, "", 0);
    Ok(scan.found)
}

/// The legacy specs folder `folder` of `project_dir`, reached one segment at a time from the
/// project folder by each segment's own metadata, so no link is ever followed; `None` when a
/// segment does not exist. Refused when a segment is a link or not a folder.
fn legacy_specs_root(project_dir: &Path, folder: &str) -> Result<Option<PathBuf>, String> {
    let mut path = fs::canonicalize(project_dir).map_err(|why| format!("Project folder is not accessible: {why}"))?;
    let mut walked = String::new();
    for segment in folder.split('/') {
        path.push(segment);
        if !walked.is_empty() {
            walked.push('/');
        }
        walked.push_str(segment);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_symlink() => {
                return Err(format!(
                    "Specs folder `{folder}` cannot be imported: `{walked}` is a symbolic link, which an import never follows."
                ))
            }
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(format!("Specs path `{walked}` is not a directory.")),
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(why) => return Err(format!("Specs folder `{walked}` cannot be opened: {why}")),
        }
    }
    Ok(Some(path))
}

/// A legacy specs folder as it is gathered.
struct LegacyScan {
    found: SpecImportFiles,
    total_bytes: usize,
    /// The file limit was reached: nothing more is looked at.
    stopped: bool,
}

impl LegacyScan {
    fn turn_away(&mut self, path: String, reason: impl Into<String>) {
        self.found.unsupported.push(SpecImportUnsupportedFile { path, reason: reason.into() });
    }

    fn warn(&mut self, warning: String) {
        if !self.found.warnings.contains(&warning) {
            self.found.warnings.push(warning);
        }
    }

    /// Looks at each entry of `dir` (`rel` below the root `root`, `depth` levels down) in name
    /// order, by its own metadata: a link is never followed.
    fn walk(&mut self, root: &Path, dir: &Path, rel: &str, depth: usize) {
        let mut entries = Vec::new();
        match fs::read_dir(dir) {
            Ok(read) => {
                for entry in read {
                    match entry {
                        Ok(entry) => entries.push(entry),
                        Err(why) => self.turn_away(format!("{rel}/"), format!("an entry could not be read: {why}")),
                    }
                }
            }
            Err(why) => {
                self.turn_away(format!("{rel}/"), format!("the folder could not be read: {why}"));
                return;
            }
        }
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            if self.stopped {
                return;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if matches!(name.as_ref(), ".DS_Store" | "Thumbs.db") {
                continue;
            }
            let path = if rel.is_empty() { name.clone().into_owned() } else { format!("{rel}/{name}") };
            let full = entry.path();
            let meta = fs::symlink_metadata(&full);
            if meta.as_ref().is_ok_and(fs::Metadata::is_dir) {
                if depth < MAX_IMPORT_DEPTH {
                    self.walk(root, &full, &path, depth + 1);
                } else {
                    self.warn(format!("folders nested deeper than {MAX_IMPORT_DEPTH} levels are not imported"));
                    self.turn_away(format!("{path}/"), format!("nested deeper than {MAX_IMPORT_DEPTH} levels"));
                }
                continue;
            }
            if self.found.total_files_scanned as usize >= MAX_IMPORT_FILES {
                self.stopped = true;
                self.warn(format!("the folder holds more than {MAX_IMPORT_FILES} files: the scan stopped"));
                self.turn_away(path, format!("beyond the {MAX_IMPORT_FILES}-file import limit: the scan stopped here"));
                return;
            }
            self.found.total_files_scanned += 1;
            match meta {
                Ok(meta) if meta.is_symlink() => {
                    let escapes = fs::canonicalize(&full).is_ok_and(|target| !target.starts_with(root));
                    let reason = if escapes { "symlink escapes specs folder" } else { "symbolic link is not imported" };
                    self.turn_away(path, reason);
                }
                Ok(meta) if meta.is_file() => self.read_file(&full, path, meta.len()),
                Ok(_) => self.turn_away(path, "not a regular file"),
                Err(why) => self.turn_away(path, format!("could not be inspected: {why}")),
            }
        }
    }

    /// Reads the regular file `full` at `path` when its name, kind and size allow.
    fn read_file(&mut self, full: &Path, path: String, len: u64) {
        let len = usize::try_from(len).unwrap_or(usize::MAX);
        let total_mib = MAX_IMPORT_TOTAL_BYTES / (1024 * 1024);
        let reason = if path.contains('\u{fffd}') {
            Some("the name is not valid UTF-8".to_owned())
        } else if let Some(problem) = import_path_problem(&path) {
            Some(problem.to_owned())
        } else if let Some(kind) = unimported_kind(&path) {
            Some(kind)
        } else if len > MAX_IMPORT_FILE_BYTES {
            Some(format!("larger than the {} KiB file limit", MAX_IMPORT_FILE_BYTES / 1024))
        } else if self.total_bytes + len > MAX_IMPORT_TOTAL_BYTES {
            self.warn(format!("the folder holds more than {total_mib} MiB of Markdown: the rest is not imported"));
            Some(format!("beyond the {total_mib} MiB total import limit"))
        } else {
            None
        };
        if let Some(reason) = reason {
            return self.turn_away(path, reason);
        }
        let mut bytes = Vec::with_capacity(len);
        let read =
            File::open(full).and_then(|file| file.take(MAX_IMPORT_FILE_BYTES as u64 + 1).read_to_end(&mut bytes));
        if let Err(why) = read {
            return self.turn_away(path, format!("could not be read: {why}"));
        }
        if bytes.len() > MAX_IMPORT_FILE_BYTES {
            return self.turn_away(path, format!("larger than the {} KiB file limit", MAX_IMPORT_FILE_BYTES / 1024));
        }
        match String::from_utf8(bytes) {
            Ok(content) => {
                self.total_bytes += content.len();
                self.found.files.push(SpecExportFile { path, content });
            }
            Err(_) => self.turn_away(path, "not valid UTF-8 text"),
        }
    }
}

/// The active and paused Native Specs of `specs` as a compact list for a Switch handover
/// (`SW-03`): active before paused, then by priority, each with its criteria and task progress.
/// `None` when none is active or paused.
pub fn native_specs_summary(specs: &[NativeSpecSummary]) -> Option<String> {
    let mut open: Vec<&NativeSpecSummary> = specs
        .iter()
        .filter(|spec| matches!(spec.status, NativeSpecStatus::Active | NativeSpecStatus::Paused))
        .collect();
    if open.is_empty() {
        return None;
    }
    open.sort_by_key(|spec| {
        (spec.status != NativeSpecStatus::Active, NativeSpecPriority::ALL.iter().position(|&p| p == spec.priority))
    });
    let rows: Vec<String> = open
        .iter()
        .map(|spec| {
            let progress = &spec.progress;
            format!(
                "- {} [{} · {}] ({}/{} criteria, {}/{} tasks): {}",
                spec.slug,
                spec.status.word(),
                spec.priority.word(),
                progress.criteria_accepted,
                progress.criteria_total,
                progress.tasks_finished,
                progress.tasks_total,
                truncate_chars(&spec.title, MAX_HANDOVER_SPEC_TITLE_CHARS)
            )
        })
        .collect();
    Some(capped_rows(String::new(), &rows, |more| {
        format!("- ... and {more} more active or paused spec{}", if more == 1 { "" } else { "s" })
    }))
}

/// Reads the legacy `<specs-folder>/registry.md` safely off-turn when legacy specs are on and
/// builds a compact, bounded summary of its non-completed specs for a Switch handover (`SW-03`).
///
/// Returns `None` when legacy specs are off or `registry.md` is absent/unreadable.
pub fn read_active_specs_summary(project_dir: &Path, effective: &EffectiveSpecs) -> Option<String> {
    if !effective.on {
        return None;
    }
    let folder = check_specs_folder(&effective.folder).ok()?;
    let file = read_specs_file(project_dir, &folder, "registry.md").ok()?;
    let registry_path = format!("{folder}/registry.md");
    Some(summarize_registry(&registry_path, &file.content))
}

fn split_md_row(line: &str) -> Option<Vec<&str>> {
    let trimmed = line.trim();
    if !trimmed.starts_with('|') {
        return None;
    }
    let inner = trimmed.trim_start_matches('|').trim_end_matches('|');
    let cols: Vec<&str> = inner.split('|').map(str::trim).collect();
    (!cols.is_empty()).then_some(cols)
}

fn is_separator_row(cols: &[&str]) -> bool {
    cols.iter().all(|c| {
        let t = c.trim();
        !t.is_empty() && t.chars().all(|ch| matches!(ch, '-' | ':' | ' '))
    })
}

fn truncate_chars(text: &str, max: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max {
        return collapsed;
    }
    let prefix: String = collapsed.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", prefix.trim_end())
}

fn summarize_registry(registry_path: &str, content: &str) -> String {
    struct Row {
        priority: u8,
        id: String,
        status: String,
        progress: String,
        title: String,
    }

    let mut id_col = None;
    let mut title_col = None;
    let mut status_col = None;
    let mut progress_col = None;
    let mut in_table = false;
    let mut rows = Vec::new();

    for line in content.lines() {
        let Some(cols) = split_md_row(line) else {
            if in_table {
                break;
            }
            continue;
        };
        if !in_table {
            for (idx, col) in cols.iter().enumerate() {
                let lower = col.to_ascii_lowercase();
                if id_col.is_none() && matches!(lower.as_str(), "id" | "spec" | "spec id") {
                    id_col = Some(idx);
                } else if title_col.is_none() && matches!(lower.as_str(), "title" | "name") {
                    title_col = Some(idx);
                } else if status_col.is_none() && lower == "status" {
                    status_col = Some(idx);
                } else if progress_col.is_none() && lower == "progress" {
                    progress_col = Some(idx);
                }
            }
            if id_col.is_some() {
                in_table = true;
            }
            continue;
        }
        if is_separator_row(&cols) {
            continue;
        }
        let id = id_col.and_then(|i| cols.get(i)).copied().unwrap_or_default().trim();
        if id.is_empty() {
            continue;
        }
        let status = status_col.and_then(|i| cols.get(i)).copied().unwrap_or_default().trim();
        let status_lower = status.to_ascii_lowercase();
        if matches!(status_lower.as_str(), "completed" | "done" | "archived" | "cancelled" | "canceled") {
            continue;
        }
        let priority = if matches!(status_lower.as_str(), "active" | "in-progress" | "in_progress") { 0 } else { 1 };
        let progress = progress_col.and_then(|i| cols.get(i)).copied().unwrap_or_default().trim().to_owned();
        let title = title_col
            .and_then(|i| cols.get(i))
            .copied()
            .map(|t| truncate_chars(t, MAX_HANDOVER_SPEC_TITLE_CHARS))
            .unwrap_or_default();
        rows.push(Row { priority, id: id.to_owned(), status: status.to_owned(), progress, title });
    }

    if rows.is_empty() {
        return format!("Registry: {registry_path} (no active specs listed)");
    }
    rows.sort_by_key(|row| row.priority);
    let lines: Vec<String> = rows
        .iter()
        .map(|row| {
            let meta = match (row.status.is_empty(), row.progress.is_empty()) {
                (false, false) => format!(" ({}, {})", row.status, row.progress),
                (false, true) => format!(" ({})", row.status),
                (true, false) => format!(" ({})", row.progress),
                (true, true) => String::new(),
            };
            if row.title.is_empty() {
                format!("- {}{meta}", row.id)
            } else {
                format!("- {}{meta}: {}", row.id, row.title)
            }
        })
        .collect();
    capped_rows(format!("Registry: {registry_path}"), &lines, |more| {
        format!("- ... and {more} more non-completed spec{} in {registry_path}", if more == 1 { "" } else { "s" })
    })
}

/// `head` (when not empty), then one line each for as many `rows` as fit
/// [`MAX_HANDOVER_SPEC_ROWS`] and, past the first, [`MAX_HANDOVER_SPEC_CHARS`], then `more(n)`
/// for the `n` rows left out.
fn capped_rows(head: String, rows: &[String], more: impl FnOnce(usize) -> String) -> String {
    let mut out = head;
    let mut shown = 0;
    for row in rows.iter().take(MAX_HANDOVER_SPEC_ROWS) {
        if shown > 0 && out.chars().count() + 1 + row.chars().count() > MAX_HANDOVER_SPEC_CHARS {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(row);
        shown += 1;
    }
    if rows.len() > shown {
        out.push('\n');
        out.push_str(&more(rows.len() - shown));
    }
    out
}

fn read_bounded_asset(root: &Path, base_dir: &Path, href: &str) -> Option<String> {
    if href.contains("://") || href.starts_with('/') || href.starts_with('\\') || href.contains('\0') {
        return None;
    }
    let clean = href.split(['?', '#']).next()?;
    let canon = fs::canonicalize(base_dir.join(clean)).ok()?;
    if !canon.starts_with(root) || !canon.is_file() {
        return None;
    }
    let meta = fs::metadata(&canon).ok()?;
    if meta.len() as usize > MAX_ASSET_BYTES {
        return None;
    }
    fs::read_to_string(&canon).ok()
}

/// Inlines local relative `spec-styles.css` and `spec-runtime.js` references found inside
/// Specmint HTML specs and injects a restrictive offline CSP for sandboxed `srcDoc` display.
fn inline_local_spec_assets(root: &Path, file_dir: &Path, html: &str) -> String {
    let mut out = html.to_owned();
    for href in ["../assets/spec-styles.css", "./assets/spec-styles.css", "assets/spec-styles.css"] {
        let Some(css) = read_bounded_asset(root, file_dir, href) else { continue };
        let safe_css = css.replace("</style", "<\\/style");
        let inline = format!("<style>\n{safe_css}\n</style>");
        for pat in [
            format!(r#"<link rel="stylesheet" href="{href}">"#),
            format!(r#"<link rel="stylesheet" href="{href}"/>"#),
            format!(r#"<link rel="stylesheet" href="{href}" />"#),
            format!(r#"<link href="{href}" rel="stylesheet">"#),
            format!(r#"<link href="{href}" rel="stylesheet"/>"#),
            format!(r#"<link href="{href}" rel="stylesheet" />"#),
        ] {
            if out.contains(&pat) {
                out = out.replace(&pat, &inline);
            }
        }
    }
    for src in ["../assets/spec-runtime.js", "./assets/spec-runtime.js", "assets/spec-runtime.js"] {
        let Some(js) = read_bounded_asset(root, file_dir, src) else { continue };
        let safe_js = js.replace("</script", "<\\/script");
        let inline = format!("<script>\n{safe_js}\n</script>");
        for pat in [
            format!(r#"<script src="{src}"></script>"#),
            format!(r#"<script defer src="{src}"></script>"#),
            format!(r#"<script src="{src}" defer></script>"#),
        ] {
            if out.contains(&pat) {
                out = out.replace(&pat, &inline);
            }
        }
    }
    if let Some(pos) = out.to_ascii_lowercase().find("<head>") {
        let insert_at = pos + "<head>".len();
        out.insert_str(insert_at, &format!("\n{SPECS_HTML_CSP}"));
    } else {
        out = format!("{SPECS_HTML_CSP}\n{out}");
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeSet;

    use sha2::{Digest, Sha256};

    use super::*;
    use cf_proto::{SpecProgressView, SpecVariant};

    /// SHA-256 over every entry under `dir` in path order: its path, and its bytes, its link
    /// target, or that it is a folder, with its modification time. Links are not followed.
    pub(crate) fn tree_sha256(dir: &Path) -> String {
        fn visit(dir: &Path, rel: &str, hash: &mut Sha256) {
            let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(Result::unwrap).collect();
            entries.sort_by_key(fs::DirEntry::file_name);
            for entry in entries {
                let path = format!("{rel}/{}", entry.file_name().to_string_lossy());
                let meta = fs::symlink_metadata(entry.path()).unwrap();
                hash.update(path.as_bytes());
                hash.update(format!("{:?}", meta.modified().unwrap()).as_bytes());
                if meta.is_symlink() {
                    hash.update(fs::read_link(entry.path()).unwrap().to_string_lossy().as_bytes());
                } else if meta.is_dir() {
                    hash.update(b"dir");
                    visit(&entry.path(), &path, hash);
                } else {
                    hash.update(fs::read(entry.path()).unwrap());
                }
            }
        }
        let mut hash = Sha256::new();
        visit(dir, "", &mut hash);
        format!("{:x}", hash.finalize())
    }

    /// A Specmint folder at `specs` as ConsensFlow 3 left it: a registry, two specs (one paused),
    /// related Markdown, and HTML, CSS, JS and an image beside them.
    pub(crate) fn legacy_fixture(specs: &Path) {
        fs::create_dir_all(specs.join("auth/archive")).unwrap();
        fs::create_dir_all(specs.join("billing")).unwrap();
        fs::create_dir_all(specs.join("assets")).unwrap();
        fs::write(
            specs.join("registry.md"),
            "# Spec Registry\n\n| ID | Title | Status | Priority |\n|---|---|---|---|\n\
             | auth | Auth | active | high |\n| billing | Billing | paused | low |\n",
        )
        .unwrap();
        fs::write(
            specs.join("auth/SPEC.md"),
            "---\nid: auth\ntitle: \"Auth\"\nstatus: active\npriority: high\n---\n\n# Auth\n\n## Overview\n\n\
             Rotate tokens.\n\nSee [research](./research.md).\n\n## Phase 1: Store [completed]\n\n\
             - [x] [A-1] Store tokens.\n\n## Acceptance Criteria\n\n- [x] [AC-1] Tokens rotate.\n\
             - [ ] [AC-2] Old tokens fail.\n",
        )
        .unwrap();
        fs::write(specs.join("auth/research.md"), "# Research\n\nBack to [the spec](./SPEC.md).\n").unwrap();
        fs::write(specs.join("auth/archive/2026-12-01.md"), "# Old notes\n").unwrap();
        fs::write(specs.join("auth/SPEC.html"), "<html></html>").unwrap();
        fs::write(specs.join("assets/spec-styles.css"), "body {}").unwrap();
        fs::write(specs.join("assets/spec-runtime.js"), "run();").unwrap();
        fs::write(specs.join("billing/SPEC.md"), "# Billing\n\n## Objective\n\nMeter usage.\n").unwrap();
        fs::write(specs.join("billing/chart.png"), [0x89, b'P', b'N', b'G']).unwrap();
        fs::write(specs.join(".DS_Store"), [0u8; 4]).unwrap();
    }

    fn reasons(found: &SpecImportFiles) -> Vec<(&str, &str)> {
        found.unsupported.iter().map(|file| (file.path.as_str(), file.reason.as_str())).collect()
    }

    #[test]
    fn a_legacy_scan_reads_markdown_names_every_other_entry_and_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        let specs = proj.join(".specs");
        legacy_fixture(&specs);
        fs::write(specs.join("auth/big.md"), "x".repeat(MAX_IMPORT_FILE_BYTES + 1)).unwrap();
        fs::write(specs.join("auth/latin1.md"), [b'c', b'a', b'f', 0xe9]).unwrap();
        #[cfg(unix)]
        fs::write(specs.join("auth/CON.md"), "device").unwrap();
        fs::write(specs.join("Thumbs.db"), "noise").unwrap();
        // Six folder levels below the root are read; the seventh is not.
        let deep = specs.join("auth/a/b/c/d/e");
        fs::create_dir_all(deep.join("f")).unwrap();
        fs::write(deep.join("in-reach.md"), "# Deep").unwrap();
        fs::write(deep.join("f/too-deep.md"), "# Deeper").unwrap();
        fs::write(proj.join("secret.md"), "outside").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(proj.join("secret.md"), specs.join("auth/escape.md")).unwrap();
            std::os::unix::fs::symlink(specs.join("auth/research.md"), specs.join("auth/inner.md")).unwrap();
        }
        let before = tree_sha256(&proj);

        let found = scan_legacy_specs(&proj, ".specs/").unwrap();
        assert_eq!(tree_sha256(&proj), before, "the scan leaves every byte as it was");
        assert_eq!(found.label, "legacy folder .specs");
        let read: BTreeSet<&str> = found.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(
            read,
            BTreeSet::from([
                "auth/SPEC.md",
                "auth/a/b/c/d/e/in-reach.md",
                "auth/archive/2026-12-01.md",
                "auth/research.md",
                "billing/SPEC.md",
                "registry.md",
            ])
        );
        let mut expected = vec![
            ("assets/spec-runtime.js", "script: not imported, only Markdown (.md) is"),
            ("assets/spec-styles.css", "stylesheet: not imported, only Markdown (.md) is"),
            ("auth/SPEC.html", "HTML file: not imported, only Markdown (.md) is"),
            ("auth/a/b/c/d/e/f/", "nested deeper than 6 levels"),
            ("auth/big.md", "larger than the 512 KiB file limit"),
            ("auth/latin1.md", "not valid UTF-8 text"),
            ("billing/chart.png", "image: not imported, only Markdown (.md) is"),
        ];
        if cfg!(unix) {
            expected.push(("auth/CON.md", "the path uses a reserved Windows device name"));
            expected.push(("auth/escape.md", "symlink escapes specs folder"));
            expected.push(("auth/inner.md", "symbolic link is not imported"));
        }
        let mut got = reasons(&found);
        got.sort();
        expected.sort();
        assert_eq!(got, expected);
        assert_eq!(found.warnings, ["folders nested deeper than 6 levels are not imported"]);
        // Everything but the two OS noise files and the folders is counted as looked at.
        assert_eq!(found.total_files_scanned as usize, read.len() + expected.len() - 1);
    }

    #[test]
    fn a_legacy_folder_outside_the_project_is_refused_and_a_missing_one_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        fs::create_dir_all(&proj).unwrap();

        let missing = scan_legacy_specs(&proj, ".specs").unwrap();
        assert_eq!(missing.warnings, ["legacy specs folder does not exist"]);
        assert!(missing.files.is_empty() && missing.unsupported.is_empty());
        assert_eq!(missing.total_files_scanned, 0);

        for folder in ["../elsewhere", "/abs", "C:/specs", "docs\\specs", "docs/con", "nul.txt", "a:b", ""] {
            assert!(scan_legacy_specs(&proj, folder).is_err(), "{folder:?} must be refused");
        }
        fs::write(proj.join("file.md"), "not a folder").unwrap();
        assert!(scan_legacy_specs(&proj, "file.md").unwrap_err().contains("is not a directory"));
        #[cfg(unix)]
        {
            let outside = tmp.path().join("outside");
            legacy_fixture(&outside);
            std::os::unix::fs::symlink(&outside, proj.join(".specs")).unwrap();
            assert!(scan_legacy_specs(&proj, ".specs").unwrap_err().contains("`.specs` is a symbolic link"));
        }
    }

    /// `T-1746` #5: a specs folder reached through a link is refused even when the link points
    /// inside the project, whether the link is the folder or one above it; nothing is read.
    #[cfg(unix)]
    #[test]
    fn a_legacy_folder_reached_through_a_link_inside_the_project_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        legacy_fixture(&proj.join("real/specs"));
        std::os::unix::fs::symlink(proj.join("real/specs"), proj.join(".specs")).unwrap();
        std::os::unix::fs::symlink(proj.join("real"), proj.join("docs")).unwrap();
        let before = tree_sha256(&proj);

        for (folder, link) in [(".specs", ".specs"), ("docs/specs", "docs"), ("docs/specs/", "docs")] {
            let why = scan_legacy_specs(&proj, folder).unwrap_err();
            assert!(why.contains(&format!("`{link}` is a symbolic link, which an import never follows")), "{why}");
        }
        assert_eq!(tree_sha256(&proj), before);
        // The folder itself, reached without a link, is read.
        assert_eq!(scan_legacy_specs(&proj, "real/specs").unwrap().files.len(), 5);
    }

    #[test]
    fn a_legacy_scan_stops_at_the_file_limit_and_names_where() {
        let tmp = tempfile::tempdir().unwrap();
        let specs = tmp.path().join(".specs");
        fs::create_dir_all(specs.join("many")).unwrap();
        fs::write(specs.join("many/SPEC.md"), "# Many").unwrap();
        for n in 0..MAX_IMPORT_FILES + 5 {
            fs::write(specs.join(format!("many/{n:03}.md")), "x").unwrap();
        }
        let found = scan_legacy_specs(tmp.path(), ".specs").unwrap();
        assert_eq!(found.total_files_scanned as usize, MAX_IMPORT_FILES);
        assert_eq!(found.files.len(), MAX_IMPORT_FILES);
        assert_eq!(reasons(&found), [("many/400.md", "beyond the 400-file import limit: the scan stopped here")]);
        assert_eq!(found.warnings, ["the folder holds more than 400 files: the scan stopped"]);
    }

    #[test]
    fn a_legacy_scan_reads_up_to_the_total_size_limit_and_names_each_file_past_it() {
        let tmp = tempfile::tempdir().unwrap();
        let specs = tmp.path().join(".specs");
        fs::create_dir_all(specs.join("big")).unwrap();
        fs::write(specs.join("big/SPEC.md"), "# Big").unwrap();
        let chunk = "x".repeat(MAX_IMPORT_FILE_BYTES);
        let fitting = MAX_IMPORT_TOTAL_BYTES / MAX_IMPORT_FILE_BYTES - 1;
        for n in 0..fitting + 2 {
            fs::write(specs.join(format!("big/x{n:02}.md")), &chunk).unwrap();
        }
        let found = scan_legacy_specs(tmp.path(), ".specs").unwrap();
        assert_eq!(found.files.len(), fitting + 1, "SPEC.md and the chunks that fit");
        assert!(found.files.iter().map(|file| file.content.len()).sum::<usize>() <= MAX_IMPORT_TOTAL_BYTES);
        let past = [format!("big/x{fitting:02}.md"), format!("big/x{:02}.md", fitting + 1)];
        let expected: Vec<_> =
            past.iter().map(|path| (path.as_str(), "beyond the 16 MiB total import limit")).collect();
        assert_eq!(reasons(&found), expected);
        assert_eq!(found.warnings, ["the folder holds more than 16 MiB of Markdown: the rest is not imported"]);
        assert_eq!(found.total_files_scanned as usize, fitting + 3);
    }

    #[test]
    fn lists_tree_reads_markdown_and_inlines_html_assets_safely() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        let specs = proj.join(".specs");
        fs::create_dir_all(specs.join("assets")).unwrap();
        fs::create_dir_all(specs.join("auth")).unwrap();
        fs::write(specs.join("registry.md"), "| Spec | Status |\n").unwrap();
        fs::write(specs.join("assets/spec-styles.css"), "body { color: white; }").unwrap();
        fs::write(specs.join("assets/spec-runtime.js"), "window.__ok = true;").unwrap();
        fs::write(
            specs.join("auth/SPEC.html"),
            "<!doctype html><html><head><link rel=\"stylesheet\" href=\"../assets/spec-styles.css\"></head><body><h1>Auth</h1><script src=\"../assets/spec-runtime.js\"></script></body></html>",
        )
        .unwrap();

        let eff = EffectiveSpecs { on: true, folder: ".specs".to_owned(), variant: SpecVariant::CoreHtml };
        let tree = read_specs_tree(&proj, eff).unwrap();
        assert!(tree.exists);
        assert_eq!(tree.entries[0].name, "registry.md");
        assert_eq!(tree.entries[1].name, "auth");
        assert_eq!(tree.entries[2].name, "assets");

        let html = read_specs_file(&proj, ".specs", "auth/SPEC.html").unwrap();
        assert!(html.is_html);
        let rendered = html.rendered_html.expect("inlined html");
        assert!(rendered.contains("Content-Security-Policy"));
        assert!(rendered.contains("body { color: white; }"));
        assert!(rendered.contains("window.__ok = true;"));

        assert!(read_specs_file(&proj, ".specs", "../secret.txt").is_err());

        fs::write(specs.join("auth/wireframe.png"), [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]).unwrap();
        let img = read_specs_file(&proj, ".specs", "auth/wireframe.png").unwrap();
        assert_eq!(img.image_mime.as_deref(), Some("image/png"));
        assert!(img.image_base64.is_some());
        assert_eq!(img.size, 8);
    }

    #[test]
    fn active_specs_summary_filters_completed_prioritizes_active_and_caps_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        let specs = proj.join(".specs");
        fs::create_dir_all(&specs).unwrap();
        let mut table = String::from(
            "# Spec Registry\n\n| ID | Title | Status | Priority | Progress | Updated |\n|---|---|---|---|---|---|\n",
        );
        table.push_str("| old-done | Finished work | completed | high | 5/5 | 2026-12-01 |\n");
        table.push_str("| paused-one | Paused feature | paused | medium | 2/6 | 2026-12-10 |\n");
        table.push_str("| live-spec | Switch and context handover | active | high | 1/4 | 2026-12-16 |\n");
        for i in 0..10 {
            table.push_str(&format!("| extra-{i} | Extra item {i} | paused | low | 0/2 | 2026-12-15 |\n"));
        }
        fs::write(specs.join("registry.md"), &table).unwrap();

        let off = EffectiveSpecs { on: false, folder: ".specs".to_owned(), variant: SpecVariant::Core };
        assert_eq!(read_active_specs_summary(&proj, &off), None);

        let on = EffectiveSpecs { on: true, folder: ".specs".to_owned(), variant: SpecVariant::Core };
        let summary = read_active_specs_summary(&proj, &on).expect("summary");
        assert!(summary.starts_with("Registry: .specs/registry.md\n"), "{summary}");
        assert!(!summary.contains("old-done"), "completed specs must be omitted: {summary}");
        let live_pos = summary.find("live-spec (active, 1/4): Switch and context handover").expect("active spec");
        let paused_pos = summary.find("paused-one (paused, 2/6): Paused feature").expect("paused spec");
        assert!(live_pos < paused_pos, "active specs must precede paused specs: {summary}");
        assert!(summary.contains("more non-completed spec"), "must bound and report overflow: {summary}");

        // Missing registry returns None without error.
        fs::remove_file(specs.join("registry.md")).unwrap();
        assert_eq!(read_active_specs_summary(&proj, &on), None);
    }

    #[test]
    fn native_specs_summary_lists_active_then_paused_by_priority_and_caps_rows() {
        use NativeSpecPriority::{High, Low, Medium};
        use NativeSpecStatus::{Active, Archived, Completed, Paused};
        let spec = |slug: &str, status, priority, title: &str| NativeSpecSummary {
            slug: slug.to_owned(),
            title: title.to_owned(),
            status,
            priority,
            objective: String::new(),
            progress: SpecProgressView {
                criteria_total: 4,
                criteria_accepted: 1,
                tasks_total: 3,
                tasks_finished: 2,
                ..SpecProgressView::default()
            },
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        assert_eq!(native_specs_summary(&[]), None);
        let closed = [spec("shipped", Completed, High, "Shipped"), spec("shelved", Archived, High, "Shelved")];
        assert_eq!(native_specs_summary(&closed), None, "completed and archived specs are left out");

        let mut specs = vec![
            spec("paused-high", Paused, High, "Paused\n  work"),
            spec("active-low", Active, Low, "Low"),
            spec("shipped", Completed, High, "Shipped"),
            spec("active-high", Active, High, &"x".repeat(200)),
        ];
        specs.extend((0..10).map(|i| spec(&format!("extra-{i}"), Paused, Medium, "Extra")));
        let summary = native_specs_summary(&specs).expect("summary");
        let lines: Vec<&str> = summary.lines().collect();
        let long_title = format!("{}…", "x".repeat(MAX_HANDOVER_SPEC_TITLE_CHARS - 1));
        assert_eq!(lines[0], format!("- active-high [active · high] (1/4 criteria, 2/3 tasks): {long_title}"));
        assert_eq!(lines[1], "- active-low [active · low] (1/4 criteria, 2/3 tasks): Low");
        assert_eq!(lines[2], "- paused-high [paused · high] (1/4 criteria, 2/3 tasks): Paused work");
        assert_eq!(lines[3], "- extra-0 [paused · medium] (1/4 criteria, 2/3 tasks): Extra");
        assert_eq!(lines.len(), MAX_HANDOVER_SPEC_ROWS + 1, "{summary}");
        assert_eq!(lines[MAX_HANDOVER_SPEC_ROWS], "- ... and 5 more active or paused specs");
        assert!(!summary.contains("shipped"), "{summary}");
    }
}
