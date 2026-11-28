use cf_proto::RemoveOutcome;
use cf_worktrees::{git, WorktreeManager};
use std::{fs,path::{Path,PathBuf},os::unix::fs::{PermissionsExt, symlink}};
fn repo(root:&Path, files:&[(&str,&str)]) -> PathBuf {
 let p=root.join("project");fs::create_dir(&p).unwrap();
 git::run_git(&p,&["init","-b","main"]).unwrap();fs::write(p.join("base"),"base").unwrap();
 for &(name,value) in files {fs::write(p.join(name),value).unwrap();}
 git::run_git(&p,&["add","."]).unwrap();git::commit_staged(&p,"base").unwrap();p
}
use std::process::Command;
#[test]
fn checkout_with_unborn_task_branch(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[]);
 let other=t.path().join("existing-checkout");
 git::run_git(&p,&["worktree","add","--detach",other.to_str().unwrap(),"HEAD"]).unwrap();
 git::run_git(&other,&["switch","--orphan","cf4/T-1"]).unwrap();
 fs::write(other.join("only-work"),"staged version").unwrap();git::run_git(&other,&["add","only-work"]).unwrap();
 fs::write(other.join("only-work"),"edited after staging").unwrap();
 let before=git::run_git_text(&p,&["worktree","list","--porcelain"]).unwrap();
 let m=WorktreeManager::new(t.path().join("copies"));
 let result=m.create_copy(&p,"demo","T-1",None);
 println!("unborn checkout: before={before:?}, create={:?}, folder={}, staged={:?}, file={:?}",result.map(|_|()),other.exists(),git::run_git_text(&other,&["show",":only-work"]),fs::read_to_string(other.join("only-work")));
}
#[test]
fn mode_changes_and_untouched_read_only_loan(){
 let t=tempfile::tempdir().unwrap();
 let p=repo(t.path(),&[(".worktreeinclude","local\n"),(".gitignore","local/\n")]);
 let m=WorktreeManager::new(t.path().join("copies"));
 fs::create_dir_all(p.join("local/shared")).unwrap();
 fs::write(p.join("local/shared/note"),"original").unwrap();
 for (n,orig,copymode) in [(1,0o777,Some(0o1777)),(2,0o550,None),(3,0o770,Some(0o700)),(4,0o750,None)] {
  fs::set_permissions(p.join("local/shared"),fs::Permissions::from_mode(orig)).unwrap();
  let w=m.create_copy(&p,"demo",&format!("T-{n}"),None).unwrap();
  let copied=Path::new(&w.path).join("local/shared");
  let initial=fs::metadata(&copied).unwrap().permissions().mode() & 0o7777;
  if let Some(mode)=copymode {fs::set_permissions(&copied,fs::Permissions::from_mode(mode)).unwrap();}
  let result=m.remove_copy(&p,&w);
  println!("folder permissions original={orig:o}, delivered={initial:o}, changed to={copymode:?}, result={result:?}");
  if copied.exists(){fs::set_permissions(&copied,fs::Permissions::from_mode(0o770)).unwrap();}
  fs::set_permissions(p.join("local/shared"),fs::Permissions::from_mode(0o770)).unwrap();
 }
}
#[test]
fn historical_inspection_omits_unrelated_loan() {
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[(".worktreeinclude","profile\n")]);
 let m=WorktreeManager::new(t.path().join("copies"));
 let w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
 git::run_git(&p,&["switch","-c","release"]).unwrap();
 fs::write(p.join("profile"),"release sample").unwrap();git::run_git(&p,&["add","profile"]).unwrap();git::commit_staged(&p,"release sample").unwrap();
 let release=git::rev_parse_head(&p).unwrap();git::run_git(&p,&["switch","main"]).unwrap();
 git::run_git(c,&["switch","--detach",&release]).unwrap();git::run_git(c,&["switch",&w.branch]).unwrap();
 fs::write(p.join("profile"),"local profile for worker").unwrap();
 let planned=m.to_lend(&p,&w).unwrap();println!("previously inspected release commit; current task has zero commits, loan plan={planned:?}");
 assert!(planned.is_empty());
}
#[test]
fn an_unlogged_previous_branch(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[(".worktreeinclude","sample\n")]);
 git::run_git(&p,&["config","core.logAllRefUpdates","false"]).unwrap();
 let m=WorktreeManager::new(t.path().join("copies"));
 let mut w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
 git::run_git(c,&["switch","-c","work-on-feature"]).unwrap();fs::write(c.join("sample"),"worker fixture").unwrap();git::run_git(c,&["add","sample"]).unwrap();
 git::commit_staged(c,"fixture").unwrap();git::run_git(c,&["mv","sample","example"]).unwrap();git::commit_staged(c,"move fixture").unwrap();
 git::run_git(c,&["switch",&w.branch]).unwrap();
 fs::write(p.join("sample"),"project loan").unwrap();
 let logs=git::checked_out_before(c);w.carried_paths.extend(m.to_lend(&p,&w).unwrap());m.lend(&p,&w).unwrap();
 git::run_git(c,&["switch","work-on-feature"]).unwrap();
 println!("disabled reflogs: tips={}, loan={:?}, accept={:?}",logs.len(),w.carried_paths,m.accept_copy(&p,&w,"feature"));
}
#[test]
fn locale_of_checkout_hook(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[]);
 let hook=p.join(".git/hooks/post-merge");git::run_git(&p,&["config","core.hooksPath",hook.parent().unwrap().to_str().unwrap()]).unwrap();
 fs::write(&hook,"#!/bin/sh\nprintf 'é' | wc -m > char-count\n").unwrap();fs::set_permissions(&hook,fs::Permissions::from_mode(0o755)).unwrap();
 let m=WorktreeManager::new(t.path().join("copies"));let w=m.create_copy(&p,"demo","T-1",None).unwrap();
 fs::write(Path::new(&w.path).join("feature"),"feature").unwrap();
 let got=m.accept_copy(&p,&w,"test").unwrap();let cf=fs::read_to_string(p.join("char-count")).unwrap();
 let success=Command::new(&hook).current_dir(&p).status().unwrap();let native=fs::read_to_string(p.join("char-count")).unwrap();
 println!("hook counts é: accept={got:?} produced {}, same hook with caller locale produced {}, exit={success}",cf.trim(),native.trim());
}

#[test]
fn normal_expiry_while_feature_branch_still_exists(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[(".worktreeinclude","sample\n")]);
 let m=WorktreeManager::new(t.path().join("copies"));
 let mut w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
 let old_git=|args:&[&str]|{
  let out=Command::new("git").args(["-c","user.name=Review","-c","user.email=review@example.test"]).args(args).current_dir(c)
        .env("GIT_COMMITTER_DATE","2026-08-01T12:00:00Z").env("GIT_AUTHOR_DATE","2026-08-01T12:00:00Z").output().unwrap();
  assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
 };
 old_git(&["switch","-c","work-on-feature"]);fs::write(c.join("sample"),"worker fixture").unwrap();
 old_git(&["add","sample"]);old_git(&["commit","-m","worker fixture"]);
 old_git(&["mv","sample","example"]);old_git(&["commit","-m","rename fixture"]);
 let tip=git::rev_parse_head(c).unwrap();old_git(&["switch",&w.branch]);
 let before=git::checked_out_before(c).contains(&tip);
 git::run_git(c,&["reflog","expire","--all"]).unwrap();
 let after=git::checked_out_before(c).contains(&tip);
 let branch=git::rev_parse_ref(c,"refs/heads/work-on-feature").unwrap()==tip;
 fs::write(p.join("sample"),"person's later loan").unwrap();
 w.carried_paths.extend(m.to_lend(&p,&w).unwrap());m.lend(&p,&w).unwrap();git::run_git(c,&["switch","work-on-feature"]).unwrap();
 let result=m.accept_copy(&p,&w,"feature").unwrap();
 println!("standard reflog expiry: feature tip in HEAD log before={before}, after={after}, feature branch still points to it={branch}, plan={:?}, accept={result:?}",w.carried_paths);
}
#[test]
fn mode_changed_only_in_project() {
 let t=tempfile::tempdir().unwrap();
 let p=repo(t.path(),&[(".worktreeinclude","local\n"),(".gitignore","local/\n")]);
 fs::create_dir_all(p.join("local/shared")).unwrap();fs::set_permissions(p.join("local/shared"),fs::Permissions::from_mode(0o750)).unwrap();
 let m=WorktreeManager::new(t.path().join("copies"));let w=m.create_copy(&p,"demo","T-1",None).unwrap();
 fs::set_permissions(p.join("local/shared"),fs::Permissions::from_mode(0o700)).unwrap();
 let result=m.remove_copy(&p,&w).unwrap();println!("only project folder mode changed; removal={result:?}");
}
