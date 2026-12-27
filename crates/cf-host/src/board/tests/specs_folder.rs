//! The specs viewer (`SpecsTree`, `SpecsFile`) on the folder an earlier build saved for a project: the
//! person reads it, nobody else does, and it is left as it was.

use super::projects::calls_from;
use super::*;

/// Not the default `.specs`.
const FOLDER: &str = "notes/legacy-specs";

#[tokio::test]
async fn the_person_alone_reads_the_saved_specs_folder_and_it_is_left_as_it_was() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    rt.board.ledger().project_specs_set(p.id, Some(true), Some(FOLDER)).unwrap();
    let folder = Path::new(&p.dir).join(FOLDER);
    std::fs::create_dir_all(folder.join("auth")).unwrap();
    let registry = "| ID | Title | Status | Priority |\n|---|---|---|---|\n| auth | Auth | active | high |\n";
    let spec = "## Overview\n\nRotate tokens.\n";
    std::fs::write(folder.join("registry.md"), registry).unwrap();
    std::fs::write(folder.join("auth/SPEC.md"), spec).unwrap();
    let contents = || ["registry.md", "auth/SPEC.md"].map(|file| std::fs::read_to_string(folder.join(file)).unwrap());

    let read_spec = || BoardCall::SpecsFile { path: "auth/SPEC.md".to_owned() };
    let person = |call| rt.handle(None, Some("p"), None, None, call).unwrap();
    let BoardReply::SpecsTree { tree } = person(BoardCall::SpecsTree) else { panic!("expected SpecsTree") };
    assert!(tree.exists && tree.folder == FOLDER && tree.effective.on, "{tree:?}");
    let paths: Vec<&str> = tree
        .entries
        .iter()
        .flat_map(|entry| std::iter::once(entry).chain(&entry.entries))
        .map(|entry| entry.path.as_str())
        .collect();
    assert_eq!(paths, ["registry.md", "auth", "auth/SPEC.md"]);
    let BoardReply::SpecsFile { file } = person(read_spec()) else { panic!("expected SpecsFile") };
    assert_eq!(file.content, spec);

    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, 10_000).unwrap();
    calls_from(&rt, PaneKey::own(chief.id), "rg-chief");
    for call in [BoardCall::SpecsTree, read_spec()] {
        let refused = rt.handle(Some("rg-chief"), None, None, None, call).unwrap_err();
        assert!(matches!(refused, BoardError::NotAllowed(_)), "{refused:?}");
    }
    assert_eq!(contents(), [registry, spec]);
}
