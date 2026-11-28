use std::{fs,os::unix::fs::{PermissionsExt,symlink},path::Path};
use cf_worktrees::{git,WorktreeManager};
fn main(){
 let tmp=tempfile::tempdir().unwrap();
 let t=tmp.path(); let project=t.join("project"); let copies=t.join("copies");
 fs::create_dir(&project).unwrap();
 git::run_git(&project,&["init","-b","main"]).unwrap();
 // A normal relative link to a sibling data folder; the two checkouts have different parents.
 symlink("../inputs",project.join("assets")).unwrap();
 fs::write(project.join(".worktreeinclude"),"assets/readonly\n").unwrap();
 git::run_git(&project,&["add","."]).unwrap();git::commit_staged(&project,"shared inputs").unwrap();
 let source=t.join("inputs/readonly");fs::create_dir_all(&source).unwrap();
 fs::set_permissions(&source,fs::Permissions::from_mode(0o550)).unwrap();
 let adjacent=copies.join("demo/inputs");fs::create_dir_all(&adjacent).unwrap();
 let m=WorktreeManager::new(&copies);let copy=m.create_copy(&project,"demo","T-1",None).unwrap();
 let external=adjacent.join("readonly");let fd=fs::File::open(&external).unwrap();
 println!("registered loan={:?}, actual path={:?}, inside copy={}, before mode={:o}",copy.carried_paths,external.canonicalize().unwrap(),external.canonicalize().unwrap().starts_with(Path::new(&copy.path).canonicalize().unwrap()),fd.metadata().unwrap().permissions().mode()&0o7777);
 let outcome=m.remove_copy(&project,&copy).unwrap();
 println!("removal={outcome:?}, external empty folder exists={}, mode via open directory={:o}, source mode={:o}",external.exists(),fd.metadata().unwrap().permissions().mode()&0o7777,fs::metadata(&source).unwrap().permissions().mode()&0o7777);
 fs::set_permissions(&source,fs::Permissions::from_mode(0o750)).unwrap();
}
