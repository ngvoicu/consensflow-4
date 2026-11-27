use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use cf_proto::{AcceptOutcome, FileChange, FileChangeKind, RemoveOutcome, WorktreeDiff, WorktreeRecord};

use crate::carry;
use crate::git::{self, MergeDryRun, WorktreeError};

pub struct WorktreeManager {
    copies_root: PathBuf,
}

impl WorktreeManager {
    pub fn new(copies_root: impl Into<PathBuf>) -> Self {
        Self {
            copies_root: copies_root.into(),
        }
    }

    pub fn copies_root(&self) -> &Path {
        &self.copies_root
    }

    pub fn create_copy(
        &self,
        project_dir: &Path,
        project_slug: &str,
        task_id: &str,
        base_ref: Option<&str>,
    ) -> Result<WorktreeRecord, WorktreeError> {
        let slug = sanitize_segment(project_slug)?;
        let tid = sanitize_segment(task_id)?;
        let branch = format!("cf4/{tid}");
        let copy_path = self.copies_root.join(&slug).join(&tid);
        if let Some(parent) = copy_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let base_commit = match base_ref {
            Some(r) => git::rev_parse_ref(project_dir, r)?,
            None => git::rev_parse_head(project_dir)?,
        };

        let carry_candidates = carry::discover_carry_paths(project_dir)?;
        let uncopied_main_changes = git::status_porcelain_z(project_dir, false)?
            .into_iter()
            .filter(|e| !carry::is_carried(&e.path, &carry_candidates))
            .map(|e| e.path)
            .collect();

        let copy_str = copy_path.to_string_lossy().to_string();
        git::run_git(
            project_dir,
            &["worktree", "add", "-b", &branch, &copy_str, &base_commit],
        )?;

        let carried_paths = carry::copy_carried_paths(project_dir, &copy_path, &carry_candidates)?;

        Ok(WorktreeRecord {
            task_id: tid,
            path: copy_str,
            branch,
            base_commit,
            carried_paths,
            uncopied_main_changes,
        })
    }

    pub fn recreate_copy(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
    ) -> Result<Vec<String>, WorktreeError> {
        let copy_path = Path::new(&record.path);
        if !copy_path.exists() {
            if let Some(parent) = copy_path.parent() {
                fs::create_dir_all(parent)?;
            }
            git::run_git(
                project_dir,
                &["worktree", "add", &record.path, &record.branch],
            )?;
        }
        let carry_candidates = carry::discover_carry_paths(project_dir)?;
        carry::copy_carried_paths(project_dir, copy_path, &carry_candidates)
    }

    pub fn diff_worktree(&self, record: &WorktreeRecord) -> Result<WorktreeDiff, WorktreeError> {
        let copy_path = Path::new(&record.path);
        let mut by_path: BTreeMap<String, FileChangeKind> = BTreeMap::new();

        for change in git::diff_name_status(copy_path, &record.base_commit)? {
            if !carry::is_carried(&change.path, &record.carried_paths) {
                by_path.insert(change.path, change.kind);
            }
        }
        for entry in git::status_porcelain_z(copy_path, false)? {
            if entry.is_untracked() && !carry::is_carried(&entry.path, &record.carried_paths) {
                by_path.insert(entry.path, FileChangeKind::Untracked);
            }
        }

        let files: Vec<FileChange> = by_path
            .into_iter()
            .map(|(path, kind)| FileChange { path, kind })
            .collect();

        let tracked_paths: Vec<&str> = files
            .iter()
            .filter(|f| f.kind != FileChangeKind::Untracked)
            .map(|f| f.path.as_str())
            .collect();

        let patch = if tracked_paths.is_empty() {
            String::new()
        } else {
            let mut args = vec!["diff", &record.base_commit, "--"];
            args.extend(tracked_paths);
            let bytes = git::run_git(copy_path, &args)?;
            String::from_utf8_lossy(&bytes).to_string()
        };

        Ok(WorktreeDiff {
            task_id: record.task_id.clone(),
            branch: record.branch.clone(),
            base_commit: record.base_commit.clone(),
            files,
            patch,
        })
    }

    pub fn accept_copy(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
        task_title: &str,
    ) -> Result<AcceptOutcome, WorktreeError> {
        let copy_path = Path::new(&record.path);

        // 1. Commit any non-carried changes inside the copy by staging individual paths (NEVER `git add -A`).
        let status = git::status_porcelain_z(copy_path, false)?;
        let to_stage: Vec<String> = status
            .into_iter()
            .filter(|e| !carry::is_carried(&e.path, &record.carried_paths))
            .map(|e| e.path)
            .collect();

        let committed_leftovers = if !to_stage.is_empty() {
            git::stage_individual_paths(copy_path, &to_stage)?;
            let commit_msg = format!("{}: {task_title}", record.task_id);
            git::commit_staged(copy_path, &commit_msg)?;
            true
        } else {
            false
        };

        // 2. Verify project folder is on a named branch and record expected HEAD.
        let _branch = git::current_branch(project_dir)?;
        let expected_head = git::rev_parse_head(project_dir)?;
        let copy_head = git::rev_parse_head(copy_path)?;

        // 3. Dry-run merge with `git merge-tree --write-tree` without touching the project folder.
        let merged_tree = match git::merge_tree_dry_run(project_dir, &expected_head, &copy_head)? {
            MergeDryRun::Clean { tree_oid } => tree_oid,
            MergeDryRun::Conflict { paths, details } => {
                return Ok(AcceptOutcome::Conflict {
                    conflicting_paths: paths,
                    message: details,
                });
            }
        };

        // 4. Refuse if merging would overwrite any untracked or ignored file in the project folder.
        let merge_touched: HashSet<String> =
            git::diff_tree_paths(project_dir, &expected_head, &merged_tree)?
                .into_iter()
                .collect();
        let main_untracked_or_ignored = git::status_porcelain_z(project_dir, true)?;
        let collisions: Vec<String> = main_untracked_or_ignored
            .into_iter()
            .filter(|e| (e.is_untracked() || e.is_ignored()) && merge_touched.contains(&e.path))
            .map(|e| e.path)
            .collect();
        if !collisions.is_empty() {
            return Ok(AcceptOutcome::BlockedByMainFiles {
                message: format!(
                    "merge would overwrite untracked or ignored project files: {}",
                    collisions.join(", ")
                ),
                paths: collisions,
            });
        }

        // 5. Re-verify project HEAD did not move between dry-run and actual merge.
        let actual_head = git::rev_parse_head(project_dir)?;
        if actual_head != expected_head {
            return Ok(AcceptOutcome::HeadMoved {
                expected: expected_head,
                actual: actual_head,
            });
        }

        // 6. Execute real merge via git itself.
        let merge_msg = format!("Merge {} ({}: {task_title})", record.branch, record.task_id);
        let merged_commit = git::merge_branch_no_ff(project_dir, &record.branch, &merge_msg)?;
        Ok(AcceptOutcome::Merged {
            merged_commit,
            committed_leftovers,
        })
    }

    pub fn remove_copy(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
    ) -> Result<RemoveOutcome, WorktreeError> {
        let copy_path = Path::new(&record.path);
        if !copy_path.exists() {
            return Ok(RemoveOutcome::Removed);
        }

        if !git::is_ancestor(project_dir, &record.branch, "HEAD") {
            return Ok(RemoveOutcome::Kept {
                explanation: format!(
                    "branch {} is not yet merged into the project branch",
                    record.branch
                ),
                blocking_paths: Vec::new(),
            });
        }

        // Check both uncommitted changes AND non-carried ignored files (`git worktree remove` deletes ignored files silently).
        let dirty_or_ignored: Vec<String> = git::status_porcelain_z(copy_path, true)?
            .into_iter()
            .filter(|e| !carry::is_carried(&e.path, &record.carried_paths))
            .map(|e| e.path)
            .collect();
        if !dirty_or_ignored.is_empty() {
            return Ok(RemoveOutcome::Kept {
                explanation:
                    "worktree has uncommitted changes or non-carried ignored files; kept for safety"
                        .to_owned(),
                blocking_paths: dirty_or_ignored,
            });
        }

        carry::remove_carried_paths(copy_path, &record.carried_paths)?;
        git::run_git(project_dir, &["worktree", "remove", &record.path])?;
        let _ = git::run_git(project_dir, &["branch", "-d", &record.branch]);
        Ok(RemoveOutcome::Removed)
    }
}

fn sanitize_segment(raw: &str) -> Result<String, WorktreeError> {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." || cleaned.contains("..") {
        return Err(WorktreeError::InvalidPath(format!(
            "invalid path segment: {raw}"
        )));
    }
    Ok(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_repo(dir: &Path) {
        git::run_git(dir, &["init", "-b", "main"]).unwrap();
        fs::write(dir.join("README.md"), "# demo\n").unwrap();
        fs::write(dir.join("app.txt"), "line1\nline2\n").unwrap();
        git::stage_individual_paths(dir, &["README.md".into(), "app.txt".into()]).unwrap();
        git::commit_staged(dir, "initial").unwrap();
    }

    #[test]
    fn happy_path_create_diff_accept_and_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        assert_eq!(rec.branch, "cf4/T-1");
        assert!(Path::new(&rec.path).is_dir());

        fs::write(Path::new(&rec.path).join("app.txt"), "line1\nchanged\n").unwrap();
        fs::write(Path::new(&rec.path).join("new.txt"), "hello\n").unwrap();

        let diff = mgr.diff_worktree(&rec).unwrap();
        assert_eq!(diff.files.len(), 2);
        assert!(diff.patch.contains("+changed"));

        let outcome = mgr.accept_copy(&repo, &rec, "update app").unwrap();
        assert!(matches!(
            outcome,
            AcceptOutcome::Merged {
                committed_leftovers: true,
                ..
            }
        ));
        assert_eq!(
            fs::read_to_string(repo.join("app.txt")).unwrap(),
            "line1\nchanged\n"
        );
        assert_eq!(fs::read_to_string(repo.join("new.txt")).unwrap(), "hello\n");

        let removed = mgr.remove_copy(&repo, &rec).unwrap();
        assert_eq!(removed, RemoveOutcome::Removed);
        assert!(!Path::new(&rec.path).exists());
    }

    #[test]
    fn carried_secrets_never_committed_even_with_tracked_gitignore_negation() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        // Tracked `.gitignore` explicitly un-ignores `.mcp.json` and `.env.local` (the CPT-02 secret-leak trap!).
        fs::write(repo.join(".gitignore"), "*.log\n!.mcp.json\n!.env.local\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), ".env.local\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()])
            .unwrap();
        git::commit_staged(&repo, "add gitignore negation and worktreeinclude").unwrap();

        // Untracked secrets present in main folder
        fs::write(repo.join(".mcp.json"), r#"{"secret":"do-not-commit"}"#).unwrap();
        fs::write(repo.join(".env.local"), "SECRET_TOKEN=12345\n").unwrap();

        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-2", None).unwrap();
        assert!(rec.carried_paths.contains(&".mcp.json".to_owned()));
        assert!(rec.carried_paths.contains(&".env.local".to_owned()));
        assert!(Path::new(&rec.path).join(".mcp.json").is_file());
        assert!(Path::new(&rec.path).join(".env.local").is_file());

        // Worker edits real code
        fs::write(Path::new(&rec.path).join("feature.txt"), "clean code\n").unwrap();

        // Diff must NOT show carried files!
        let diff = mgr.diff_worktree(&rec).unwrap();
        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.files[0].path, "feature.txt");

        // Accept commits feature.txt ONLY — never commits `.mcp.json` or `.env.local`!
        let outcome = mgr.accept_copy(&repo, &rec, "add feature").unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }));
        assert!(!git::is_tracked(&repo, ".mcp.json"));
        assert!(!git::is_tracked(&repo, ".env.local"));
        assert!(git::is_tracked(&repo, "feature.txt"));
        assert_eq!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed);
    }

    #[test]
    fn conflict_refuses_cleanly_via_merge_tree_without_touching_main_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-3", None).unwrap();

        // Conflicting edits on main and on cf4/T-3
        fs::write(repo.join("app.txt"), "main-edit\nline2\n").unwrap();
        git::stage_individual_paths(&repo, &["app.txt".into()]).unwrap();
        git::commit_staged(&repo, "main edit").unwrap();

        fs::write(Path::new(&rec.path).join("app.txt"), "task-edit\nline2\n").unwrap();

        let outcome = mgr.accept_copy(&repo, &rec, "conflicting task").unwrap();
        match outcome {
            AcceptOutcome::Conflict {
                conflicting_paths, ..
            } => {
                assert!(
                    conflicting_paths.iter().any(|p| p == "app.txt"),
                    "expected app.txt in conflicts: {conflicting_paths:?}"
                );
            }
            other => panic!("expected Conflict, got {other:?}"),
        }
        // Main folder remains clean and unmodified!
        assert!(git::status_porcelain_z(&repo, false).unwrap().is_empty());
        assert_eq!(
            fs::read_to_string(repo.join("app.txt")).unwrap(),
            "main-edit\nline2\n"
        );
    }

    #[test]
    fn refuses_merge_that_would_overwrite_ignored_project_file() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        fs::write(repo.join(".gitignore"), "local.cfg\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into()]).unwrap();
        git::commit_staged(&repo, "ignore local.cfg").unwrap();

        // User has a precious ignored file in main project folder
        fs::write(repo.join("local.cfg"), "precious-user-data\n").unwrap();

        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-4", None).unwrap();

        // Task force-commits a tracked `local.cfg` on its branch
        fs::write(Path::new(&rec.path).join("local.cfg"), "from-task\n").unwrap();
        git::run_git(Path::new(&rec.path), &["add", "-f", "--", "local.cfg"]).unwrap();
        git::commit_staged(Path::new(&rec.path), "force add local.cfg").unwrap();

        let outcome = mgr.accept_copy(&repo, &rec, "adds local.cfg").unwrap();
        match outcome {
            AcceptOutcome::BlockedByMainFiles { paths, .. } => {
                assert_eq!(paths, vec!["local.cfg".to_owned()]);
            }
            other => panic!("expected BlockedByMainFiles, got {other:?}"),
        }
        // User's ignored file survived untouched!
        assert_eq!(
            fs::read_to_string(repo.join("local.cfg")).unwrap(),
            "precious-user-data\n"
        );
    }

    #[test]
    fn remove_keeps_worktree_when_worker_created_non_carried_ignored_file() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        fs::write(repo.join(".gitignore"), "*.artifact\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into()]).unwrap();
        git::commit_staged(&repo, "ignore artifacts").unwrap();

        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-5", None).unwrap();

        fs::write(Path::new(&rec.path).join("code.txt"), "done\n").unwrap();
        assert!(matches!(
            mgr.accept_copy(&repo, &rec, "code").unwrap(),
            AcceptOutcome::Merged { .. }
        ));

        // Worker also left a new ignored artifact not in carried_paths
        fs::write(Path::new(&rec.path).join("report.artifact"), "keep me\n").unwrap();

        match mgr.remove_copy(&repo, &rec).unwrap() {
            RemoveOutcome::Kept { blocking_paths, .. } => {
                assert!(blocking_paths.contains(&"report.artifact".to_owned()));
            }
            other => panic!("expected Kept, got {other:?}"),
        }
        assert!(Path::new(&rec.path).join("report.artifact").is_file());
    }
}
