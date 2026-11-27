use std::path::Path;

use cf_process::{Finished, Program};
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

/// Runs git in `dir` to its end. Every git this crate starts goes through here, and so
/// through cf-process; git is never left waiting for someone to type.
fn git(dir: &Path, args: &[&str]) -> std::io::Result<Finished> {
    Program::new("git")
        .args(args.iter().copied())
        .cwd(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
}

fn said(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

pub fn run_git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, WorktreeError> {
    let out = git(dir, args)?;
    if out.success() {
        Ok(out.stdout)
    } else {
        Err(WorktreeError::Git {
            cmd: format!("git {}", args.join(" ")),
            stderr: said(&out.stderr),
        })
    }
}

/// The largest new file whose content is shown in a diff.
const MAX_NEW_FILE_SHOWN: u64 = 256 * 1024;

/// A file that is new and in no commit, as a patch that adds it. A file too large to read
/// through is named with its size instead.
pub fn new_file_patch(dir: &Path, rel_path: &str) -> Result<String, WorktreeError> {
    let size = std::fs::metadata(dir.join(rel_path)).map(|meta| meta.len()).unwrap_or(0);
    if size > MAX_NEW_FILE_SHOWN {
        return Ok(format!(
            "new file {rel_path}: {size} bytes, too large to show here\n"
        ));
    }
    // Comparing with nothing, git ends with 1 when there is a difference: that is the answer,
    // not a failure.
    let args = ["diff", "--no-index", "--no-color", "--", "/dev/null", rel_path];
    let out = git(dir, &args)?;
    if out.code == Some(0) || out.code == Some(1) {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(WorktreeError::Git {
            cmd: format!("git {}", args.join(" ")),
            stderr: said(&out.stderr),
        })
    }
}

pub fn run_git_text(dir: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let bytes = run_git(dir, args)?;
    Ok(said(&bytes))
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
    matches!(
        git(dir, &["ls-files", "--error-unmatch", "--", rel_path]),
        Ok(out) if out.success()
    )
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
    let out = git(
        repo_dir,
        &["merge-tree", "--write-tree", "--name-only", base_oid, branch_oid],
    )?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    match out.code {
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
            stderr: said(&out.stderr),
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

/// Whether the project's own ignore rules cover this path.
pub fn is_ignored(repo_dir: &Path, rel_path: &str) -> bool {
    matches!(
        git(repo_dir, &["check-ignore", "-q", "--", rel_path]),
        Ok(out) if out.success()
    )
}

pub fn is_ancestor(repo_dir: &Path, ancestor_ref: &str, descendant_ref: &str) -> bool {
    matches!(
        git(
            repo_dir,
            &["merge-base", "--is-ancestor", ancestor_ref, descendant_ref],
        ),
        Ok(out) if out.success()
    )
}

pub fn stage_individual_paths(dir: &Path, paths: &[String]) -> Result<(), WorktreeError> {
    if paths.is_empty() {
        return Ok(());
    }
    // Never invoke `git add -A`: tracked `.gitignore` negations can leak carried secrets.
    let mut args: Vec<&str> = vec!["add", "--"];
    args.extend(paths.iter().map(String::as_str));
    let out = git(dir, &args)?;
    if out.success() {
        Ok(())
    } else {
        Err(WorktreeError::Git {
            cmd: "git add -- <paths>".to_owned(),
            stderr: said(&out.stderr),
        })
    }
}

/// The name a commit is made under when the person's git has none set.
const FALLBACK_IDENTITY: [&str; 4] = [
    "-c",
    "user.name=ConsensFlow 4",
    "-c",
    "user.email=consensflow4@local",
];

pub fn commit_staged(dir: &Path, message: &str) -> Result<(), WorktreeError> {
    if git(dir, &["commit", "-m", message])?.success() {
        return Ok(());
    }
    let mut args: Vec<&str> = FALLBACK_IDENTITY.to_vec();
    args.extend(["commit", "-m", message]);
    let retry = git(dir, &args)?;
    if retry.success() {
        Ok(())
    } else {
        Err(WorktreeError::Git {
            cmd: "git commit".to_owned(),
            stderr: said(&retry.stderr),
        })
    }
}

/// Every path that any commit after `base`, up to `head`, added, changed or removed. A file
/// that one commit added and a later one removed is in no tree at either end, and is named
/// here: the commit that added it is still part of the history.
pub fn paths_in_commits(
    repo_dir: &Path,
    base: &str,
    head: &str,
) -> Result<Vec<String>, WorktreeError> {
    let range = format!("{base}..{head}");
    let raw = run_git(
        repo_dir,
        &["log", "-m", "--pretty=format:", "--name-only", "-z", &range],
    )?;
    // Names end with a NUL. Between two commits git puts one new line, in front of the next
    // commit's first name; a new line anywhere else is part of a name.
    let mut paths: Vec<String> = raw
        .split(|&b| b == 0)
        .map(|name| name.strip_prefix(b"\n").unwrap_or(name))
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).to_string())
        .collect();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// Makes the merge commit of `ours` and `theirs`, with `tree` as what it holds, beside the
/// checkout: no file and no branch is touched. Gives its id.
pub fn commit_merge(
    repo_dir: &Path,
    tree: &str,
    ours: &str,
    theirs: &str,
    message: &str,
) -> Result<String, WorktreeError> {
    let made = ["commit-tree", tree, "-p", ours, "-p", theirs, "-m", message];
    let first = git(repo_dir, &made)?;
    let done = if first.success() {
        first
    } else {
        // No name set for commits: the same fallback as for a copy's leftover changes.
        let mut args: Vec<&str> = FALLBACK_IDENTITY.to_vec();
        args.extend(made);
        git(repo_dir, &args)?
    };
    if done.success() {
        Ok(String::from_utf8_lossy(&done.stdout).trim().to_owned())
    } else {
        Err(WorktreeError::Git {
            cmd: "git commit-tree".to_owned(),
            stderr: said(&done.stderr),
        })
    }
}

/// Steps the checkout forward onto `commit`, which must come after what is checked out. Git
/// itself refuses when the step would write over a file of the person's that is in no
/// commit, ignored or not, and when the checkout has moved on since `commit` was made: for
/// a step forward, unlike for a real merge, `--no-overwrite-ignore` is kept to.
pub fn step_onto(repo_dir: &Path, commit: &str) -> Result<(), WorktreeError> {
    let out = git(
        repo_dir,
        &["merge", "--ff-only", "--no-overwrite-ignore", commit],
    )?;
    if out.success() {
        Ok(())
    } else {
        Err(WorktreeError::Git {
            cmd: format!("git merge --ff-only {commit}"),
            stderr: said(&out.stderr),
        })
    }
}

