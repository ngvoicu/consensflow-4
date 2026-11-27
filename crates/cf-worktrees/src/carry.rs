use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path};
use std::process::Command;

use crate::git::{self, WorktreeError};

pub const MAX_CARRY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_CARRY_ENTRIES: usize = 50_000;

const DEFAULT_HARNESS_PATHS: &[&str] = &[
    ".claude/settings.local.json",
    ".mcp.json",
    ".pi",
    ".codex",
    ".agents",
    ".devin",
    ".cognition",
    "CLAUDE.md",
    "AGENTS.md",
];

pub fn normalize_rel(raw: &str) -> Result<String, WorktreeError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(WorktreeError::InvalidPath("empty carry path".to_owned()));
    }
    let p = Path::new(trimmed);
    let mut parts = Vec::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => parts.push(seg.to_string_lossy().to_string()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(WorktreeError::InvalidPath(format!(
                    "unsafe relative path: {raw}"
                )));
            }
        }
    }
    if parts.is_empty() {
        return Err(WorktreeError::InvalidPath(format!(
            "empty normalized path: {raw}"
        )));
    }
    Ok(parts.join("/"))
}

pub fn is_carried(rel_path: &str, carried_paths: &[String]) -> bool {
    let clean = rel_path.trim_end_matches('/');
    carried_paths.iter().any(|carried| {
        let c = carried.trim_end_matches('/');
        clean == c
            || clean
                .strip_prefix(c)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

pub fn discover_carry_paths(project_dir: &Path) -> Result<Vec<String>, WorktreeError> {
    let mut candidates: BTreeSet<String> = BTreeSet::new();

    for &rel in DEFAULT_HARNESS_PATHS {
        let full = project_dir.join(rel);
        if full.exists() && !git::is_tracked(project_dir, rel) {
            candidates.insert(rel.to_owned());
        }
    }

    let include_file = project_dir.join(".worktreeinclude");
    if include_file.is_file() {
        let content = fs::read_to_string(&include_file)?;
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let norm = normalize_rel(trimmed)?;
            let full = project_dir.join(&norm);
            if full.exists() && !git::is_tracked(project_dir, &norm) {
                candidates.insert(norm);
            }
        }
    }

    Ok(candidates.into_iter().collect())
}

pub fn copy_carried_paths(
    project_dir: &Path,
    worktree_dir: &Path,
    paths: &[String],
) -> Result<Vec<String>, WorktreeError> {
    let mut total_bytes: u64 = 0;
    let mut total_entries: usize = 0;
    let mut carried = Vec::new();

    for rel in paths {
        let src = project_dir.join(rel);
        let dst = worktree_dir.join(rel);
        if !src.exists() || dst.exists() {
            continue;
        }
        measure_tree(&src, &mut total_bytes, &mut total_entries)?;
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        clone_or_copy(&src, &dst)?;
        carried.push(rel.clone());
    }

    if !carried.is_empty() {
        write_worktree_excludes(worktree_dir, &carried)?;
    }

    Ok(carried)
}

pub fn remove_carried_paths(
    worktree_dir: &Path,
    carried_paths: &[String],
) -> Result<(), WorktreeError> {
    for rel in carried_paths {
        let norm = normalize_rel(rel)?;
        let target = worktree_dir.join(&norm);
        if !target.exists() {
            continue;
        }
        if target.is_dir() {
            fs::remove_dir_all(&target)?;
        } else {
            fs::remove_file(&target)?;
        }
    }
    Ok(())
}

fn measure_tree(
    path: &Path,
    total_bytes: &mut u64,
    total_entries: &mut usize,
) -> Result<(), WorktreeError> {
    let meta = fs::symlink_metadata(path)?;
    *total_entries = total_entries.saturating_add(1);
    if *total_entries > MAX_CARRY_ENTRIES {
        return Err(WorktreeError::CarryLimit(format!(
            "exceeded {MAX_CARRY_ENTRIES} entries while preparing worktree"
        )));
    }
    if meta.is_file() {
        *total_bytes = total_bytes.saturating_add(meta.len());
        if *total_bytes > MAX_CARRY_BYTES {
            return Err(WorktreeError::CarryLimit(format!(
                "exceeded {MAX_CARRY_BYTES} bytes while preparing worktree"
            )));
        }
        return Ok(());
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            measure_tree(&entry.path(), total_bytes, total_entries)?;
        }
    }
    Ok(())
}

fn clone_or_copy(src: &Path, dst: &Path) -> Result<(), WorktreeError> {
    #[cfg(target_os = "macos")]
    {
        // Prefer instant APFS copy-on-write clone; fall back cleanly if cross-volume or non-APFS.
        let status = Command::new("/bin/cp")
            .args(["-cR"])
            .arg(src)
            .arg(dst)
            .status();
        if matches!(status, Ok(s) if s.success()) {
            return Ok(());
        }
    }
    copy_recursive(src, dst)
}

fn copy_recursive(src: &Path, dst: &Path) -> Result<(), WorktreeError> {
    let meta = fs::symlink_metadata(src)?;
    if meta.is_file() {
        fs::copy(src, dst)?;
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

fn write_worktree_excludes(
    worktree_dir: &Path,
    carried_paths: &[String],
) -> Result<(), WorktreeError> {
    let exclude_rel = git::run_git_text(worktree_dir, &["rev-parse", "--git-path", "info/exclude"])?;
    let exclude_path = if Path::new(&exclude_rel).is_absolute() {
        Path::new(&exclude_rel).to_path_buf()
    } else {
        worktree_dir.join(exclude_rel)
    };
    if let Some(parent) = exclude_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut existing = fs::read_to_string(&exclude_path).unwrap_or_default();
    if !existing.is_empty() && !existing.ends_with('\n') {
        existing.push('\n');
    }
    for rel in carried_paths {
        let pattern = format!("/{rel}");
        if !existing.lines().any(|l| l == pattern) {
            existing.push_str(&pattern);
            existing.push('\n');
        }
    }
    fs::write(exclude_path, existing)?;
    Ok(())
}
