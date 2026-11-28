// Three tests the third check added to the end of crates/cf4/tests/contract.rs at 3262fd5.
// They use that file's Scene and stand-in, and one hook in the stand-in's launch():
//   if root.join("hold-restart").exists() { write "start-in-flight"; wait for "release-restart" }

#[test]
fn review_restart_admitted_before_retiring() {
    use std::os::unix::fs::PermissionsExt;
    let scene=Scene::new(Door::TypedLine);
    scene.seat("w1","worker",&["cf4 inbox >/dev/null; echo feature > feature; cf4 task finish done; kill -9 $PPID"]);
    scene.cf4(&["task","new","feature","--brief","write","--to","w1"]);
    scene.wait_task("T-1",TaskState::Done);
    wait(10,"old pane exits",||!seat_shown(&scene,"w1").running);
    std::fs::write(scene.root.join("hold-restart"),"yes").unwrap();
    scene.cf4(&["say","w1","follow up"]);
    wait(10,"replacement enters launch",||scene.root.join("start-in-flight").exists());
    let root=scene.root.to_str().unwrap();
    let hooks=scene.project.join(".git/hooks");
    git(&scene.project,&["config","core.hooksPath",hooks.to_str().unwrap()]);
    let hook=hooks.join("post-merge");
    std::fs::write(&hook,format!("#!/bin/sh\ntouch '{root}/merged'\n")).unwrap();
    std::fs::set_permissions(&hook,std::fs::Permissions::from_mode(0o755)).unwrap();
    let monitor=scene.root.join("monitor.sh");
    std::fs::write(&monitor,format!(r#"#!/bin/sh
if [ "$PWD" = '{root}/copies/demo/T-1' ] && [ -e '{root}/merged' ]; then
  touch '{root}/release-restart'
  n=0
  while [ "$(wc -l < '{root}/w1.steps.starts')" -lt 2 ] && [ "$n" -lt 100 ]; do
    sleep 0.03
    n=$((n+1))
  done
fi
printf 'token\000/\000'
"#)).unwrap();
    std::fs::set_permissions(&monitor,std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&scene.project,&["config","core.fsmonitor",monitor.to_str().unwrap()]);
    let reply=scene.cf4(&["task","accept","T-1"]);
    wait(3,"replacement running",||seat_shown(&scene,"w1").running);
    let count=std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap().lines().count();
    let exists=scene.root.join("copies/demo/T-1").exists();
    println!("reply={reply}starts={count} running=true copy_exists={exists}");
    assert_eq!(count,2); assert!(!exists);
}
#[test]
fn review_reading_hook_sees_temporary_task_then_checkout_fails() {
    use std::os::unix::fs::PermissionsExt;
    let s=Scene::new(Door::TypedLine);s.seat("w1","worker",&[]);
    let hooks=s.project.join(".git/hooks");
    git(&s.project,&["config","core.hooksPath",hooks.to_str().unwrap()]);
    let hook=hooks.join("post-checkout");
    let read=s.root.join("hook-read.json");
    std::fs::write(&hook,format!("#!/bin/sh\n'{}' --socket '{}' --project '{}' --json board > '{}'\nexit 1\n",env!("CARGO_BIN_EXE_cf4"),s.host.socket.display(),s.project.display(),read.display())).unwrap();
    std::fs::set_permissions(&hook,std::fs::Permissions::from_mode(0o755)).unwrap();
    let (ok,_,_)=s.cf4_raw(&["task","new","temporary-title","--brief","write","--to","w1"]);
    assert!(!ok); assert!(std::fs::read_to_string(read).unwrap().contains("temporary-title"));
    assert!(s.board().tasks.is_empty());
    assert!(s.root.join("copies/demo/T-1").exists());
    println!("read-only checkout hook saw task; caller refused; board empty; registered copy and branch remain");
}
#[test]
fn review_assignment_commit_error_removes_copy_and_task() {
    let s=Scene::new(Door::TypedLine);s.seat("w1","worker",&[]);
    let injected=Program::new("/usr/bin/sqlite3").arg(s.root.join("board.sqlite3")).arg("CREATE TABLE review_gate (missing INTEGER REFERENCES projects(id) DEFERRABLE INITIALLY DEFERRED); CREATE TRIGGER review_fail AFTER INSERT ON task_copies BEGIN INSERT INTO review_gate VALUES (-1); END;").output().unwrap();
    assert!(injected.success());
    let (ok,_,err)=s.cf4_raw(&["task","new","rollback","--brief","x","--to","w1"]);
    assert!(!ok && err.contains("FOREIGN KEY"),"{err}");
    assert!(s.board().tasks.is_empty());
    assert!(!s.root.join("copies/demo/T-1").exists());
    assert!(git(&s.project,&["branch","--list","cf4/T-1"]).is_empty());
    println!("assigned transaction failed at COMMIT; task, branch, and folder all absent");
}
