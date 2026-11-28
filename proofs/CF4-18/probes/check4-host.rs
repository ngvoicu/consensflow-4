// The tests the fourth check added to the end of crates/cf4/tests/contract.rs at c02f420.
// Its stand-in ends after each turn: an exit 0 at the end of turn().

#[test]
fn review_accept_before_background_job_finishes_its_save() {
    let scene=Scene::new(Door::TypedLine);
    let receipt=scene.root.join("save-receipt");
    let job=format!("cf4 inbox >/dev/null; echo work > feature; trap '' HUP; set -m; (sleep 3; if echo last > late.txt; then echo saved; else echo LOST; fi > '{}') </dev/null >/dev/null 2>&1 & cf4 task finish done",receipt.display());
    scene.seat("w1","worker",&[&job]); scene.cf4(&["task","new","feature","--brief","write","--to","w1"]);
    scene.wait_task("T-1",TaskState::Done);
    wait(5,"one-shot worker exits",||!seat_shown(&scene,"w1").running);
    let reply=scene.cf4(&["task","accept","T-1"]);
    wait(6,"background writer receipt",||receipt.exists());
    let outcome=std::fs::read_to_string(receipt).unwrap();
    println!("accept={reply}background save={outcome}");
    assert!(reply.contains("Its copy is removed") && outcome.contains("LOST"));
}
