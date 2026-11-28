use cf_proto::{AcceptOutcome,RemoveOutcome};
use cf_worktrees::{git, WorktreeManager};
use std::{fs, path::{Path,PathBuf}};
fn repo(root:&Path, files:&[(&str,&str)]) -> PathBuf {
    let p=root.join("project");
    fs::create_dir(&p).unwrap();
    git::run_git(&p,&["init","-b","main"]).unwrap();
    fs::write(p.join("base"),"original").unwrap();
    for &(name,content) in files { fs::write(p.join(name),content).unwrap(); }
    git::run_git(&p,&["add","."]).unwrap(); git::commit_staged(&p,"base").unwrap();
    p
}

#[test]
fn leading_newline_is_mistaken_for_lent_name() {
    let tmp=tempfile::tempdir().unwrap();
    let p=repo(tmp.path(), &[(".worktreeinclude","local-only\n")]);
    fs::write(p.join("local-only"),"project data").unwrap();
    let m=WorktreeManager::new(tmp.path().join("copies"));
    let w=m.create_copy(&p,"demo","T-1",None).unwrap();
    let c=Path::new(&w.path);
    fs::write(c.join("\nlocal-only"),"ordinary work").unwrap();
    assert!(matches!(m.accept_copy(&p,&w,"feature").unwrap(),AcceptOutcome::CarriedPathsCommitted{..}));
}
#[test]
fn ignored_private_edits_disappear() {
    let tmp=tempfile::tempdir().unwrap();
    let p=repo(tmp.path(), &[(".worktreeinclude","local-notes\n"),(".gitignore","/local-notes/\n")]);
    fs::create_dir(p.join("local-notes")).unwrap();
    fs::write(p.join("local-notes/note"),"before").unwrap();
    let m=WorktreeManager::new(tmp.path().join("copies"));
    let w=m.create_copy(&p,"demo","T-1",None).unwrap();
    let c=Path::new(&w.path);
    fs::write(c.join("local-notes/note"),"unique update").unwrap();
    assert_eq!(m.remove_copy(&p,&w).unwrap(),RemoveOutcome::Removed);
    assert_eq!(fs::read_to_string(p.join("local-notes/note")).unwrap(),"before");
}
#[test]
fn restarted_worker_owned_file_adopted_as_lent_then_lost() {
    let tmp=tempfile::tempdir().unwrap();
    let p=repo(tmp.path(), &[(".worktreeinclude","local-notes\n"),(".gitignore","/local-notes\n")]);
    let m=WorktreeManager::new(tmp.path().join("copies"));
    let mut w=m.create_copy(&p,"demo","T-1",None).unwrap();
    let c=Path::new(&w.path);
    assert!(w.carried_paths.is_empty());
    fs::write(c.join("local-notes"),"worker's own file").unwrap();
    fs::write(p.join("local-notes"),"other project content").unwrap();
    w.carried_paths=m.lent_now(&p,&w);
    assert_eq!(w.carried_paths,["local-notes"]);
    assert_eq!(m.remove_copy(&p,&w).unwrap(),RemoveOutcome::Removed);
    assert_eq!(fs::read_to_string(p.join("local-notes")).unwrap(),"other project content");
}
#[test]
fn squash_merge_option_reports_unmerged_task_as_merged() {
    let tmp=tempfile::tempdir().unwrap(); let p=repo(tmp.path(),&[]);
    let m=WorktreeManager::new(tmp.path().join("copies"));
    let w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
    git::run_git(&p,&["config","branch.main.mergeOptions","--squash"]).unwrap();
    fs::write(c.join("feature"),"new").unwrap();
    let outcome=m.accept_copy(&p,&w,"feature").unwrap();
    assert!(matches!(outcome,AcceptOutcome::Merged{..}));
    assert_eq!(git::rev_parse_head(&p).unwrap(),w.base_commit);
    assert!(!git::is_ancestor(&p,&git::rev_parse_head(c).unwrap(),"HEAD"));
}
#[test]
fn rejecting_project_merge_hook_is_skipped() {
    use std::os::unix::fs::PermissionsExt;
    let tmp=tempfile::tempdir().unwrap(); let p=repo(tmp.path(),&[]);
    let m=WorktreeManager::new(tmp.path().join("copies"));
    let w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
    fs::write(c.join("feature"),"new").unwrap();fs::write(p.join("main"),"diverge").unwrap();
    git::run_git(&p,&["add","main"]).unwrap();git::commit_staged(&p,"advance").unwrap();
    let hooks=p.join(".git/hooks");
    git::run_git(&p,&["config","core.hooksPath",hooks.to_str().unwrap()]).unwrap();
    let hook=hooks.join("pre-merge-commit");fs::write(&hook,"#!/bin/sh\nexit 1\n").unwrap();fs::set_permissions(&hook,fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(m.accept_copy(&p,&w,"feature").unwrap(),AcceptOutcome::Merged{..}));
}
