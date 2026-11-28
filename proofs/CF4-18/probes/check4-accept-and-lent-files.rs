use cf_proto::RemoveOutcome;
use cf_worktrees::{git, WorktreeManager};
use std::{fs,path::{Path,PathBuf},os::unix::fs::{PermissionsExt, symlink}};
fn repo(root:&Path, files:&[(&str,&str)]) -> PathBuf {
 let p=root.join("project");fs::create_dir(&p).unwrap();
 git::run_git(&p,&["init","-b","main"]).unwrap();fs::write(p.join("base"),"base").unwrap();
 for &(name,value) in files {fs::write(p.join(name),value).unwrap();}
 git::run_git(&p,&["add","."]).unwrap();git::commit_staged(&p,"base").unwrap();p
}
#[test]
fn changed_executable_mode_disappears_on_removal(){
 let t=tempfile::tempdir().unwrap();
 let p=repo(t.path(),&[(".worktreeinclude","scripts-local\n"),(".gitignore","scripts-local/\n")]);
 fs::create_dir(p.join("scripts-local")).unwrap();let f="scripts-local/build";fs::write(p.join(f),"#!/bin/sh\n").unwrap();fs::set_permissions(p.join(f),fs::Permissions::from_mode(0o644)).unwrap();
 let m=WorktreeManager::new(t.path().join("copies"));let w=m.create_copy(&p,"demo","T-1",None).unwrap();
 fs::set_permissions(Path::new(&w.path).join(f),fs::Permissions::from_mode(0o755)).unwrap();
 assert_eq!(m.remove_copy(&p,&w).unwrap(),RemoveOutcome::Removed);assert_eq!(fs::metadata(p.join(f)).unwrap().permissions().mode() & 0o777,0o644);
 println!("chmod-only work: copy removed, only remaining script is 0644");
}
#[test]
fn restart_relends_deleted_and_withdrawn_file(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[(".worktreeinclude","local-note\n")]);fs::write(p.join("local-note"),"first").unwrap();
 let m=WorktreeManager::new(t.path().join("copies"));let mut w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
 fs::remove_file(c.join("local-note")).unwrap();fs::write(p.join(".worktreeinclude"),"").unwrap();fs::write(p.join("local-note"),"new unoffered content").unwrap();
 w.carried_paths.extend(m.to_lend(&p,&w).unwrap());m.lend(&p,&w).unwrap();
 assert_eq!(fs::read_to_string(c.join("local-note")).unwrap(),"new unoffered content");
 println!("restart restored deleted file with new project bytes after it was removed from .worktreeinclude");
}
#[test]
fn edit_to_link_target_is_lost(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[(".worktreeinclude","local\n"),(".gitignore","local/\n")]);let local=p.join("local");fs::create_dir(&local).unwrap();
 for n in ["build-a","build-b"] {fs::write(local.join(n),"x").unwrap();}
 symlink("build-a",local.join("current")).unwrap();
 let m=WorktreeManager::new(t.path().join("copies"));let w=m.create_copy(&p,"demo","T-1",None).unwrap();
 // Choose targets named a and b: a one-byte link and a one-byte referent.
 for (q,n) in [(&local,"a"),(&local,"b"),(&Path::new(&w.path).join("local"),"a"),(&Path::new(&w.path).join("local"),"b")] {fs::write(q.join(n),"x").unwrap();}
 let cl=Path::new(&w.path).join("local");
 fs::remove_file(local.join("current")).unwrap();symlink("a",local.join("current")).unwrap();
 fs::remove_file(cl.join("current")).unwrap();symlink("b",cl.join("current")).unwrap();
 assert_eq!(m.remove_copy(&p,&w).unwrap(),RemoveOutcome::Removed);assert_eq!(fs::read_link(local.join("current")).unwrap(),Path::new("a"));
}
#[test]
fn post_merge_automation_commits_after_install(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[]);let m=WorktreeManager::new(t.path().join("copies"));let w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
 git::run_git(&p,&["config","user.name","Review"]).unwrap();git::run_git(&p,&["config","user.email","review@example.test"]).unwrap();
 fs::write(c.join("feature"),"done").unwrap();
 let hook=p.join(".git/hooks/post-merge");git::run_git(&p,&["config","core.hooksPath",hook.parent().unwrap().to_str().unwrap()]).unwrap();
 fs::write(&hook,"#!/bin/sh\necho updated > generated-stamp\ngit add -- generated-stamp && git commit --quiet -m 'refresh generated stamp'\n").unwrap();fs::set_permissions(&hook,fs::Permissions::from_mode(0o755)).unwrap();
 let got=m.accept_copy(&p,&w,"feature").unwrap_err();
 assert!(git::is_ancestor(&p,&git::rev_parse_head(c).unwrap(),"HEAD"));assert!(git::run_git_text(&p,&["status","--porcelain"]).unwrap().is_empty());println!("post-merge hook: {got}; task included in HEAD, checkout clean, feature and generated stamp present");
}
#[test]
fn later_loan_makes_earlier_worker_history_look_private(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[(".worktreeinclude","sample\n")]);
 let m=WorktreeManager::new(t.path().join("copies"));let mut w=m.create_copy(&p,"demo","T-1",None).unwrap();
 let c=Path::new(&w.path);fs::write(c.join("sample"),"worker test fixture").unwrap();git::run_git(c,&["add","sample"]).unwrap();git::commit_staged(c,"test fixture").unwrap();
 git::run_git(c,&["mv","sample","example"]).unwrap();git::commit_staged(c,"rename fixture").unwrap();
 fs::write(p.join("sample"),"different private bytes").unwrap();
 w.carried_paths.extend(m.to_lend(&p,&w).unwrap());m.lend(&p,&w).unwrap();
 let got=m.accept_copy(&p,&w,"feature").unwrap();
 println!("later loan: {got:?}");assert!(matches!(got,cf_proto::AcceptOutcome::CarriedPathsCommitted{..}));
 assert_eq!(git::run_git_text(c,&["show","HEAD^:sample"]).unwrap(),"worker test fixture");assert_eq!(git::run_git_text(c,&["show","HEAD:example"]).unwrap(),"worker test fixture");
}
#[test]
fn unchanged_symlink_reported_changed(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[(".worktreeinclude","local\n"),(".gitignore","local/\n")]);
 let d=p.join("local");fs::create_dir(&d).unwrap();fs::write(d.join("payload"),"a different number of bytes than the target name").unwrap();symlink("payload",d.join("latest")).unwrap();
 let m=WorktreeManager::new(t.path().join("copies"));let w=m.create_copy(&p,"demo","T-1",None).unwrap();
 let result=m.remove_copy(&p,&w).unwrap();println!("unchanged symlink: {result:?}");assert!(matches!(result,RemoveOutcome::Kept{..}));
}
#[test]
fn independent_creators_cannot_assume_failure_owns_branch(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[]);
 let copies=t.path().join("copies");
 let attempts=std::thread::scope(|s|{
   let a=s.spawn(||WorktreeManager::new(&copies).create_copy(&p,"demo","T-1",None));
   let b=s.spawn(||WorktreeManager::new(&copies).create_copy(&p,"demo","T-1",None));
   [a.join().unwrap(),b.join().unwrap()]
 });
 let n=attempts.iter().filter(|r| r.is_ok()).count();
 println!("overlapping callers: returned {} successes, copy exists {}, branch exists {}",n,copies.join("demo/T-1/base").is_file(),git::branch_exists(&p,"cf4/T-1"));
}
#[test]
fn moved_checkout_registration_belongs_to_earlier_owner(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[]);let copies=t.path().join("copies");
 fs::create_dir_all(copies.join("demo")).unwrap();let old=copies.join("demo/T-1");let moved=t.path().join("saved-worktree");
 git::run_git(&p,&["worktree","add","--detach",old.to_str().unwrap(),"HEAD"]).unwrap();
 fs::write(old.join("base"),"staged contents").unwrap();git::run_git(&old,&["add","base"]).unwrap();fs::write(old.join("base"),"unstaged contents").unwrap();
 fs::rename(&old,&moved).unwrap();assert_eq!(git::run_git_text(&moved,&["show",":base"]).unwrap(),"staged contents");
 let before=git::run_git_text(&p,&["worktree","list","--porcelain"]).unwrap();
 let m=WorktreeManager::new(&copies);let result=m.create_copy(&p,"demo","T-1",None);
 let after=git::run_git_text(&p,&["worktree","list","--porcelain"]).unwrap();
 let index_read=git::run_git_text(&moved,&["show",":base"]);
 println!("moved checkout: create={:?}, registration_before={}, registration_after={}, index_after={index_read:?}",result.map(|_|()),before.contains(old.to_str().unwrap()),after.contains(old.to_str().unwrap()));
}
#[test]
fn inherited_checkout_settings_applied(){
 if std::env::var("REVIEW_CRLF").as_deref()!=Ok("yes"){return;}
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[]);let m=WorktreeManager::new(t.path().join("copies"));let w=m.create_copy(&p,"demo","T-1",None).unwrap();
 fs::write(Path::new(&w.path).join("feature.txt"),"feature\n").unwrap();m.accept_copy(&p,&w,"feature").unwrap();let installed=fs::read(p.join("feature.txt")).unwrap();
 fs::remove_file(p.join("feature.txt")).unwrap();git::run_git(&p,&["checkout","--","feature.txt"]).unwrap();let normal=fs::read(p.join("feature.txt")).unwrap();
 println!("on accept {installed:?}, normal checkout {normal:?}");assert_eq!(installed,b"feature\n");assert_eq!(normal,b"feature\r\n");
}
#[test]
fn failed_folder_copy_only_partly_repaired() {
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[(".worktreeinclude","inputs\n")]);
 let m=WorktreeManager::new(t.path().join("copies"));let mut w=m.create_copy(&p,"demo","T-1",None).unwrap();
 let d=p.join("inputs");fs::create_dir(&d).unwrap();fs::write(d.join("a"),"readable").unwrap();fs::write(d.join("b"),"temporary error").unwrap();
 fs::set_permissions(d.join("b"),fs::Permissions::from_mode(0o000)).unwrap();
 w.carried_paths.extend(m.to_lend(&p,&w).unwrap());let first=m.lend(&p,&w);
 fs::set_permissions(d.join("b"),fs::Permissions::from_mode(0o600)).unwrap();
 let retry=m.lend(&p,&w);let file=fs::read_to_string(Path::new(&w.path).join("inputs/b"));
 println!("directory lending: first failed={}, retry success={}, repaired contents={file:?}",first.is_err(),retry.is_ok());
 assert!(first.is_err() && retry.is_ok() && file.as_deref().ok()!=Some("temporary error"));
}
