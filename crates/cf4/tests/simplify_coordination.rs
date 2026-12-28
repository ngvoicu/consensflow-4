#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Offline end-to-end verification of `simplify-coordination-remove-own-hands` (`SC-05`, `SC-07`):
//! - Locked `cf4 project add` CLI contract (read-only lookup, Chief flag refusal without `--new`,
//!   ambiguous folder refusal, missing/invalid Chief config refused before DB write, atomic
//!   creation + Chief auto-start, `chief_failed` surfacing, same-folder `--new` isolation,
//!   `--project <slug>`, primary Chief removal refusal, and rejection of removed Own Hands /
//!   `--no-start` flags).
//! - Solo Chief, Counsel advice, review, and parallel specialist work.
//! - Mid-session staffing changes and grouped Chief inbox reads.

mod common;

use common::*;

/// A harness whose executable does not exist so `BoardCall::ProjectStart` persists the project and
/// its mandatory Chief atomically, fails to spawn the Chief terminal, and surfaces `chief_failed`.
struct UnstartableHarness(&'static str);

impl Harness for UnstartableHarness {
    fn id(&self) -> &'static str {
        self.0
    }

    fn program(&self) -> &'static str {
        "/nonexistent-cf4-test-harness"
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, launch: &MemberLaunch<'_>) -> LaunchSpec {
        LaunchSpec {
            program: "/nonexistent-cf4-test-harness".to_owned(),
            args: Vec::new(),
            env: launch.agent_env.to_vec(),
            files: Vec::new(),
            door: DeliveryDoor::TypedLine { enter_after_ms: 50 },
            status: StatusSource { settle_ms: 50, first_turn_within_ms: 0, passive_permission_block: None },
            briefed: true,
            conversation: cf_harness::Named::NotKept,
        }
    }
}

fn write_steps(root: &Path, name: &str, steps: &[&str]) -> String {
    let file = root.join(format!("{name}.steps"));
    let mut body = steps.join("\n");
    body.push('\n');
    std::fs::write(&file, body).unwrap();
    file.to_string_lossy().into_owned()
}

fn board_of(scene: &Scene, slug: &str) -> cf_proto::BoardView {
    let json = scene.cf4(&["--json", "--project", slug, "board"]);
    match serde_json::from_str::<BoardReply>(&json).unwrap() {
        BoardReply::Board { board } => board,
        other => panic!("unexpected board reply for {slug}: {other:?}"),
    }
}

fn member_shown_of(scene: &Scene, slug: &str, name: &str) -> cf_proto::MemberView {
    board_of(scene, slug)
        .members
        .into_iter()
        .find(|m| m.name == name)
        .unwrap_or_else(|| panic!("{name} not on board {slug}"))
}

struct FileGate(PathBuf);

impl FileGate {
    fn new(scene: &Scene, name: &str) -> Self {
        Self(scene.out.join(format!("{name}.gate")))
    }

    fn wait_cmd(&self) -> String {
        format!("while [ ! -e '{}' ]; do sleep 0.05; done", self.0.display())
    }

    fn open(&self) {
        std::fs::write(&self.0, "go\n").unwrap();
    }
}

#[test]
fn project_add_cli_contract_lookup_refusals_atomic_creation_isolation_and_chief_failed() {
    let harness = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };
    let scene = Scene::make(None, |root| {
        Host::start_all(root, vec![Arc::new(harness), Arc::new(UnstartableHarness("broken"))], scene_env(root))
    });

    let dir1 = scene.project.clone();
    let dir1_s = dir1.to_string_lossy().into_owned();
    let dir1_canon = cf_base::paths::canonical(&dir1).unwrap().to_string_lossy().into_owned();
    let dir2 = scene.root.join("broken-dir");
    let dir3 = scene.root.join("broken-json-dir");
    std::fs::create_dir_all(&dir2).unwrap();
    std::fs::create_dir_all(&dir3).unwrap();

    // 1. Empty folder: missing `--harness` and invalid Chief configs are refused BEFORE any DB write.
    let err = scene.cf4_fails(&["project", "add", &dir1_s]);
    assert!(err.contains("a new project requires a Chief: pass --harness <harness>"), "{err}");
    let err = scene.cf4_fails(&["project", "add", &dir1_s, "--model", "m-1"]);
    assert!(err.contains("a new project requires a Chief: pass --harness <harness>"), "{err}");
    let err = scene.cf4_fails(&["project", "add", &dir1_s, "--harness", "nonexistent"]);
    assert!(err.contains("nonexistent") || err.contains("harness"), "{err}");
    let err = scene.cf4_fails(&["project", "add", &dir1_s, "--harness", "scripted", "--model", "no-such-model"]);
    assert!(err.contains("no-such-model") || err.contains("model"), "{err}");
    let err =
        scene.cf4_fails(&["project", "add", &dir1_s, "--harness", "scripted", "--model", "m-1", "--effort", "ultra"]);
    assert!(err.contains("ultra") || err.contains("effort"), "{err}");
    let err = scene.cf4_fails(&["project", "add", &dir1_s, "--harness", "scripted", "--chief-name", "bad name!"]);
    assert!(!err.is_empty());

    // Removed flags/subcommands are rejected at parse time.
    let (ok, _, err) = scene.cf4_raw(&["project", "add", &dir1_s, "--harness", "scripted", "--no-start"]);
    assert!(!ok && err.contains("--no-start") && err.contains("not an option"), "{err}");
    let (ok, _, err) =
        scene.cf4_raw(&["team", "add", "d1", "--role", "designer", "--harness", "scripted", "--own-hands"]);
    assert!(!ok && err.contains("--own-hands") && err.contains("not an option"), "{err}");
    let (ok, _, err) = scene.cf4_raw(&["team", "hands", "chief", "on"]);
    assert!(!ok && err.contains("hands"), "{err}");

    assert_eq!(store_of(&scene).projects().unwrap().len(), 0, "refusals must not write any project");

    // 2. Atomic project creation with custom project name, chief handle, model, effort, and chief args.
    let alpha_steps = write_steps(&scene.root, "alpha-chief", &["cf4 inbox > /dev/null"]);
    let out = scene.cf4(&[
        "project",
        "add",
        &dir1_s,
        "--name",
        "Alpha App",
        "--harness",
        "scripted",
        "--model",
        "m-1",
        "--effort",
        "low",
        "--chief-name",
        "captain",
        "--",
        &alpha_steps,
    ]);
    assert!(out.contains("Project Alpha App (alpha-app) is started at"), "{out}");
    let board = board_of(&scene, "alpha-app");
    assert_eq!(board.project.name, "Alpha App");
    assert_eq!(board.project.slug, "alpha-app");
    assert_eq!(board.members.len(), 1);
    let captain = &board.members[0];
    assert_eq!(captain.name, "captain");
    assert_eq!(captain.role, cf_proto::MemberRole::Chief);
    assert_eq!(captain.model.as_deref(), Some("m-1"));
    assert_eq!(captain.effort.as_deref(), Some("low"));
    assert!(captain.running && captain.pane_id.is_some(), "Chief must auto-start on project add: {captain:?}");

    // 3. Primary Chief removal stays refused.
    let err = scene.cf4_fails(&["--project", "alpha-app", "team", "remove", "captain"]);
    assert!(!err.is_empty());
    assert_eq!(board_of(&scene, "alpha-app").members.len(), 1);

    // 4. Existing-folder lookup is read-only: creates nothing, changes no staff, starts no terminal.
    scene.cf4(&["--project", "alpha-app", "team", "stop", "captain"]);
    wait(10, "captain to stop", || !member_shown_of(&scene, "alpha-app", "captain").running);
    let looked = scene.cf4(&["project", "add", &dir1_s]);
    assert!(looked.contains("Project Alpha App (alpha-app) is at"), "{looked}");
    assert_eq!(store_of(&scene).projects().unwrap().len(), 1);
    let captain_after = member_shown_of(&scene, "alpha-app", "captain");
    assert!(
        !captain_after.running && captain_after.pane_id.is_none(),
        "lookup must not start Chief: {captain_after:?}"
    );

    // 5. Passing any Chief creation option without `--new` on an existing folder is explicitly refused.
    for extra in [
        vec!["--harness", "scripted"],
        vec!["--model", "m-2"],
        vec!["--effort", "high"],
        vec!["--chief-name", "other"],
        vec!["--rules", "none"],
        vec!["--", &alpha_steps],
    ] {
        let mut args = vec!["project", "add", &dir1_s];
        args.extend(extra);
        let err = scene.cf4_fails(&args);
        assert!(
            err.contains(&format!(
                "project already exists in {dir1_canon}; pass --new to create another project here, or omit the Chief options and --rules to look it up"
            )),
            "args={args:?} err={err}"
        );
    }
    assert_eq!(store_of(&scene).projects().unwrap().len(), 1);
    assert!(!member_shown_of(&scene, "alpha-app", "captain").running);

    // 6. `--new` without `--harness` is refused before any DB write.
    let err = scene.cf4_fails(&["project", "add", &dir1_s, "--new", "--name", "Beta App"]);
    assert!(err.contains("a new project requires a Chief: pass --harness <harness>"), "{err}");
    assert_eq!(store_of(&scene).projects().unwrap().len(), 1);

    // 7. Same-folder `--new` creates a second isolated project and starts its Chief.
    let beta_steps = write_steps(&scene.root, "beta-chief", &["cf4 inbox > /dev/null"]);
    let out = scene.cf4(&[
        "project",
        "add",
        &dir1_s,
        "--new",
        "--name",
        "Beta App",
        "--harness",
        "scripted",
        "--",
        &beta_steps,
    ]);
    assert!(out.contains("Project Beta App (beta-app) is started at"), "{out}");
    assert_eq!(store_of(&scene).projects().unwrap().len(), 2);
    assert!(member_shown_of(&scene, "beta-app", "chief").running);
    assert!(!member_shown_of(&scene, "alpha-app", "captain").running);

    // 8. Ambiguous folder (>1 projects) without `--new` refuses listing slugs with zero side effects.
    for extra in [vec![], vec!["--harness", "scripted"]] {
        let mut args = vec!["project", "add", &dir1_s];
        args.extend(extra);
        let err = scene.cf4_fails(&args);
        assert!(err.contains("multiple projects already share"), "{err}");
        assert!(err.contains("alpha-app") && err.contains("beta-app"), "{err}");
        assert!(err.contains("--new --harness <harness>") && err.contains("--project <slug>"), "{err}");
    }
    assert_eq!(store_of(&scene).projects().unwrap().len(), 2);
    assert!(!member_shown_of(&scene, "alpha-app", "captain").running);

    // Explicit `--project <slug>` selects each project unambiguously.
    assert_eq!(board_of(&scene, "alpha-app").project.name, "Alpha App");
    assert_eq!(board_of(&scene, "beta-app").project.name, "Beta App");

    // 9. `chief_failed` surfacing: project + Chief are created atomically and startup failure is displayed clearly.
    let dir2_s = dir2.to_string_lossy().into_owned();
    let failed_out = scene.cf4(&["project", "add", &dir2_s, "--name", "Broken Chief", "--harness", "broken"]);
    assert!(failed_out.contains("Project Broken Chief (broken-chief) is added at"), "{failed_out}");
    assert!(failed_out.contains("and its Chief could not be started:"), "{failed_out}");
    let broken_board = board_of(&scene, "broken-chief");
    assert_eq!(broken_board.members.len(), 1);
    assert_eq!(broken_board.members[0].name, "chief");
    assert!(!broken_board.members[0].running);
    assert!(
        broken_board.members[0].held.is_some(),
        "expected start failure held reason: {:?}",
        broken_board.members[0]
    );

    let dir3_s = dir3.to_string_lossy().into_owned();
    let json_out = scene.cf4(&["--json", "project", "add", &dir3_s, "--name", "Broken Json", "--harness", "broken"]);
    let reply: BoardReply = serde_json::from_str(&json_out).unwrap();
    let BoardReply::ProjectStarted { project, chief_failed, .. } = reply else {
        panic!("expected ProjectStarted: {json_out}");
    };
    assert_eq!(project.slug, "broken-json");
    assert!(chief_failed.is_some(), "expected chief_failed in JSON reply: {json_out}");
    assert_eq!(board_of(&scene, "broken-json").members.len(), 1);
}

#[test]
fn chief_delivers_alone_with_counsel_and_with_a_reviewer() {
    // --- A. Chief alone -> +Counsel -> +Reviewer ---
    let scene = Scene::bare_new(Door::TypedLine);
    let chief_role_solo = scene.o("chief-role-solo.txt");
    let chief_steps = [
        // Turn 1 (solo): inspect live role brief, write solo.txt directly, report to person.
        format!(
            "cf4 role > {chief_role_solo} && cf4 inbox > /dev/null && printf 'solo-ok\\n' > solo.txt && \
             cf4 say person 'Delivered solo.txt directly'"
        ),
        // Turn 2 (after Counsel joins): read TeamNews + person request, consult Counsel.
        "cf4 inbox > /dev/null && cf4 say counsel1 'Draft an approach for counsel.txt'".to_owned(),
        // Turn 3: read approved Counsel draft, implement directly, report to person.
        "cf4 inbox > /dev/null && printf 'counsel-ok\\n' > with-counsel.txt && \
         cf4 say person 'Applied approved Counsel advice'"
            .to_owned(),
        // Turn 4 (after Reviewer joins): implement directly and assign targeted review to rev1.
        "cf4 inbox > /dev/null && printf 'review-target\\n' > reviewed.txt && \
         cf4 task new 'Review reviewed.txt' --brief 'Check reviewed.txt.' --role reviewer --tier standard > /dev/null"
            .to_owned(),
        // Turn 5: accept rev1's review and tell person.
        "cf4 inbox > /dev/null && cf4 task accept T-1 > /dev/null && cf4 say person 'Review accepted'".to_owned(),
    ];
    let refs: Vec<&str> = chief_steps.iter().map(String::as_str).collect();
    scene.start_chief(&refs);

    // 1. Chief alone delivers directly with 0 tasks.
    scene.cf4(&["say", "chief", "Create solo.txt directly."]);
    wait(20, "Chief alone to reply", || scene.board().unread_for_you >= 1);
    let reply = scene.cf4(&["inbox"]);
    assert!(reply.contains("Delivered solo.txt directly"), "{reply}");
    assert_eq!(std::fs::read_to_string(scene.project.join("solo.txt")).unwrap(), "solo-ok\n");
    assert!(scene.board().tasks.is_empty(), "Chief alone should not need tasks");
    let solo_role = scene.out("chief-role-solo.txt");
    assert!(solo_role.contains("if none are staffed, handle work directly."), "{solo_role}");
    assert!(solo_role.contains("Handle simple, low-risk work directly."), "{solo_role}");
    assert!(!solo_role.to_lowercase().contains("own hands"), "{solo_role}");

    // 2. Chief + Counsel: Counsel drafts to Chief, person approves, Chief implements directly.
    scene.member(
        "counsel1",
        "counsel",
        &["cf4 inbox > /dev/null && cf4 say chief 'Use counsel-ok format' > /dev/null"],
    );
    scene.cf4(&["say", "chief", "Consult counsel1 then write with-counsel.txt."]);
    let mut draft_id = String::new();
    wait(20, "Counsel draft awaiting approval", || {
        if let Some(m) = scene.board().pending_approvals.unwrap_or_default().into_iter().next() {
            draft_id = m.id;
            return true;
        }
        false
    });
    scene.cf4(&["message", "approve", &draft_id]);
    wait(20, "Chief to finish after Counsel draft approval", || scene.board().unread_for_you >= 1);
    let reply = scene.cf4(&["inbox"]);
    assert!(reply.contains("Applied approved Counsel advice"), "{reply}");
    assert_eq!(std::fs::read_to_string(scene.project.join("with-counsel.txt")).unwrap(), "counsel-ok\n");

    // 3. Chief + Reviewer: Chief implements and delegates targeted review to Reviewer, then accepts.
    scene.member(
        "rev1",
        "reviewer",
        &["cf4 inbox > /dev/null && grep -q review-target reviewed.txt && cf4 task finish 'Looks good' > /dev/null"],
    );
    scene.cf4(&["say", "chief", "Write reviewed.txt and get rev1 to review it."]);
    scene.wait_task("T-1", TaskState::Finished);
    wait(20, "Chief to report accepted review", || scene.board().unread_for_you >= 1);
    assert!(scene.cf4(&["inbox"]).contains("Review accepted"));
}

#[test]
fn chief_delegates_to_two_specialists_in_parallel() {
    let par = Scene::bare_new(Door::TypedLine);
    let release = FileGate::new(&par, "release");
    let accept = "cf4 inbox | grep 'result from' | grep -o 'T-[12]' | head -1 | xargs cf4 task accept";
    par.start_chief(&[
        "cf4 inbox > /dev/null && cf4 task new 'First' --brief 'Write part1.txt.' --tier standard --role frontend && cf4 task new 'Second' --brief 'Write part2.txt.' --tier complex --role worker",
        accept,
        accept,
    ]);
    par.member_tiered(
        "fe1",
        "frontend",
        "standard",
        &[&format!("cf4 inbox && {} && echo part1 > part1.txt && cf4 task finish 'part1 written'", release.wait_cmd())],
    );
    par.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!("cf4 inbox && {} && echo part2 > part2.txt && cf4 task finish 'part2 written'", release.wait_cmd())],
    );
    par.cf4(&["say", "chief", "Run both tasks concurrently."]);
    for id in ["T-1", "T-2"] {
        par.wait_task(id, TaskState::Working);
    }
    release.open();
    for id in ["T-1", "T-2"] {
        par.wait_task(id, TaskState::Finished);
    }
    assert_eq!(std::fs::read_to_string(par.project.join("part1.txt")).unwrap(), "part1\n");
    assert_eq!(std::fs::read_to_string(par.project.join("part2.txt")).unwrap(), "part2\n");
}

#[test]
fn mid_session_staffing_updates_the_chief_without_a_restart() {
    let scene = Scene::bare_new(Door::TypedLine);
    let chief_t1 = scene.o("chief-t1.txt");
    let chief_t2 = scene.o("chief-t2.txt");
    let chief_t3 = scene.o("chief-t3.txt");
    let chief_t4 = scene.o("chief-t4.txt");
    let chief_role_final = scene.o("chief-role-final.txt");
    let w1_role = scene.o("w1-role.txt");

    scene.start_chief(&[
        &format!("cf4 inbox > {chief_t1} && cf4 say person 't1'"),
        &format!("cf4 inbox > {chief_t2} && cf4 say person 't2'"),
        &format!("cf4 inbox > {chief_t3} && cf4 say person 't3'"),
        "cf4 inbox > /dev/null && cf4 task accept T-1 > /dev/null",
        &format!("cf4 inbox > {chief_t4} && cf4 role > {chief_role_final} && cf4 say person 't4'"),
    ]);
    let chief_pane = member_shown(&scene, "chief").pane_id.expect("Chief should be running");

    // Step 1: Chief alone reads its first turn and verifies solo role text + coordinator inbox help.
    scene.cf4(&["say", "chief", "Check in solo."]);
    wait(20, "Chief t1", || scene.board().unread_for_you >= 1);
    assert!(scene.cf4(&["inbox"]).contains("t1"));
    let (ok, chief_role_solo, err) = scene.cf4_as_raw("chief", &["role"]);
    assert!(ok, "{err}");
    assert!(chief_role_solo.contains("if none are staffed, handle work directly."), "{chief_role_solo}");
    assert!(
        chief_role_solo.contains("Read once per turn. Notes and result may be grouped by task."),
        "{chief_role_solo}"
    );

    // Add a new taking role without restarting the Chief.
    scene.member_tiered("d1", "designer", "complex", &[]);
    scene.cf4(&["say", "chief", "Check the new Designer."]);
    wait(20, "Chief sees Designer", || !scene.out("chief-t2.txt").is_empty());
    let c2 = scene.out("chief-t2.txt");
    assert!(c2.contains("+ @d1: designer (complex)") && !c2.contains("scripted"), "{c2}");
    let role = scene.cf4_as_chief(&["role"]);
    assert!(role.contains("- Image Designer —"), "{role}");
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &[&format!("cf4 role > {w1_role} && cf4 inbox > /dev/null && cf4 task finish 'ok' > /dev/null")],
    );
    scene.cf4(&["say", "chief", "Check the new worker."]);
    wait(20, "Chief t3 (TeamNews for +w1)", || !scene.out("chief-t3.txt").is_empty());
    assert_eq!(member_shown(&scene, "chief").pane_id.as_deref(), Some(chief_pane.as_str()), "Chief must not restart");
    let c3 = scene.out("chief-t3.txt");
    assert!(c3.contains("+ @w1: worker (standard)\n") && !c3.contains("scripted"), "{c3}");
    assert!(c3.contains("Staffed delegatable roles now: designer, worker."), "{c3}");
    assert!(!c3.contains("Your role brief changed"), "{c3}");
    let (ok, chief_role_with_w1, err) = scene.cf4_as_raw("chief", &["role"]);
    assert!(ok, "{err}");
    assert!(
        chief_role_with_w1.contains("- Worker — Implementation, fixes, integration and docs."),
        "{chief_role_with_w1}"
    );

    // Confirm Worker's role brief has the same inbox help.
    scene.cf4(&["task", "new", "Check worker role", "--brief", "Dump role.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Finished);
    let wr = scene.out("w1-role.txt");
    assert!(wr.contains("Read once per turn. Notes and result may be grouped by task."), "{wr}");

    scene.cf4(&["team", "remove", "w1"]);
    scene.cf4(&["say", "chief", "Check role after worker removal."]);
    wait(20, "Chief reads its updated role", || !scene.out("chief-role-final.txt").is_empty());
    assert_eq!(member_shown(&scene, "chief").pane_id.as_deref(), Some(chief_pane.as_str()));
    let final_role = scene.out("chief-role-final.txt");
    assert!(final_role.contains("- Image Designer —") && final_role.contains("- Worker —"), "{final_role}");
    let c4 = scene.out("chief-t4.txt");
    assert!(c4.contains("- @w1: worker (standard)\nStaffed delegatable roles now: designer."), "{c4}");
}

#[test]
fn the_chief_reads_same_task_notes_and_result_together() {
    let grp = Scene::bare_new(Door::TypedLine);
    let chief_grouped = grp.o("chief-grouped.txt");
    let chief_gate = FileGate::new(&grp, "chief-read");

    grp.start_chief(&[
        "cf4 inbox > /dev/null && cf4 task new 'Direct worker task' --brief 'Send notes and finish.' --tier standard > /dev/null",
        &format!("{} && cf4 inbox > {chief_grouped}", chief_gate.wait_cmd()),
    ]);
    grp.member_tiered(
        "w1",
        "worker",
        "standard",
        &["cf4 inbox > /dev/null && cf4 say chief 'w1 progress note 1' && cf4 say chief 'w1 progress note 2' && cf4 task finish 'w1 final result'"],
    );
    grp.cf4(&["say", "chief", "Kick off grouped-read tasks."]);
    grp.wait_task("T-1", TaskState::Done);
    wait(20, "two notes and a result", || member_shown(&grp, "chief").unread == 3);
    chief_gate.open();
    wait(20, "grouped Chief inbox", || !grp.out("chief-grouped.txt").is_empty());
    let cg = grp.out("chief-grouped.txt");
    assert!(cg.contains("w1 progress note 1"), "{cg}");
    assert!(cg.contains("w1 progress note 2"), "{cg}");
    assert!(cg.contains("w1 final result"), "{cg}");
    assert_eq!(member_shown(&grp, "chief").unread, 0, "all 3 same-task messages must be read in one inbox call");
}
