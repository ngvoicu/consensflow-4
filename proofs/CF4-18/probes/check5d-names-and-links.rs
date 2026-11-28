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
fn refusal_with_two_different_edits() {
 for kind in ["same-staged","absent"] {
  let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[("shared.txt","old"),("draft.txt","old")]);
  let m=WorktreeManager::new(t.path().join("copies"));let w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
  for name in ["shared.txt","draft.txt"] { fs::write(c.join(name),"from task").unwrap(); }
  if kind=="same-staged"{fs::write(p.join("shared.txt"),"from task").unwrap();git::run_git(&p,&["add","shared.txt"]).unwrap();}
  else {fs::remove_file(p.join("shared.txt")).unwrap();}
  fs::write(p.join("draft.txt"),"person work").unwrap();
  let first=m.accept_copy(&p,&w,"change").unwrap();
  git::run_git(&p,&["restore","--worktree","draft.txt"]).unwrap();
  let retried=m.accept_copy(&p,&w,"change").unwrap();
  println!("ordinary overlap {kind}: first={first:?}; after resolving draft.txt ALONE={retried:?}");
 }
}

#[test]
fn names_in_native_refusal(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[]);
 let names=["résumé.txt"," spaced.txt","trailing ","line\nbreak.txt","tab\tinside.txt","braces [x]","quote\"here","back\\slash", "two\n\tlines"];
 for name in names{fs::write(p.join(name),"base").unwrap();}
 git::run_git(&p,&["add","."]).unwrap();git::commit_staged(&p,"names").unwrap();
 let m=WorktreeManager::new(t.path().join("copies"));let w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
 for name in names{fs::write(c.join(name),"task").unwrap();fs::write(p.join(name),"person").unwrap();}
 git::run_git(c,&["add","."]).unwrap();git::commit_staged(c,"change").unwrap();
 let tip=git::rev_parse_head(c).unwrap();
 let err=Command::new("git").args(["merge","--ff-only","--no-squash","--no-overwrite-ignore",&tip]).current_dir(&p).output().unwrap();
 println!("native stderr {:?}",String::from_utf8_lossy(&err.stderr));println!("requested={names:?}, accept={:?}",m.accept_copy(&p,&w,"change"));
}

#[test]
fn nonfile_indented_refusal(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[]);
 let m=WorktreeManager::new(t.path().join("copies"));let w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
 fs::write(c.join("feature"),"ordinary").unwrap();git::run_git(c,&["add","feature"]).unwrap();git::commit_staged(c,"feature").unwrap();
 let hooks=p.join(".git/hooks");git::run_git(&p,&["config","core.hooksPath",hooks.to_str().unwrap()]).unwrap();
 let h=hooks.join("reference-transaction");fs::write(&h,"#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\nif grep -q ' refs/heads/main$'; then printf 'Branch updates paused\\n\\tRetry after the release\\n' >&2; exit 1; fi\nexit 0\n").unwrap();fs::set_permissions(&h,fs::Permissions::from_mode(0o755)).unwrap();
 println!("hook refusal={:?}",m.accept_copy(&p,&w,"feature"));
}

#[test]
fn interior_alias_with_required_input(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[(".worktreeinclude","current/input.json\n")]);
 fs::create_dir(p.join("v1")).unwrap();fs::write(p.join("v1/README"),"version one").unwrap();symlink("v1",p.join("current")).unwrap();
 git::run_git(&p,&["add","v1/README","current"]).unwrap();git::commit_staged(&p,"current version").unwrap();fs::write(p.join("v1/input.json"),"required").unwrap();
 let m=WorktreeManager::new(t.path().join("copies"));let w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
 println!("relative alias destination in copy={}, source present={}, copied input exists={}, recorded={:?}, restart={:?}",c.join("current").canonicalize().unwrap().starts_with(c.canonicalize().unwrap()),p.join("current/input.json").is_file(),c.join("current/input.json").exists(),w.carried_paths,m.lend(&p,&w));
}

#[test]
fn exterior_original(){
 let t=tempfile::tempdir().unwrap();let root=t.path();let p=repo(root,&[(".worktreeinclude","assets/readonly\n")]);
 symlink("../inputs",p.join("assets")).unwrap();git::run_git(&p,&["add","assets"]).unwrap();git::commit_staged(&p,"alias").unwrap();
 let src=root.join("inputs/readonly");fs::create_dir_all(&src).unwrap();fs::write(src.join("note"),"original").unwrap();
 let adjacent=root.join("copies/demo/inputs");fs::create_dir_all(&adjacent).unwrap();let external=adjacent.join("readonly");
 let m=WorktreeManager::new(root.join("copies"));let mut w=m.create_copy(&p,"demo","T-1",None).unwrap();assert!(!external.exists());assert!(w.carried_paths.is_empty());
 // This stand-in for an earlier recorded loan holds the person's new note.
 fs::create_dir(&external).unwrap();fs::write(external.join("note"),"saved outside").unwrap();fs::set_permissions(&external,fs::Permissions::from_mode(0o550)).unwrap();
 w.carried_paths=vec!["assets/readonly".into()];let res=m.remove_copy(&p,&w).unwrap();println!("external old record: {res:?}, note={:?}, mode={:o}",fs::read_to_string(external.join("note")).unwrap(),fs::metadata(&external).unwrap().permissions().mode()&0o7777);fs::set_permissions(external,fs::Permissions::from_mode(0o750)).unwrap();
}

#[test]
fn standard_date_generated_report(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[]);
 let date=Command::new("/bin/date").args(["-j","-f","%Y-%m-%d","2026-12-02","+%e %B report.txt"]).env("LC_ALL","C").output().unwrap();assert!(date.status.success());
 let name=std::str::from_utf8(&date.stdout).unwrap().trim_end_matches('\n');
 fs::write(p.join(name),"draft").unwrap();git::run_git(&p,&["add","--",name]).unwrap();git::commit_staged(&p,"daily report").unwrap();
 let m=WorktreeManager::new(t.path().join("copies"));let w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
 fs::write(c.join(name),"task version").unwrap();fs::write(p.join(name),"person's revised report").unwrap();
 let got=m.accept_copy(&p,&w,"report").unwrap();
 println!("date-generated filename={name:?}, trimmed path exists={}, accept={got:?}",p.join(name.trim()).exists());
}
#[test]
fn readonly_parent_refusal(){
 let t=tempfile::tempdir().unwrap();let p=repo(t.path(),&[]);let d=p.join("manual");fs::create_dir(&d).unwrap();fs::write(d.join("chapter"),"one").unwrap();git::run_git(&p,&["add","manual"]).unwrap();git::commit_staged(&p,"manual").unwrap();
 let m=WorktreeManager::new(t.path().join("copies"));let w=m.create_copy(&p,"demo","T-1",None).unwrap();let c=Path::new(&w.path);
 fs::write(c.join("manual/chapter"),"version two").unwrap();fs::set_permissions(&d,fs::Permissions::from_mode(0o550)).unwrap();
 let old=git::rev_parse_head(&p).unwrap();let got=m.accept_copy(&p,&w,"manual");fs::set_permissions(&d,fs::Permissions::from_mode(0o750)).unwrap();println!("read-only directory: old HEAD retained={}, result={got:?}, file={:?}",git::rev_parse_head(&p).unwrap()==old,fs::read_to_string(d.join("chapter")));
}
