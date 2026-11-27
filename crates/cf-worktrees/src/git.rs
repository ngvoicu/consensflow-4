use std::path::Path;
use std::process::Command;

use cf_proto::{FileChange, FileChangeKind};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum WorktreeError {
    #[error("git command failed ({cmd}): {stderr}")]
    Git { cmd: String, stderr: String },
    #[error("project folder is not on a named git branch (detached HEAD)")]
    DetachedHead,
    #[error("invalid path or identifier: {0}")]
    InvalidPath(String),
    #[error("worktree carry limit exceeded: {0}")]
    CarryLimit(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEntry {
    pub x: char,
    pub y: char,
    pub path: String,
}

impl StatusEntry {
    pub fn is_untracked(&self) -> bool {
        self.x == '?' && self.y == '?'
    }

    pub fn is_ignored(&self) -> bool {
        self.x == '!' && self.y == '!'
    }

    pub fn change_kind(&self) -> FileChangeKind {
        if self.is_untracked() {
            FileChangeKind::Untracked
        } else if self.x == 'D' || self.y == 'D' {
            FileChangeKind::Deleted
        } else if self.x == 'A' || self.y == 'A' {
            FileChangeKind::Added
        } else if self.x == 'R' || self.y == 'R' {
            FileChangeKind::Renamed
        } else {
            FileChangeKind::Modified
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeDryRun {
    Clean { tree_oid: String },
    Conflict { paths: Vec<String>, details: String },
}

pub fn run_git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, WorktreeError> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(WorktreeError::Git {
            cmd: format!("git {}", args.join(" ")),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        })
    }
}

pub fn run_git_text(dir: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let bytes = run_git(dir, args)?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}

pub fn rev_parse_head(dir: &Path) -> Result<String, WorktreeError> {
    run_git_text(dir, &["rev-parse", "HEAD"])
}

pub fn rev_parse_ref(dir: &Path, reference: &str) -> Result<String, WorktreeError> {
    run_git_text(dir, &["rev-parse", "--verify", reference])
}

pub fn current_branch(dir: &Path) -> Result<String, WorktreeError> {
    let name = run_git_text(dir, &["symbolic-ref", "--short", "HEAD"])
        .map_err(|_| WorktreeError::DetachedHead)?;
    if name.is_empty() {
        return Err(WorktreeError::DetachedHead);
    }
    Ok(name)
}

pub fn is_tracked(dir: &Path, rel_path: &str) -> bool {
    let out = Command::new("git")
        .args(["ls-files", "--error-unmatch", "--", rel_path])
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output();
    matches!(out, Ok(o) if o.status.success())
}

pub fn status_porcelain_z(
    dir: &Path,
    include_ignored: bool,
) -> Result<Vec<StatusEntry>, WorktreeError> {
    let mut args = vec!["status", "--porcelain=v1", "-z", "-uall"];
    if include_ignored {
        args.push("--ignored");
    }
    let raw = run_git(dir, &args)?;
    let mut entries = Vec::new();
    let mut iter = raw.split(|&b| b == 0);
    while let Some(rec) = iter.next() {
        if rec.len() < 4 {
            continue;
        }
        let x = rec[0] as char;
        let y = rec[1] as char;
        let path = String::from_utf8_lossy(&rec[3..]).to_string();
        if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            let _ = iter.next();
        }
        entries.push(StatusEntry { x, y, path });
    }
    Ok(entries)
}

pub fn merge_tree_dry_run(
    repo_dir: &Path,
    base_oid: &str,
    branch_oid: &str,
) -> Result<MergeDryRun, WorktreeError> {
    let out = Command::new("git")
        .args(["merge-tree", "--write-tree", "--name-only", base_oid, branch_oid])
        .current_dir(repo_dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    match out.status.code() {
        Some(0) => {
            let tree_oid = stdout.lines().next().unwrap_or_default().trim().to_owned();
            Ok(MergeDryRun::Clean { tree_oid })
        }
        Some(1) => {
            let mut paths = Vec::new();
            let mut lines = stdout.lines();
            let _tree_line = lines.next();
            for line in lines {
                if line.is_empty() {
                    break;
                }
                paths.push(line.to_owned());
            }
            Ok(MergeDryRun::Conflict {
                paths,
                details: stdout.trim().to_owned(),
            })
        }
        _ => Err(WorktreeError::Git {
            cmd: format!("git merge-tree --write-tree {base_oid} {branch_oid}"),
            stderr,
        }),
    }
}

pub fn diff_tree_paths(
    repo_dir: &Path,
    from_oid: &str,
    to_oid: &str,
) -> Result<Vec<String>, WorktreeError> {
    let raw = run_git(
        repo_dir,
        &["diff-tree", "-r", "--no-commit-id", "--name-only", "-z", from_oid, to_oid],
    )?;
    Ok(raw
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).to_string())
        .collect())
}

pub fn diff_name_status(
    dir: &Path,
    base_commit: &str,
) -> Result<Vec<FileChange>, WorktreeError> {
    let raw = run_git(dir, &["diff", "--name-status", "-z", base_commit])?;
    let mut parts = raw.split(|&b| b == 0).filter(|s| !s.is_empty());
    let mut out = Vec::new();
    while let Some(status_bytes) = parts.next() {
        let status = String::from_utf8_lossy(status_bytes);
        let first = status.chars().next().unwrap_or('M');
        let kind = match first {
            'A' => FileChangeKind::Added,
            'D' => FileChangeKind::Deleted,
            'R' | 'C' => FileChangeKind::Renamed,
            _ => FileChangeKind::Modified,
        };
        let path = if matches!(first, 'R' | 'C') {
            let _old = parts.next();
            parts.next()
        } else {
            parts.next()
        };
        if let Some(p) = path {
            out.push(FileChange {
                path: String::from_utf8_lossy(p).to_string(),
                kind,
            });
        }
    }
    Ok(out)
}

pub fn is_ancestor(repo_dir: &Path, ancestor_ref: &str, descendant_ref: &str) -> bool {
    let out = Command::new("git")
        .args(["merge-base", "--is-ancestor", ancestor_ref, descendant_ref])
        .current_dir(repo_dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output();
    matches!(out, Ok(o) if o.status.success())
}

pub fn stage_individual_paths(dir: &Path, paths: &[String]) -> Result<(), WorktreeError> {
    if paths.is_empty() {
        return Ok(());
    }
    // Never invoke `git add -A`: tracked `.gitignore` negations can leak carried secrets.
    let mut cmd = Command::new("git");
    cmd.arg("add").arg("--");
    for p in paths {
        cmd.arg(p);
    }
    let out = cmd
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(WorktreeError::Git {
            cmd: "git add -- <paths>".to_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        })
    }
}

pub fn commit_staged(dir: &Path, message: &str) -> Result<(), WorktreeError> {
    let first = Command::new("git")
        .args(["commit", "-m", message])
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    if first.status.success() {
        return Ok(());
    }
    let retry = Command::new("git")
        .args([
            "-c",
            "user.name=ConsensFlow 4",
            "-c",
            "user.email=consensflow4@local",
            "commit",
            "-m",
            message,
        ])
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    if retry.status.success() {
        Ok(())
    } else {
        Err(WorktreeError::Git {
            cmd: "git commit".to_owned(),
            stderr: String::from_utf8_lossy(&retry.stderr).trim().to_owned(),
        })
    }
}

pub fn merge_branch_no_ff(
    repo_dir: &Path,
    branch: &str,
    message: &str,
) -> Result<String, WorktreeError> {
    let first = Command::new("git")
        .args(["merge", "--no-ff", "-m", message, branch])
        .current_dir(repo_dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    if first.status.success() {
        return rev_parse_head(repo_dir);
    }
    let retry = Command::new("git")
        .args([
            "-c",
            "user.name=ConsensFlow 4",
            "-c",
            "user.email=consensflow4@local",
            "merge",
            "--no-ff",
            "-m",
            message,
            branch,
        ])
        .current_dir(repo_dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    if retry.status.success() {
        rev_parse_head(repo_dir)
    } else {
        Err(WorktreeError::Git {
            cmd: format!("git merge --no-ff {branch}"),
            stderr: String::from_utf8_lossy(&retry.stderr).trim().to_owned(),
        })
    }
}
