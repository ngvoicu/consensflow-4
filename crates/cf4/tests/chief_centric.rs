//! End-to-end host integration tests for the chief-centric board architecture (`CCB-16`):
//! 1. 17-site Lead-backup isolation across start, resume, specs toggle, team notice, and host restart.
//! 2. On-demand persistent Lead terminals (`starts_unasked`, never auto-closed).
//! 3. Automatic Lead failover + double-trigger no-ping-pong + manual `cf4 team use-backup`
//!    (Lead exchange, routed worker, named `--to` worker, auth matrix).
//! 4. 5 Leads + 7 features including 2 `--needs` features with zero stranding.
//! 5. Silent missing-record reset (`conversation_to_take_up`, incl. `--after`) vs existing-record failure.
//! 6. Multi-Counsel (`0..2`) isolation (cross-read `history`/`screen` refused, drafts to Chief only).

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;

#[test]
#[ignore = "the body of a host that other tests start as a process of its own"]
fn the_host_as_a_process_of_its_own() {
    common::run_host_as_a_process_of_its_own();
}

/// (a) 17-site Lead-backup isolation: across start, close/resume, specs toggle, team notice,
/// harness change on backup, `team start` while paused, `say`/`screen` refusals, and host restart,
/// `lead1-backup` has zero terminals, zero messages, zero tasks and zero conversations; and no
/// Specmint file is placed for anyone (`[NS-05]`).
#[test]
fn lead_backup_is_completely_isolated_across_lifecycle() {
    let mut scene = Scene::apart_chief(&["cf4 inbox > /dev/null"]);
    scene.member("lead1", "lead", &["cf4 inbox > /dev/null"]);
    let backup_steps = scene.root.join("lead1-backup.steps");
    std::fs::write(&backup_steps, "cf4 inbox > /dev/null\n").unwrap();
    scene.cf4(&["team", "backup", "lead1", "--harness", "scripted", "--", &backup_steps.to_string_lossy()]);

    // Backup row is not running and reports Off::Ready; never has a paneId.
    let bk = member_shown(&scene, "lead1-backup");
    assert!(!bk.running && bk.pane_id.is_none() && bk.off == Some(cf_proto::Off::Ready), "{bk:?}");

    // `say` and `screen` to a Lead backup row are refused cleanly.
    assert!(scene.cf4_fails(&["say", "lead1-backup", "hi"]).contains("backup"));
    let (ok_chief_say, _, err_chief_say) = scene.cf4_as_raw("chief", &["say", "lead1-backup", "hi"]);
    assert!(!ok_chief_say && err_chief_say.contains("backup"), "{err_chief_say}");
    assert!(scene.cf4_fails(&["screen", "lead1-backup"]).contains("backup"));
    // `team switch` on a Lead backup row is refused.
    assert!(scene
        .cf4_fails(&["team", "switch", "lead1-backup", "--harness", "scripted"])
        .contains("not a standing seat"));

    // Turn the legacy specs setting on and trigger a team roster notice by hiring & firing a worker.
    scene.cf4(&["project", "specs", "--on"]);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    scene.cf4(&["team", "remove", "w1"]);
    std::thread::sleep(Duration::from_millis(300));

    // Close project: `team start lead1-backup` while paused succeeds (clears rest) instead of refusing!
    scene.cf4(&["project", "close"]);
    {
        let store = store_of(&scene);
        let pid = store.projects().unwrap()[0].id;
        let b = store.member_by_name(pid, "lead1-backup").unwrap().unwrap();
        store.member_cooldown_set(b.id, u64::MAX / 2, "test rest").unwrap();
    }
    scene.cf4(&["team", "start", "lead1-backup"]);
    {
        let store = store_of(&scene);
        let pid = store.projects().unwrap()[0].id;
        let b = store.member_by_name(pid, "lead1-backup").unwrap().unwrap();
        assert!(store.member_cooldown_active(b.id, 1_000).unwrap().is_none());
    }

    // Resume project, then kill host and resume again.
    scene.cf4(&["project", "resume"]);
    scene.kill_host();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    scene.cf4(&["project", "resume"]);

    // Verify `lead1-backup` had zero terminals, zero launch files, zero messages, zero tasks,
    // and zero conversations.
    assert!(!scene.root.join("lead1-backup.steps.starts").exists(), "lead1-backup terminal must never spawn");
    let store = store_of(&scene);
    let pid = store.projects().unwrap()[0].id;
    let b = store.member_by_name(pid, "lead1-backup").unwrap().unwrap();
    assert!(store.conversations_of_member(b.id).unwrap().is_empty());
    assert!(store.earlier_conversations(b.id).unwrap().is_empty());
    assert!(store.unread_for_member(b.id).unwrap().is_empty());
    assert!(
        store.messages_of(pid).unwrap().iter().all(|m| m.to != cf_ledger::Party::Member(b.id)),
        "backup row must receive zero messages"
    );
    assert!(store.tasks(pid).unwrap().iter().all(|t| t.assignee != Some(b.id)));
    assert!(!scene.root.join("launches/demo/lead1-backup").exists());
    assert!(!scene.root.join("integrations").exists(), "no Specmint copy is placed");
    // Changing a Lead backup's harness is a plain change (NOT refused as Switch!).
    let other_scene = Scene::new_chief(Door::TypedLine, &[]);
    other_scene.member("lead1", "lead", &[]);
    other_scene.cf4(&["team", "backup", "lead1", "--harness", "scripted"]);
    other_scene.cf4(&["team", "change", "lead1-backup", "--harness", "other"]);
    assert_eq!(member_shown(&other_scene, "lead1-backup").harness, "other");
}

/// (b) Lead starts on demand, keeps the exact same `pane_id` after finishing its feature,
/// and restarts unasked after a host restart once it has a saved conversation.
#[test]
fn lead_starts_on_demand_stays_open_across_finish_and_restarts_unasked() {
    let mut scene = Scene::apart_chief(&["cf4 inbox > /dev/null"]);
    scene.member(
        "lead1",
        "lead",
        &["cf4 inbox > /dev/null && cf4 task finish 'shipped F1' > /dev/null", "cf4 inbox > /dev/null"],
    );
    scene.member("lead2", "lead", &["cf4 inbox > /dev/null"]);

    // Fresh Leads do NOT start unasked.
    let l1 = member_shown(&scene, "lead1");
    let l2 = member_shown(&scene, "lead2");
    assert!(!l1.running && l1.pane_id.is_none() && l1.off == Some(cf_proto::Off::Ready), "{l1:?}");
    assert!(!l2.running && l2.pane_id.is_none() && l2.off == Some(cf_proto::Off::Ready), "{l2:?}");

    // Closing & resuming while unused keeps both Leads unstarted (Ready, not Paused!).
    scene.cf4(&["project", "close"]);
    assert_eq!(member_shown(&scene, "chief").off, Some(cf_proto::Off::Paused));
    assert_eq!(member_shown(&scene, "lead1").off, Some(cf_proto::Off::Ready));
    let resumed = scene.cf4(&["project", "resume"]);
    assert!(resumed.contains("chief") && !resumed.contains("lead1") && !resumed.contains("lead2"), "{resumed}");

    // Chief routes a feature via `--role lead`: lead1 spawns on demand and finishes T-1.
    scene.cf4_as_chief(&["task", "new", "F1", "--brief", "Build F1", "--role", "lead"]);
    scene.wait_task("T-1", TaskState::Finished);
    let pane_after_finish = member_shown(&scene, "lead1").pane_id.expect("lead1 has live pane");
    assert!(member_shown(&scene, "lead1").running);
    assert!(!member_shown(&scene, "lead2").running);

    // Wait past delivery loop ticks: lead1 is NEVER closed after finishing its feature!
    std::thread::sleep(Duration::from_millis(600));
    let l1_still = member_shown(&scene, "lead1");
    assert!(l1_still.running && l1_still.pane_id.as_deref() == Some(pane_after_finish.as_str()), "{l1_still:?}");

    // Kill host and restart: lead1 now has a saved conversation (`starts_unasked == true`) so it
    // shows `Off::Paused` and restarts unasked on Resume, while unused lead2 stays `Off::Ready`!
    scene.kill_host();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    assert_eq!(member_shown(&scene, "lead1").off, Some(cf_proto::Off::Paused));
    assert_eq!(member_shown(&scene, "lead2").off, Some(cf_proto::Off::Ready));
    let resumed = scene.cf4(&["project", "resume"]);
    assert!(resumed.contains("lead1") && !resumed.contains("lead2"), "{resumed}");
    assert!(member_shown(&scene, "lead1").running);
    assert!(!member_shown(&scene, "lead2").running);
}

/// (c) Automatic Lead failover on standing error swaps runs + args in place, rests moved-out runs
/// on backup row, blocks second ping-pong failover (alerting Chief, not person), and manual
/// `cf4 team use-backup` works on Leads and on named (`--to`) worker tasks.
#[test]
fn lead_auto_failover_no_ping_pong_and_manual_use_backup_for_lead_and_named_worker() {
    let scene = Scene::bare_new(Door::TypedLine);
    let handover_auto = scene.o("lead-handover-auto.txt");
    let handover_manual = scene.o("lead-handover-manual.txt");
    let chief_alert = scene.o("chief-alert.txt");
    scene.start_chief(&[&format!("cf4 inbox > {chief_alert}")]);
    let lead_steps_a = scene.root.join("lead1-a.steps");
    std::fs::write(
        &lead_steps_a,
        format!(
            "cf4 inbox > /dev/null; touch \"$END_IN_ERROR\"\n\
             cf4 inbox > {handover_manual}\n"
        ),
    )
    .unwrap();
    let lead_steps_b = scene.root.join("lead1-b.steps");
    std::fs::write(&lead_steps_b, format!("cf4 inbox > {handover_auto}; touch \"$END_IN_ERROR\"\n")).unwrap();
    scene.cf4(&[
        "team",
        "add",
        "lead1",
        "--role",
        "lead",
        "--harness",
        "scripted",
        "--",
        &lead_steps_a.to_string_lossy(),
    ]);
    scene.cf4(&["team", "backup", "lead1", "--harness", "other", "--", &lead_steps_b.to_string_lossy()]);
    let w1_steps = scene.root.join("w1.steps");
    std::fs::write(&w1_steps, "cf4 inbox > /dev/null; sleep 60\n").unwrap();
    let wb_steps = scene.root.join("w1-backup.steps");
    std::fs::write(&wb_steps, "cf4 inbox > /dev/null && cf4 task finish 'finished by manual backup' > /dev/null\n")
        .unwrap();
    scene.cf4(&["team", "add", "w1", "--harness", "scripted", "--", &w1_steps.to_string_lossy()]);
    scene.cf4(&["team", "backup", "w1", "--harness", "other", "--", &wb_steps.to_string_lossy()]);

    // Trigger standing error on lead1 (`scripted`): automatically swaps to `other` with `lead_steps_b`!
    scene.cf4_as_chief(&["task", "new", "Auth", "--brief", "Build auth", "--to", "lead1"]);
    wait(20, "lead1 auto-swapped to backup runs", || member_shown(&scene, "lead1").harness == "other");
    assert_eq!(member_shown(&scene, "lead1-backup").harness, "scripted");
    // An ordinary harness error, no quota refusal: the Lead exchange's rest of the moved-out runs
    // stays (`QM-11` removes it for usage and credit only).
    assert!(
        member_shown(&scene, "lead1-backup").cooldown_until_ms.is_some(),
        "moved-out runs must rest on backup row (rule B2)"
    );
    wait(20, "lead1 received auto failover handover", || {
        scene.out("lead-handover-auto.txt").contains("automatically moved to its backup")
    });
    assert!(
        !scene.out("lead-handover-auto.txt").contains("harness reported"),
        "handover must not leak diagnostic cause: {}",
        scene.out("lead-handover-auto.txt")
    );

    // lead1 on `other` ALSO triggers `END_IN_ERROR`: backup row is resting, so NO ping-pong back!
    // Chief receives the sanitized coordinator attention note, and Person receives one technical
    // diagnostic note for the unrecovered Lead failure.
    wait(20, "chief alerted on second failure without ping-pong", || scene.out("chief-alert.txt").contains("lead1"));
    assert!(
        !scene.out("chief-alert.txt").contains("harness reported"),
        "Chief attention note must omit harness cause: {}",
        scene.out("chief-alert.txt")
    );
    assert_eq!(member_shown(&scene, "lead1").harness, "other", "must NOT ping-pong onto resting backup");
    let person_msgs = scene.cf4(&["messages"]);
    assert!(
        person_msgs.contains("Lead lead1 hit a harness error") && person_msgs.contains("cf4 screen lead1"),
        "Person must receive the single technical diagnostic note on unrecovered Lead failure: {person_msgs}"
    );
    assert_eq!(
        person_msgs.matches("Lead lead1").count(),
        1,
        "only one diagnostic note for the unrecovered failure (none for the earlier seamless failover): {person_msgs}"
    );

    // Manual `cf4 team use-backup lead1 --now` by Chief overrides backup rest and clears BOTH cooldowns!
    scene.cf4_as_chief(&["team", "use-backup", "lead1", "--now"]);
    assert_eq!(member_shown(&scene, "lead1").harness, "scripted");
    assert_eq!(member_shown(&scene, "lead1-backup").harness, "other");
    assert!(member_shown(&scene, "lead1").cooldown_until_ms.is_none());
    assert!(member_shown(&scene, "lead1-backup").cooldown_until_ms.is_none());
    wait(20, "lead1 received manual handover", || {
        scene.out("lead-handover-manual.txt").contains("switched to its backup by @chief")
    });

    // Named (`--to w1`) worker task: manual `cf4 team use-backup w1 --now` moves it to `w1-backup`
    // even if `w1-backup` is resting, and puts no rest on `w1` (`m-1822`: it moves current work only).
    {
        let store = store_of(&scene);
        let pid = store.projects().unwrap()[0].id;
        let wb = store.member_by_name(pid, "w1-backup").unwrap().unwrap();
        store.member_cooldown_set(wb.id, u64::MAX / 2, "earlier quota").unwrap();
    }
    scene.cf4_as_chief(&["task", "new", "Named job", "--brief", "Do it", "--to", "w1"]);
    scene.wait_task("T-2", TaskState::Working);
    // Lead1 does NOT own T-2 (Chief gave it) -> refused!
    let (ok_lead, _, err_lead) = scene.cf4_as_raw("lead1", &["team", "use-backup", "w1", "--now"]);
    assert!(
        !ok_lead && err_lead.contains("a lead can only switch a worker holding a task that lead owns"),
        "{err_lead}"
    );
    // Person/Chief succeeds -> moves named T-2 to w1-backup and clears w1-backup cooldown!
    scene.cf4(&["team", "use-backup", "w1", "--now"]);
    assert!(member_shown(&scene, "w1").cooldown_until_ms.is_none());
    assert!(member_shown(&scene, "w1-backup").cooldown_until_ms.is_none());
    scene.wait_task("T-2", TaskState::Done);
    let t2 = scene.board().tasks.into_iter().find(|t| t.id == "T-2").unwrap();
    assert_eq!(t2.assignee.as_deref(), Some("w1-backup"));
}

/// (d) 5 Leads + 7 features including 2 `--needs` features all dispatch and finish cleanly.
#[test]
fn five_leads_and_seven_features_with_needs_all_finish() {
    let scene = Scene::new_chief(Door::TypedLine, &["cf4 inbox > /dev/null"]);
    for n in 1..=5 {
        scene.member(
            &format!("lead{n}"),
            "lead",
            &[
                "cf4 inbox > /dev/null && cf4 task finish 'done 1' > /dev/null",
                "cf4 inbox > /dev/null && cf4 task finish 'done 2' > /dev/null",
                "cf4 inbox > /dev/null && cf4 task finish 'done 3' > /dev/null",
                "cf4 inbox > /dev/null && cf4 task finish 'done 4' > /dev/null",
            ],
        );
    }
    // 6th lead is refused (slot_cap == 5).
    assert!(scene.cf4_fails(&["team", "add", "lead6", "--role", "lead", "--harness", "scripted"]).contains("5/5"));

    for n in 1..=5 {
        scene.cf4_as_chief(&["task", "new", &format!("F{n}"), "--brief", "Build", "--role", "lead"]);
    }
    scene.cf4_as_chief(&["task", "new", "F6", "--brief", "After T-1", "--role", "lead", "--needs", "T-1"]);
    scene.cf4_as_chief(&["task", "new", "F7", "--brief", "After T-2,T-3", "--role", "lead", "--needs", "T-2,T-3"]);

    for n in 1..=7 {
        scene.wait_task(&format!("T-{n}"), TaskState::Finished);
    }
}

/// (f) Missing on-disk conversation record resets silently to `Conversation::New` with zero note
/// and a single launch (both for a standing seat and for `--after`), whereas an existing record
/// that fails resume sets the plain-English note.
#[test]
fn missing_record_resets_silently_without_note_for_standing_seat_and_after() {
    let mut scene = Scene::bare_apart();
    let read = scene.o("chief-read.txt");
    scene.start_chief(&[&format!("cf4 inbox > {read}")]);
    // Wait for first idle so the initial conversation UUID is persisted in SQLite with NO turn
    // (therefore NO on-disk record file written by the stand-in harness!).
    wait(10, "chief initial conversation persisted", || store_of(&scene).conversation_of(1, None).unwrap().is_some());
    let (_, stale_id) = store_of(&scene).conversation_of(1, None).unwrap().unwrap();
    let record_file = scene.root.join("home/records").join(format!("{stale_id}.txt"));
    assert!(!record_file.exists(), "0-turn seat must not have an on-disk record file yet");

    scene.kill_host();
    scene.open_again(&Scripted {
        door: Door::TypedLine,
        start: Start::CannotTakeUp,
        briefed: true,
        says: Says::Nothing,
    });
    scene.cf4(&["say", "chief", "Fresh start check"]);
    scene.cf4(&["project", "resume"]);
    wait(20, "chief read after silent reset", || scene.out("chief-read.txt").contains("Fresh start check"));

    let lines: Vec<String> = std::fs::read_to_string(scene.root.join("chief.steps.conversations"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    // Exactly 2 launches total (initial `new`, resumed `new`) — NEVER tried `taken up`!
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("new ") && lines[1].starts_with("new "), "{lines:?}");
    assert_ne!(lines[0], lines[1]);
    let chief = member_shown(&scene, "chief");
    assert!(chief.running && chief.note.is_none(), "expected zero note on silent reset: {chief:?}");

    // `--after`: worker finishes T-1 (writes record), then we delete that record file before T-2 --after T-1.
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null && cf4 task finish 'done 1' > /dev/null",
            "cf4 inbox > /dev/null && cf4 task finish 'done 2' > /dev/null",
        ],
    );
    scene.cf4(&["task", "new", "First", "--brief", "One", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.accept("T-1");
    let w1_id = store_of(&scene).member_by_name(1, "w1").unwrap().unwrap().id;
    let prev_name = store_of(&scene).earlier_conversation_for_task(w1_id, 1, "scripted").unwrap().unwrap();
    let prev_file = scene.root.join("home/records").join(format!("{prev_name}.txt"));
    let _ = std::fs::remove_file(&prev_file);
    assert!(!prev_file.exists());
    scene.cf4(&["task", "new", "Second", "--brief", "Two", "--after", "T-1"]);
    scene.wait_task("T-2", TaskState::Done);
    let w_lines: Vec<String> = std::fs::read_to_string(scene.root.join("w1.steps.conversations"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(w_lines.len(), 2, "{w_lines:?}");
    assert!(w_lines[1].starts_with("new "), "missing --after record must start fresh silently: {w_lines:?}");
    assert!(member_shown(&scene, "w1").note.is_none());
}

/// (g) Multi-Counsel (`0..3`) isolation: 3 Counsels all start unasked, a 4th refused, cross-read
/// `history` refused, `screen` refused for any member (only the user), board hides sibling
/// Counsels, `say` allowed only to `person` (ungated) or `chief` (gated).
#[test]
fn three_counsels_are_isolated_and_draft_only_to_chief() {
    let scene = Scene::bare_new(Door::TypedLine);
    // The Chief's first turn waits at this pipe, and reads its inbox once the test has written to
    // it. The test holds both ends: neither side waits for the other to open it, and a test that
    // fails first leaves no step to read.
    let pipe = scene.root.join("chief-may-read");
    assert!(Program::new("mkfifo").arg(&pipe).output().unwrap().success());
    let mut chief_may_read = std::fs::OpenOptions::new().read(true).write(true).open(&pipe).unwrap();
    let reads_when_let = format!("read -r go < '{}' && cf4 --json inbox > '{}'", pipe.display(), scene.o("chief-read"));
    scene.start_chief(&[&reads_when_let]);
    scene.member("lead1", "lead", &["cf4 inbox > /dev/null"]);
    scene.member("counsel1", "counsel", &["cf4 inbox > /dev/null"]);
    scene.member("counsel2", "counsel", &["cf4 inbox > /dev/null"]);
    scene.member("counsel3", "counsel", &["cf4 inbox > /dev/null"]);

    wait(10, "all three counsels live", || {
        ["counsel1", "counsel2", "counsel3"].iter().all(|name| member_shown(&scene, name).running)
    });
    // A 4th Counsel is refused (slot_cap == 3).
    let c4_err = scene.cf4_fails(&["team", "add", "counsel4", "--role", "counsel", "--harness", "scripted"]);
    assert!(c4_err.contains("3/3") || c4_err.to_ascii_lowercase().contains("counsel"), "{c4_err}");

    // counsel1 CAN read chief's history, CANNOT read counsel2's history; `screen` is the
    // person's alone, refused for any member on any target.
    let (ok_ch_hist, _, err_ch_hist) = scene.cf4_as_raw("counsel1", &["history", "--of", "chief"]);
    assert!(ok_ch_hist, "{err_ch_hist}");
    let (ok_ch_scr, _, err_ch_scr) = scene.cf4_as_raw("counsel1", &["screen", "chief"]);
    assert!(!ok_ch_scr && err_ch_scr.contains("only the user") && !err_ch_scr.contains("Counsel"), "{err_ch_scr}");
    let (ok_c2_hist, _, err_c2_hist) = scene.cf4_as_raw("counsel1", &["history", "--of", "counsel2"]);
    assert!(!ok_c2_hist && err_c2_hist.contains("another Counsel"), "{err_c2_hist}");
    let (ok_c2_scr, _, err_c2_scr) = scene.cf4_as_raw("counsel1", &["screen", "counsel2"]);
    assert!(!ok_c2_scr && err_c2_scr.contains("only the user") && !err_c2_scr.contains("Counsel"), "{err_c2_scr}");

    // counsel1's board hides its sibling Counsel; the Chief and the person see both Counsels.
    let board_names = |text: &str| -> Vec<String> {
        match serde_json::from_str::<BoardReply>(text).unwrap() {
            BoardReply::Board { board } => board.members.into_iter().map(|m| m.name).collect(),
            other => panic!("{other:?}"),
        }
    };
    let (ok_b1, out_b1, err_b1) = scene.cf4_as_raw("counsel1", &["--json", "board"]);
    assert!(ok_b1, "{err_b1}");
    let names_c1 = board_names(&out_b1);
    assert!(names_c1.iter().any(|n| n == "counsel1") && names_c1.iter().any(|n| n == "chief"), "{names_c1:?}");
    assert!(!names_c1.iter().any(|n| n == "counsel2" || n == "counsel3"), "{names_c1:?}");
    let (ok_bc, out_bc, err_bc) = scene.cf4_as_raw("chief", &["--json", "board"]);
    assert!(ok_bc, "{err_bc}");
    let names_chief = board_names(&out_bc);
    let all_three =
        |names: &[String]| ["counsel1", "counsel2", "counsel3"].iter().all(|c| names.iter().any(|n| n == c));
    assert!(all_three(&names_chief), "{names_chief:?}");
    let names_person: Vec<String> = scene.board().members.into_iter().map(|m| m.name).collect();
    assert!(all_three(&names_person), "{names_person:?}");

    // counsel1 CAN read its own history.
    let (ok_self, _, err_self) = scene.cf4_as_raw("counsel1", &["history"]);
    assert!(ok_self, "{err_self}");

    // counsel1 CANNOT write to lead1 or counsel2; CAN write to person (ungated) and chief (pending).
    let (ok_lead, _, err_lead) = scene.cf4_as_raw("counsel1", &["say", "lead1", "No"]);
    assert!(!ok_lead && err_lead.contains("Chief"), "{err_lead}");
    let (ok_peer, _, err_peer) = scene.cf4_as_raw("counsel1", &["say", "counsel2", "No"]);
    assert!(!ok_peer && err_peer.contains("another Counsel"), "{err_peer}");
    let (ok_person, _, err_person) = scene.cf4_as_raw("counsel1", &["say", "person", "Hi human"]);
    assert!(ok_person, "{err_person}");
    let (ok_chief, out_chief, err_chief) = scene.cf4_as_raw("counsel1", &["say", "chief", "Draft for chief"]);
    assert!(ok_chief, "{err_chief}");
    let store = store_of(&scene);
    assert_eq!(store.pending_approvals(1).unwrap().len(), 1);

    // `T-606`: counsel1 revises its own draft in place, by the id its draft was given; counsel2
    // cannot, and is not told whether it is there. The person reads it whole and approves only
    // the revision reviewed: an approval that names none sends nothing.
    let draft = store.pending_approvals(1).unwrap().remove(0);
    let id = cf_proto::board::message_label(draft.id);
    // (How to revise it is said under it in a terminal the host started, which names its role in
    // CF4_ROLE; `cf4_as_raw` names none: render's own test shows it.)
    assert!(out_chief.starts_with(&format!("{id} is queued for the user's approval")), "{out_chief}");
    // Two revisions alike in their first line, unlike in their second: the board shows the line
    // and no command that approves it; the person reads it whole, with the revision read, and an
    // approval of that one sends nothing once its Counsel has revised it again.
    let (first, second) = ("Draft for chief, revised.\nSecond line A.", "Draft for chief, revised.\nSecond line B.");
    let (ok_rev, out_rev, err_rev) = scene.cf4_as_raw("counsel1", &["message", "revise", &id, first]);
    assert!(ok_rev && out_rev.starts_with(&format!("{id} is revised (revision 1)")), "{err_rev}\n{out_rev}");
    let (ok_rev2, _, err_rev2) = scene.cf4_as_raw("counsel2", &["message", "revise", &id, "Not mine"]);
    assert!(!ok_rev2 && err_rev2.contains(&format!("{id} is not a draft of yours on this board")), "{err_rev2}");
    let line = format!(
        "{id} (counsel1 -> chief, revision 1): Draft for chief, revised. …  [read it whole, and how to approve it: \
         cf4 history --message {id} | cf4 message decline {id}]"
    );
    let shown = scene.cf4(&["board"]);
    assert!(shown.contains(&line) && !shown.contains("cf4 message approve"), "{shown}");
    let read = scene.cf4(&["history", "--message", &id]);
    assert!(read.contains(first), "{read}");
    assert!(
        read.contains(&format!(
            "This is revision 1 of {id}. To send exactly this text: cf4 message approve {id} --reviewed 1;"
        )),
        "{read}"
    );
    let (ok_rev, out_rev, err_rev) = scene.cf4_as_raw("counsel1", &["message", "revise", &id, second]);
    assert!(ok_rev && out_rev.starts_with(&format!("{id} is revised (revision 2)")), "{err_rev}\n{out_rev}");
    let shown = scene.cf4(&["board"]);
    assert!(shown.contains(&line.replace("revision 1", "revision 2")) && !shown.contains("cf4 message approve"));
    // What was read, revision 1, with and without an edit; none named; a blank edit: none sends.
    for stale in [
        &["message", "approve", &id, "--reviewed", "1"][..],
        &["message", "approve", &id, "--reviewed", "1", "Draft for chief, revised.\nSecond line A, mine."],
        &["message", "approve", &id],
    ] {
        let why = scene.cf4_fails(stale);
        assert!(why.contains("nothing was sent") && why.contains("approve revision 2"), "{stale:?}: {why}");
    }
    let blank = scene.cf4_fails(&["message", "approve", &id, "--reviewed", "2", " "]);
    assert!(blank.contains("the approved text is blank"), "{blank}");
    let store = store_of(&scene);
    let chief = store.member_by_name(1, "chief").unwrap().unwrap();
    let still = store.message(draft.id).unwrap().unwrap();
    assert_eq!((still.body.as_str(), still.revision, still.withheld), (second, 2, Some(cf_proto::Withheld::Pending)));
    assert!(store.unread_for_member(chief.id).unwrap().iter().all(|m| m.id != draft.id));
    // Read again, revision 2 is approved as read: sent once, as it reads.
    let read = scene.cf4(&["history", "--message", &id]);
    assert!(read.contains(second) && read.contains(&format!("approve {id} --reviewed 2;")), "{read}");
    assert!(scene.cf4(&["message", "approve", &id, "--reviewed", "2"]).starts_with(&format!("{id} is sent to chief")));
    assert!(scene.cf4_fails(&["message", "approve", &id, "--reviewed", "2"]).contains("not waiting"));
    let sent = store_of(&scene).message(draft.id).unwrap().unwrap();
    assert_eq!((sent.body.as_str(), sent.withheld), (second, None));
    let brought = store_of(&scene).unread_for_member(chief.id).unwrap();
    assert_eq!(brought.iter().filter(|m| m.id == draft.id).count(), 1);
    assert!(store_of(&scene).pending_approvals(1).unwrap().is_empty());
    // Let through, the Chief reads it in its own terminal: that message alone, as approved, once.
    writeln!(chief_may_read, "go").unwrap();
    scene.wait_board(20, "the Chief to read and end its turn", |board| {
        board.members.iter().any(|member| {
            member.name == "chief"
                && member.unread == 0
                && member.status.as_ref().is_some_and(|status| status.state == cf_proto::ProgramState::Done)
        })
    });
    match serde_json::from_str::<BoardReply>(&scene.out("chief-read")).unwrap() {
        BoardReply::Inbox { messages, more, again, .. } => {
            let read: Vec<(&str, &str)> = messages.iter().map(|m| (m.id.as_str(), m.body.as_str())).collect();
            assert_eq!((read, more, again), (vec![(id.as_str(), second)], 0, false));
        }
        other => panic!("{other:?}"),
    }
    assert!(store_of(&scene).message(draft.id).unwrap().unwrap().read_at_ms.is_some());
    assert!(store_of(&scene).unread_for_member(chief.id).unwrap().is_empty());

    // counsel2 CANNOT see counsel1's private message to person or draft to chief in `messages --all`!
    let (ok_c1_log, c1_log, err_c1_log) = scene.cf4_as_raw("counsel1", &["messages", "--all"]);
    assert!(ok_c1_log && c1_log.contains("Hi human") && c1_log.contains("Draft for chief"), "{err_c1_log}\n{c1_log}");
    let (ok_c2_log, c2_log, err_c2_log) = scene.cf4_as_raw("counsel2", &["messages", "--all"]);
    assert!(ok_c2_log && !c2_log.contains("Hi human") && !c2_log.contains("Draft for chief"), "{err_c2_log}\n{c2_log}");
    // Paused switched idle Lead reports Off::Paused (never red Off::Ended).
    scene.cf4(&["project", "close"]);
    scene.cf4(&["team", "switch", "lead1", "--harness", "other"]);
    assert_eq!(member_shown(&scene, "lead1").off, Some(cf_proto::Off::Paused));
}

/// Message IDs in a rendered log page, in rendered (oldest-first) order.
fn log_ids(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let id = line.split(' ').next()?;
            (id.starts_with("m-") && id[2..].chars().all(|c| c.is_ascii_digit())).then(|| id.to_owned())
        })
        .collect()
}

/// (h) Bounded `cf4 messages --all` paging/filtering end to end: `--limit` caps with a
/// cursor footer, `--before` walks strictly older with no overlap, `--task` restricts,
/// sibling-Counsel messages stay hidden across paged reads without a short page, and the
/// person reads a screen as JSON.
#[test]
fn counsel_messages_paging_filtering_and_person_screen_json() {
    let scene = Scene::new_chief(Door::TypedLine, &["cf4 inbox > /dev/null"]);
    scene.member("counsel1", "counsel", &["cf4 inbox > /dev/null"]);
    scene.member("counsel2", "counsel", &["cf4 inbox > /dev/null"]);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    wait(10, "both counsels live", || {
        member_shown(&scene, "counsel1").running && member_shown(&scene, "counsel2").running
    });

    for n in 1..=6 {
        scene.cf4(&["say", "chief", &format!("Paging seed {n}")]);
    }
    // counsel1's private/draft messages sit among the newest, so a filtered page must
    // reach past them to fill itself for counsel2.
    let (ok_p, _, err_p) = scene.cf4_as_raw("counsel1", &["say", "person", "Counsel private marker"]);
    assert!(ok_p, "{err_p}");
    let (ok_d, _, err_d) = scene.cf4_as_raw("counsel1", &["say", "chief", "Counsel draft marker"]);
    assert!(ok_d, "{err_d}");
    scene.cf4_as_chief(&["task", "new", "Filtered job", "--brief", "Only this task", "--to", "w1"]);

    // --limit caps the page to the newest messages and names the oldest shown.
    let page1 = scene.cf4(&["messages", "--all", "--limit", "3"]);
    let page1_ids = log_ids(&page1);
    assert_eq!(page1_ids.len(), 3, "{page1}");
    let oldest = page1_ids[0].clone();
    assert!(page1.contains(&format!("Older messages remain before {oldest}.")), "{page1}");

    // --before fetches the strictly older page with no overlap.
    let page2 = scene.cf4(&["messages", "--all", "--limit", "3", "--before", &oldest]);
    let page2_ids = log_ids(&page2);
    assert_eq!(page2_ids.len(), 3, "{page2}");
    assert!(page2_ids.iter().all(|id| !page1_ids.contains(id)), "{page2_ids:?} vs {page1_ids:?}");

    // The person's full log (`--full` walks every page) is the ground truth, oldest first.
    // Read after both pages: background board notes may append mid-test; the log is append-only.
    let full = scene.cf4(&["messages", "--all", "--full"]);
    let all_ids = log_ids(&full);
    assert!(all_ids.len() >= 9, "{full}\n{all_ids:?}");
    assert!(!full.contains("Older messages remain"), "{full}");
    let start1 = all_ids
        .iter()
        .position(|id| id == &page1_ids[0])
        .unwrap_or_else(|| panic!("page1 start missing from full log:\n{page1_ids:?}\n{all_ids:?}"));
    assert!(start1 >= 3 && start1 + 3 <= all_ids.len(), "start1={start1}\n{page1_ids:?}\n{page2_ids:?}\n{all_ids:?}");
    assert_eq!(page1_ids, all_ids[start1..start1 + 3], "{page1}\n{all_ids:?}");
    assert_eq!(page2_ids, all_ids[start1 - 3..start1], "{page2}\n{all_ids:?}");

    // --task restricts to that task's messages only.
    let filtered = scene.cf4(&["messages", "--all", "--task", "T-1"]);
    let filtered_ids = log_ids(&filtered);
    assert!(!filtered_ids.is_empty(), "{filtered}");
    for block in filtered.split("---\n") {
        let Some(header) = block.lines().next().filter(|line| !line.trim().is_empty()) else { continue };
        assert!(header.contains("· T-1"), "{header}");
    }
    assert!(filtered.len() < full.len(), "filtered log must be smaller:\n{filtered}");

    // counsel2's paged read excludes counsel1's messages and is never short-changed.
    let (ok_c2, c2_page, err_c2) = scene.cf4_as_raw("counsel2", &["messages", "--all", "--limit", "3"]);
    assert!(ok_c2, "{err_c2}");
    assert_eq!(log_ids(&c2_page).len(), 3, "{c2_page}");
    assert!(!c2_page.contains("Counsel private marker") && !c2_page.contains("Counsel draft marker"), "{c2_page}");
    let c2_oldest = log_ids(&c2_page)[0].clone();
    assert!(c2_page.contains(&format!("Older messages remain before {c2_oldest}.")), "{c2_page}");

    // counsel1 searching with `--find` matches non-sibling text case-insensitively while
    // NOT returning a matching message from counsel2 (sibling Counsel).
    scene.cf4(&["say", "chief", "Needle visible report"]);
    let (ok_sib, _, err_sib) = scene.cf4_as_raw("counsel2", &["say", "person", "Needle sibling secret"]);
    assert!(ok_sib, "{err_sib}");
    let (ok_find, found, err_find) = scene.cf4_as_raw("counsel1", &["messages", "--all", "--find", "needle"]);
    assert!(ok_find, "{err_find}");
    assert!(found.contains("Needle visible report"), "{found}");
    assert!(!found.contains("Needle sibling secret"), "{found}");
    assert!(!found.contains("Counsel private marker"), "{found}");
    // Case-insensitive: upper-case query matches the mixed-case seeds.
    let (ok_case, found_case, err_case) = scene.cf4_as_raw("counsel1", &["messages", "--all", "--find", "PAGING SEED"]);
    assert!(ok_case, "{err_case}");
    assert!(found_case.contains("Paging seed 1"), "{found_case}");

    // The person reads a screen as JSON through the unified `BoardCall::Screen` path.
    let (ok_scr, out_scr, err_scr) = scene.cf4_raw(&["--json", "screen", "chief"]);
    assert!(ok_scr, "{err_scr}");
    match serde_json::from_str::<BoardReply>(&out_scr).unwrap() {
        BoardReply::Screen { member, .. } => assert_eq!(member, "chief"),
        other => panic!("{other:?}\n{out_scr}"),
    }
}
