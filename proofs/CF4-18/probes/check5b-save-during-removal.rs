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
fn case_variation_of_moved_registration() {
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[]);
 let copies=t.path().join("copies");fs::create_dir_all(copies.join("demo")).unwrap();
 let old=copies.join("demo/t-1");let moved=t.path().join("saved");
 git::run_git(&p,&["worktree","add","--detach",old.to_str().unwrap(),"HEAD"]).unwrap();
 fs::write(old.join("base"),"staged").unwrap();git::run_git(&old,&["add","base"]).unwrap();fs::write(old.join("base"),"unstaged").unwrap();
 fs::rename(&old,&moved).unwrap();
 let result=WorktreeManager::new(&copies).create_copy(&p,"demo","T-1",None);
 println!("folded name: create={:?}, old index={:?}",result.map(|_|()),git::run_git_text(&moved,&["show",":base"]));
}
#[test]
fn cwd_guard_escaped_copies_root() {
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[]);
 let m=WorktreeManager::new(t.path().join("Build\\Copies"));
 let w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
 let mut child=std::process::Command::new("/bin/sh").args(["-c","sleep 2; echo saved > result.txt"]).current_dir(c).stderr(std::process::Stdio::null()).spawn().unwrap();
 let seen=cf_process::tree::working_in(c);
 let rc=m.remove_copy(&p,&w).unwrap();let status=child.wait().unwrap();
 println!("escaped copies root: child {} scan={seen:?} removal={rc:?} writer={status:?} saved={}",child.id(),c.join("result.txt").exists());assert!(matches!(rc,RemoveOutcome::Kept{..}) && status.success());
}

#[test]
fn ambiguous_short_branch_name() {
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[]);let copies=t.path().join("copies");
 git::run_git(&p,&["switch","-c","v2"]).unwrap();git::run_git(&p,&["tag","v2"]).unwrap();
 for (n,opts) in ["--squash","-s ours","--verify-signatures"].iter().enumerate() {
  git::run_git(&p,&["config","branch.v2.mergeOptions",opts]).unwrap();
  let m=WorktreeManager::new(&copies);let w=m.create_copy(&p,"demo",&format!("T-{n}"),None).unwrap();
  let c=Path::new(&w.path);fs::write(c.join(format!("feature{n}")),"work").unwrap();
  let got=m.accept_copy(&p,&w,"feature");
  println!("short branch={:?}, configured={opts}, outcome={got:?}, task in project={}",git::current_branch(&p),git::is_ancestor(&p,&git::rev_parse_head(c).unwrap(),"HEAD"));
 }
}
#[test]
fn restart_while_verifying_base_mislabels_returned_work() {
 let t=tempfile::tempdir().unwrap();
 let p=repo(t.path(),&[(".worktreeinclude","sample\n")]);
 let m=WorktreeManager::new(t.path().join("copies"));
 let mut w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
 fs::write(c.join("sample"),"worker fixture").unwrap();git::run_git(c,&["add","sample"]).unwrap();
 git::commit_staged(c,"worker fixture").unwrap();git::run_git(c,&["mv","sample","example"]).unwrap();
 git::commit_staged(c,"rename fixture").unwrap();
 git::run_git(c,&["switch","--detach",&w.base_commit]).unwrap();
 fs::write(p.join("sample"),"person's different bytes").unwrap();
 w.carried_paths.extend(m.to_lend(&p,&w).unwrap());m.lend(&p,&w).unwrap();
 git::run_git(c,&["switch",&w.branch]).unwrap();
 let got=m.accept_copy(&p,&w,"fixture").unwrap();println!("restart at base, return to task: loan={:?}, prior worker contents={:?}, outcome={got:?}",w.carried_paths,git::run_git_text(c,&["show","HEAD^:sample"]));assert!(matches!(got,cf_proto::AcceptOutcome::Merged{..}));
}
#[test]
fn finished_save_around_cwd_scan() {
 let t=tempfile::tempdir().unwrap();
 let p=repo(t.path(),&[(".worktreeinclude","local\n"),(".gitignore","local/\n")]);
 fs::create_dir_all(p.join("local")).unwrap();fs::write(p.join("local/note"),"draft").unwrap();
 let m=WorktreeManager::new(t.path().join("copies"));
 for (n,delay) in (0..30).map(|i| format!("{:.3}", 0.118+(i%15) as f64*0.004)).enumerate() {
  let w=m.create_copy(&p,"demo",&format!("T-{n}"),None).unwrap();let c=Path::new(&w.path);
  let mut saving=std::process::Command::new("/bin/sh").args(["-c","sleep \"$1\"; echo 'completed version' > local/note","writer",&delay]).current_dir(c).spawn().unwrap();
  let before=std::time::Instant::now();let removed=m.remove_copy(&p,&w).unwrap();let elapsed=before.elapsed();
  let saved_ok=saving.wait().unwrap().success();
  let retained=fs::read_to_string(c.join("local/note")).ok();
  assert!(saved_ok && retained.as_deref()==Some("completed version\n"));println!("scheduled save {delay}s, remove took {elapsed:?}: {removed:?}, write success={saved_ok}, retained={retained:?}");
 }
}
