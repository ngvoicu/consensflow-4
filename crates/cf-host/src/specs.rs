//! Safe host-side reading of a project's Specmint folder (`SpecsTree` and `SpecsFile`).
//!
//! Canonicalizes the project directory and specs folder, rejects symlink escapes outside the
//! specs folder, bounds recursion depth and entry count, caps file reads at 512 KiB, and
//! prepares self-contained `rendered_html` with local `assets/spec-styles.css` and
//! `assets/spec-runtime.js` inlined + strict CSP for sandboxed `srcDoc` previewing over both
//! local and remote SSH host connections.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use cf_proto::{check_specs_folder, EffectiveSpecs, SpecEntry, SpecsFileView, SpecsTreeView};

const MAX_DEPTH: usize = 6;
const MAX_ENTRIES: usize = 400;
const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_ASSET_BYTES: usize = 512 * 1024;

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
mod tests {
    use super::*;
    use cf_proto::SpecVariant;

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
}
