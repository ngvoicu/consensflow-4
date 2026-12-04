//! Integration suite: task/feature lifecycle, leads, roles/tiers/slots, failover, and project metadata.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;

#[test]
fn a_question_goes_up_its_answer_comes_back_and_the_person_accepts() {
    let scene = Scene::new(Door::File);
    scene.member(
        "chief",
        "chief",
        &[&format!("cf4 inbox > {} && cf4 answer m-2 'Use hi.'", scene.o("question.txt")), "cf4 inbox > /dev/null"],
    );
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null && cf4 ask 'Which greeting?'",
            &format!("cf4 inbox > {} && echo hi > hello.txt && cf4 task finish 'used hi'", scene.o("answer.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    let question = scene.out("question.txt");
    assert!(question.contains("question from w1 · T-1"), "{question}");
    assert!(question.contains("Which greeting?"), "{question}");
    assert!(question.contains("cf4 answer m-2"), "{question}");
    let answer = scene.out("answer.txt");
    assert!(answer.contains("answer from chief · T-1 · answers m-2"), "{answer}");
    assert!(answer.contains("Use hi."), "{answer}");

    let accepted = scene.accept("T-1");
    assert!(accepted.contains("T-1 is accepted"), "{accepted}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
    assert!(scene.project.join("hello.txt").exists());
}

#[test]
fn each_change_of_the_board_is_announced_with_a_number_that_counts_up() {
    // A window keeps the board it shows up to date by these: each says which board and
    // carries a number, and the board as asked for says which number it is as of. A board
    // as of an older number than the last one announced is out of date.
    let scene = Scene::new(Door::TypedLine);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    let before = scene.board().change;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (client, _) =
        runtime.block_on(async { HostClient::connect(&scene.host.socket, "the person's window").await.unwrap() });
    let mut events = client.subscribe();

    scene.cf4(&["task", "new", "One"]);
    scene.cf4(&["task", "new", "Two"]);
    let after = scene.board();
    assert!(after.change > before, "{} then {}", before, after.change);

    let mut announced = Vec::new();
    runtime.block_on(async {
        let until = tokio::time::Instant::now() + Duration::from_millis(500);
        while let Ok(Ok(event)) = tokio::time::timeout_at(until, events.recv()).await {
            if let cf_proto::HostEvent::BoardChanged { project, change, .. } = event {
                assert_eq!(project, after.project.slug);
                announced.push(change);
            }
        }
    });
    assert!(announced.len() >= 2, "{announced:?}");
    assert!(announced.windows(2).all(|pair| pair[0] < pair[1]), "{announced:?}");
    assert!(announced.iter().all(|change| *change > before), "{announced:?}");
    // Asked for after the last announcement, the board is as of that number or a later one.
    let last = *announced.last().unwrap();
    assert!(scene.board().change >= last);
}

#[test]
fn a_project_is_renamed_and_described_and_is_still_found_by_its_short_name() {
    let scene = Scene::new(Door::TypedLine);
    let seen = scene.o("member-board.json");
    scene.member("chief", "chief", &[&format!("cf4 --json board > {seen}; cf4 inbox > /dev/null")]);

    assert_eq!(
        scene.cf4(&["project", "rename", "The", "demo"]),
        "demo is now The demo. Its short name for cf4 stays demo.\n"
    );
    assert_eq!(scene.cf4(&["project", "describe", "what it is for"]), "The description of The demo is saved.\n");
    // Shown by its new name, and found by its short name from anywhere.
    let board = scene.board();
    assert_eq!((board.project.slug.as_str(), board.project.name.as_str()), ("demo", "The demo"));
    assert_eq!(board.project.description.as_deref(), Some("what it is for"));
    let elsewhere = Program::new(env!("CARGO_BIN_EXE_cf4"))
        .args(["--project", "demo", "board"])
        .cwd(&scene.root)
        .env("CF4_SOCKET", &scene.host.socket)
        .output()
        .unwrap();
    assert!(elsewhere.success());
    assert!(String::from_utf8_lossy(&elsewhere.stdout).starts_with("The demo ("));
    // The list has the short name, the name, the folder and what was written of it.
    let list = scene.cf4(&["project", "list"]);
    assert_eq!(list, format!("demo  The demo  {}  what it is for\n", scene.project.display()));

    // No member is told what the person wrote of the project: not on its board, and not in
    // the list of projects.
    scene.cf4(&["say", "chief", "Look at the board."]);
    wait(10, "the Chief to have looked at its board", || {
        std::fs::read_to_string(&seen).is_ok_and(|text| text.contains("\"reply\""))
    });
    let theirs: BoardReply = serde_json::from_str(&std::fs::read_to_string(&seen).unwrap()).unwrap();
    let BoardReply::Board { board: theirs } = theirs else { panic!("{theirs:?}") };
    assert_eq!(theirs.project.name, "The demo");
    assert_eq!(theirs.project.description, None);

    // Left empty, the description is taken away; a name is refused when it is not one.
    assert_eq!(scene.cf4(&["project", "describe", ""]), "The demo has no description.\n");
    assert_eq!(scene.board().project.description, None);
    let (ok, _, why) = scene.cf4_raw(&["project", "rename", &"n".repeat(101)]);
    assert!(!ok && why.contains("at most 100 characters"), "{why}");
    assert_eq!(scene.board().project.name, "The demo");
}

#[test]
fn a_change_of_the_list_of_projects_is_announced_as_one() {
    // A window lists the projects, and asks for the list again when told it changed: a
    // project added, renamed or described. Any other change of a board is not one.
    let scene = Scene::new(Door::TypedLine);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (client, _) =
        runtime.block_on(async { HostClient::connect(&scene.host.socket, "the person's window").await.unwrap() });
    let mut events = client.subscribe();
    let mut heard = || {
        let mut all = Vec::new();
        runtime.block_on(async {
            let until = tokio::time::Instant::now() + Duration::from_millis(400);
            while let Ok(Ok(event)) = tokio::time::timeout_at(until, events.recv()).await {
                if let cf_proto::HostEvent::BoardChanged { listed, .. } = event {
                    all.push(listed);
                }
            }
        });
        all
    };

    scene.cf4(&["task", "new", "One"]);
    assert_eq!(heard(), [false]);
    scene.cf4(&["project", "rename", "Renamed"]);
    assert_eq!(heard(), [true]);
    scene.cf4(&["project", "describe", "said of it"]);
    assert_eq!(heard(), [true]);
    let other = scene.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("README.md"), "other\n").unwrap();
    scene.cf4(&["project", "add", &other.to_string_lossy()]);
    assert_eq!(heard(), [true]);
}

#[test]
fn a_member_is_changed_and_runs_on_what_it_was_changed_to_from_its_next_start() {
    let scene = Scene::new(Door::TypedLine);
    let first = scene.o("first.txt");
    let second = scene.o("second.txt");
    scene.member("w1", "worker", &[&format!("cf4 inbox > /dev/null; echo ran > {first}; cf4 task finish one")]);
    scene.cf4(&["task", "new", "One", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    assert!(std::path::Path::new(&first).exists());
    scene.accept("T-1");
    wait(10, "its terminal to be ended with its task", || !member_shown(&scene, "w1").running);

    // What it runs on is said whole, as when it was added: here, another steps file.
    let steps = scene.root.join("w1-changed.steps");
    std::fs::write(&steps, format!("cf4 inbox > /dev/null; echo ran > {second}; cf4 task finish two\n")).unwrap();
    assert_eq!(
        scene.cf4(&["team", "change", "w1", "--harness", "scripted", "--model", "m-2", "--", &steps.to_string_lossy()]),
        "w1 runs on scripted (m-2) from its next start.\n"
    );
    let now = member_shown(&scene, "w1");
    assert_eq!((now.harness.as_str(), now.model.as_deref()), ("scripted", Some("m-2")));
    assert_eq!(now.args, [steps.to_string_lossy().into_owned()]);

    scene.cf4(&["task", "new", "Two", "--to", "w1"]);
    scene.wait_task("T-2", TaskState::Done);
    assert!(std::path::Path::new(&second).exists(), "its next terminal ran what it had before");

    // A harness this host does not know is refused, and the member is as it was.
    let (ok, _, why) = scene.cf4_raw(&["team", "change", "w1", "--harness", "nonesuch"]);
    assert!(!ok && why.contains("no harness is named"), "{why}");
    assert_eq!(member_shown(&scene, "w1").harness, "scripted");
    let (ok, _, why) = scene.cf4_raw(&["team", "change", "nobody", "--harness", "scripted"]);
    assert!(!ok && why.contains("no team member is named nobody"), "{why}");
}

#[test]
fn a_project_is_started_with_its_staff_and_its_chief_at_once_or_not_at_all() {
    let scene = Scene::new(Door::TypedLine);
    let folder = scene.root.join("fresh");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("README.md"), "fresh\n").unwrap();
    let steps = scene.root.join("fresh.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null\n").unwrap();
    let member = |name: &str, role: cf_proto::MemberRole, harness: &str| cf_proto::board::MemberSpec {
        tier: None,
        roles: Vec::new(),
        backup_of: None,
        own_hands: false,
        name: name.to_owned(),
        role,
        harness: harness.to_owned(),
        model: None,
        effort: None,
        read: None,
        args: vec![steps.to_string_lossy().into_owned()],
    };
    let start = |members: Vec<cf_proto::board::MemberSpec>, dir: &Path| {
        asked(
            &scene,
            cf_proto::BoardCall::ProjectStart {
                dir: dir.to_string_lossy().into_owned(),
                name: Some("Fresh start".to_owned()),
                members,
            },
        )
    };
    let projects = || scene.cf4(&["project", "list"]);
    let before = projects();

    // A member that cannot be added, a harness the host does not know, a folder that is not
    // there: nothing is added.
    use cf_proto::MemberRole::{Chief, Worker};
    for refused in [
        start(vec![member("chief", Chief, "scripted"), member("Not Plain", Worker, "scripted")], &folder),
        start(vec![member("chief", Chief, "nonesuch")], &folder),
        start(vec![member("chief", Chief, "scripted")], &scene.root.join("no-such-folder")),
    ] {
        assert!(matches!(refused, HostResponse::Error { .. }), "{refused:?}");
    }
    assert_eq!(projects(), before);

    // All of it: the project, its members, and its Chief's terminal up with nothing sent to it.
    let started = start(vec![member("chief", Chief, "scripted"), member("w1", Worker, "scripted")], &folder);
    let HostResponse::Board { reply } = started else { panic!("{started:?}") };
    let BoardReply::ProjectStarted { project, chief_failed, .. } = *reply else { panic!("{reply:?}") };
    assert_eq!((project.slug.as_str(), project.name.as_str()), ("fresh-start", "Fresh start"));
    assert_eq!(chief_failed, None);
    let board = || {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", "fresh-start", "--json", "board"])
            .cwd(&scene.root)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        match serde_json::from_slice::<BoardReply>(&done.stdout).unwrap() {
            BoardReply::Board { board } => board,
            other => panic!("{other:?}"),
        }
    };
    let members = board().members;
    assert_eq!(members.iter().map(|member| member.name.as_str()).collect::<Vec<_>>(), ["chief", "w1"]);
    wait(10, "the Chief's terminal to be up", || {
        board().members.iter().any(|member| member.name == "chief" && member.running)
    });
    // A worker with no task has nowhere to work yet.
    assert!(!board().members.iter().any(|member| member.name == "w1" && member.running));

    // The same folder is not started a second time.
    let again = start(vec![member("lead9", cf_proto::MemberRole::Lead, "scripted")], &folder);
    let HostResponse::Error { message, .. } = again else { panic!("{again:?}") };
    assert!(message.contains("is a project already: Fresh start"), "{message}");
    assert_eq!(board().members.len(), 2);
}

#[test]
fn the_harnesses_a_host_runs_are_listed_with_whether_each_is_installed() {
    let scene = Scene::new(Door::TypedLine);
    assert_eq!(scene.cf4(&["harnesses"]), "codex  installed\nother  installed\nscripted  installed\n");
    let listed = asked(&scene, cf_proto::BoardCall::Harnesses);
    let HostResponse::Board { reply } = listed else { panic!("{listed:?}") };
    assert_eq!(
        *reply,
        BoardReply::Harnesses {
            harnesses: vec![
                cf_proto::board::HarnessView {
                    id: "codex".to_owned(),
                    display_name: "codex".to_owned(),
                    installed: true,
                    can_generate_images: false,
                    supports_mcp: false,
                    version: None,
                    readiness: Some(cf_proto::HarnessReadiness::NeedsLogin),
                    detail: Some("sign in on this host to use this harness".to_owned()),
                },
                cf_proto::board::HarnessView {
                    id: "other".to_owned(),
                    display_name: "other".to_owned(),
                    installed: true,
                    can_generate_images: false,
                    supports_mcp: false,
                    version: None,
                    readiness: Some(cf_proto::HarnessReadiness::Unknown),
                    detail: None,
                },
                cf_proto::board::HarnessView {
                    id: "scripted".to_owned(),
                    display_name: "scripted".to_owned(),
                    installed: true,
                    can_generate_images: false,
                    supports_mcp: false,
                    version: None,
                    readiness: Some(cf_proto::HarnessReadiness::Unknown),
                    detail: None,
                },
            ]
        }
    );
}

/// Through the host and cf4: the suggested team, as it is shipped, whatever harnesses this
/// host runs (the window skips, and says, a member on one not found here). It only looks.
#[test]
fn the_suggested_team_is_served_as_it_is_shipped_and_only_looks() {
    let scene = Scene::new(Door::TypedLine);
    let board = scene.cf4(&["board"]);
    let said = scene.cf4(&["team", "suggested"]);
    assert!(said.starts_with("The team ConsensFlow itself is built with"), "{said}");
    assert!(said.contains("\n  critical worker on claude · claude-opus-5-5 · medium\n"), "{said}");
    assert!(said.contains("\n  critical architect, advisor, reviewer on claude · claude-fable-5-2 · high\n"), "{said}");
    assert!(said.ends_with("\n  designer on codex\n"), "{said}");
    let served = asked(&scene, cf_proto::BoardCall::SuggestedTeam);
    let HostResponse::Board { reply } = served else { panic!("{served:?}") };
    let BoardReply::SuggestedTeam { team } = *reply else { panic!("{reply:?}") };
    assert_eq!(team.members.len(), 7);
    assert_eq!(scene.cf4(&["board"]), board, "it added nobody");
}

#[test]
fn a_harness_lists_its_models_and_a_pick_it_does_not_list_is_refused() {
    let scene = Scene::new(Door::TypedLine);
    assert_eq!(
        scene.cf4(&["models", "scripted"]),
        "m-1 (m-1 low,high) · default · effort low, high\nm-2 (m-2 low,high) · effort low, high\nm-3\n"
    );
    let listed = asked(&scene, cf_proto::BoardCall::Models { harness: "scripted".to_owned(), refresh: false });
    let HostResponse::Board { reply } = listed else { panic!("{listed:?}") };
    let BoardReply::Models { listing, read, .. } = *reply else { panic!("{reply:?}") };
    assert_eq!(listing.models.len(), 3);
    assert!(read.is_some());
    for (model, effort, why) in [
        ("nope", None, "scripted lists no model nope"),
        ("m-1", Some("max"), "takes the effort low, high; not max"),
        ("m-3", Some("low"), "has no choice of effort"),
    ] {
        let mut line = vec!["team", "add", "w9", "--harness", "scripted", "--model", model];
        if let Some(effort) = effort {
            line.extend(["--effort", effort]);
        }
        let said = scene.cf4_fails(&line);
        assert!(said.contains(why), "{model} {effort:?}: {said}");
    }
    assert!(scene.board().members.iter().all(|member| member.name != "w9"));
    // An effort with no model is the model's to say.
    assert!(scene
        .cf4_fails(&["team", "add", "w9", "--harness", "scripted", "--effort", "low"])
        .contains("name the model too"));
}

#[test]
fn a_member_is_launched_with_its_model_and_effort() {
    let scene = Scene::new(Door::TypedLine);
    let file = scene.root.join("w1.steps");
    std::fs::write(
        &file,
        format!("printf '%s %s' \"$STANDIN_MODEL\" \"$STANDIN_EFFORT\" > {}\n", scene.o("launched.txt")),
    )
    .unwrap();
    scene.cf4(&[
        "team",
        "add",
        "w1",
        "--harness",
        "scripted",
        "--model",
        "m-2",
        "--effort",
        "high",
        "--",
        &file.to_string_lossy(),
    ]);
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    wait(20, "w1 to run its step", || {
        std::fs::read_to_string(scene.o("launched.txt")).is_ok_and(|said| !said.is_empty())
    });
    assert_eq!(std::fs::read_to_string(scene.o("launched.txt")).unwrap(), "m-2 high");
}

#[test]
fn a_members_model_and_effort_are_kept_and_shown_and_changed() {
    let scene = Scene::new(Door::TypedLine);
    scene.cf4(&["team", "add", "w1", "--harness", "scripted", "--model", "m-1", "--effort", "low"]);
    let w1 = || scene.board().members.into_iter().find(|member| member.name == "w1").unwrap();
    assert_eq!((w1().model.as_deref(), w1().effort.as_deref()), (Some("m-1"), Some("low")));
    scene.cf4(&["team", "change", "w1", "--harness", "scripted", "--model", "m-2", "--effort", "high"]);
    assert_eq!((w1().model.as_deref(), w1().effort.as_deref()), (Some("m-2"), Some("high")));
    scene.cf4(&["team", "change", "w1", "--harness", "scripted"]);
    assert_eq!((w1().model, w1().effort), (None, None));
}

#[test]
fn a_members_own_arguments_naming_its_model_and_effort_are_what_the_board_shows_and_are_passed_once() {
    let scene = Scene::new(Door::TypedLine);
    let file = scene.root.join("w1.steps");
    std::fs::write(
        &file,
        format!(
            "printf '%s|%s|%s' \"$STANDIN_MODEL\" \"$STANDIN_EFFORT\" \"$STANDIN_ARGS\" > {}\n",
            scene.o("launched.txt")
        ),
    )
    .unwrap();
    let file = file.to_string_lossy().into_owned();
    // As a member was given them before models were picked from lists: a model of its own
    // (not in the list), and an effort, in its own arguments, which come last and win.
    scene.cf4(&[
        "team",
        "add",
        "w1",
        "--harness",
        "scripted",
        "--model",
        "m-1",
        "--",
        &file,
        "--model",
        "m-9",
        "--keep",
        "--effort",
        "high",
    ]);
    let w1 = || scene.board().members.into_iter().find(|member| member.name == "w1").unwrap();
    let shown = |member: cf_proto::MemberView| (member.model, member.model_name, member.effort, member.args);
    let as_it_runs = (
        Some("m-9".to_owned()),
        Some("m-9".to_owned()),
        Some("high".to_owned()),
        vec![file.clone(), "--keep".to_owned()],
    );
    assert_eq!(shown(w1()), as_it_runs);
    // Launched on what the board shows, each passed once; the rest of its arguments as they were.
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    wait(20, "w1 to run its step", || {
        std::fs::read_to_string(scene.o("launched.txt")).is_ok_and(|said| !said.is_empty())
    });
    assert_eq!(std::fs::read_to_string(scene.o("launched.txt")).unwrap(), format!("m-9|high|{file} --keep"));
    // Saved as the window shows it, untouched: kept as it runs, though m-9 is in no list.
    scene.cf4(&[
        "team",
        "change",
        "w1",
        "--harness",
        "scripted",
        "--model",
        "m-9",
        "--effort",
        "high",
        "--",
        &file,
        "--keep",
    ]);
    assert_eq!(shown(w1()), as_it_runs);
    // Another model picked: that is what it runs on, and its other arguments stay.
    scene.cf4(&[
        "team",
        "change",
        "w1",
        "--harness",
        "scripted",
        "--model",
        "m-2",
        "--effort",
        "low",
        "--",
        &file,
        "--keep",
    ]);
    assert_eq!(
        shown(w1()),
        (
            Some("m-2".to_owned()),
            Some("m-2".to_owned()),
            Some("low".to_owned()),
            vec![file.clone(), "--keep".to_owned()]
        )
    );
}

#[test]
fn a_member_changed_while_its_terminal_runs_says_what_that_terminal_was_started_on() {
    // What the board shows of a running terminal (working, idle) is that terminal's: beside
    // a harness that has not run yet it would say the new one is idle.
    let scene = a_worker_resting_in_the_middle_of_its_task();
    let before = member_shown(&scene, "w1");
    assert!(before.running);
    assert_eq!(before.started_on, None);

    let args = before.args.clone();
    let mut change = vec!["team", "change", "w1", "--harness", "scripted", "--model", "m-3", "--"];
    change.extend(args.iter().map(String::as_str));
    assert_eq!(
        scene.cf4(&change),
        "w1 runs on scripted (m-3) from its next start. The terminal it has now goes on as it was started.\n"
    );
    let now = member_shown(&scene, "w1");
    assert!(now.running);
    assert_eq!(now.model.as_deref(), Some("m-3"));
    assert_eq!(now.started_on.as_deref(), Some("scripted"));
    let board = scene.cf4(&["board"]);
    assert!(
        board.contains("w1  standard worker  scripted (m-3), from its next start; its terminal runs scripted  "),
        "{board}"
    );

    // Its next terminal is started on what it was changed to, and the board says only that.
    scene.cf4(&["team", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !member_shown(&scene, "w1").running);
    assert_eq!(member_shown(&scene, "w1").started_on, None);
    assert_eq!(scene.cf4(&["team", "start", "w1"]), "w1 is started.\n");
    let again = member_shown(&scene, "w1");
    assert!(again.running);
    assert_eq!(again.started_on, None);
}

const LEAD_OPENS_AND_GIVES: &str = "cf4 inbox > /dev/null && cf4 feature open 'Say hi' --brief 'A file hello.txt holding the single word hi.' > /dev/null && cf4 task new 'Write hi' --brief 'Write the single word hi into hello.txt.' --to w1 > /dev/null";

const LEAD_CHECKS_AND_FINISHES: &str = "cf4 inbox > /dev/null && grep -qx hi hello.txt && cf4 task accept T-2 > /dev/null && cf4 task finish 'hello.txt holds hi: w1 wrote it, and I read it myself' > /dev/null";

const WORKER_WRITES_HI: &str =
    "cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'wrote hi into hello.txt'";

/// The Lead demo on the stand-in. The person briefs a lead while the Chief is stopped. The
/// lead builds A (T-1) with w1, finishes it, and starts B (T-3) at once, giving its task (T-4)
/// to w2. Away the whole time, the Chief is brought nothing but A's one result. Brought back,
/// it finds that hello.txt was changed (a planted defect) and sends A back while B is under way;
/// the lead fixes A beside B and finishes it again; the Chief checks A, and then B. The demo's
/// verdict passes, and nothing was relayed.
#[test]
fn a_lead_finishes_a_and_starts_b_while_the_chief_is_away_and_the_chief_sends_a_defect_of_a_back_while_b_is_under_way()
{
    let scene = Scene::new(Door::TypedLine);
    let (chief_read, lead_read, go_b) = (scene.o("chief-read.txt"), scene.o("lead-read.txt"), scene.o("go-b"));
    scene.member(
        "chief",
        "chief",
        &[
            &format!("cf4 inbox > {chief_read} && (grep -qx hi hello.txt || cf4 task rework T-1 \"hello.txt holds $(cat hello.txt), not hi\" > /dev/null)"),
            &format!("cf4 inbox >> {chief_read} && grep -qx hi hello.txt && cf4 task check T-1 'read hello.txt: it holds hi' > /dev/null"),
            &format!("cf4 inbox >> {chief_read} && grep -qx bye bye.txt && cf4 task check T-3 'read bye.txt: it holds bye' > /dev/null"),
        ],
    );
    scene.cf4(&["team", "stop", "chief"]);
    scene.member(
        "lead1",
        "lead",
        &[
            LEAD_OPENS_AND_GIVES,
            &format!(
                "{LEAD_CHECKS_AND_FINISHES} && cf4 feature open 'Say bye' --brief 'bye.txt holding bye' > /dev/null && \
                 cf4 task new 'Write bye' --brief 'Write the single word bye into bye.txt.' --to w2 > /dev/null"
            ),
            &format!("cf4 inbox > {lead_read} && echo hi > hello.txt && cf4 task finish T-1 'hello.txt holds hi again; I read it' > /dev/null"),
            "cf4 inbox > /dev/null && grep -qx bye bye.txt && cf4 task accept T-4 > /dev/null && cf4 task finish 'bye.txt holds bye; I read it' > /dev/null",
        ],
    );
    scene.member("w1", "worker", &[WORKER_WRITES_HI]);
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!("cf4 inbox > /dev/null && while [ ! -f {go_b} ]; do sleep 0.1; done && echo bye > bye.txt && cf4 task finish 'wrote bye'")],
    );
    scene.cf4(&["say", "lead1", "A, then B: hello.txt holding hi, then bye.txt holding bye."]);

    // Away: A finished, B in hand, A's one result waiting for the Chief, said by the demo's
    // own first look.
    let away = Program::new(env!("CARGO_BIN_EXE_cf4-demo-verdict"))
        .args(["--lead-away", "lead1"])
        .args([scene.project.as_os_str()])
        .args(["30"])
        .env("CF4_SOCKET", &scene.host.socket)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&away.stdout);
    assert!(away.success() && said.ends_with("FEATURES T-1 T-3\n"), "{said}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Finished), "the lead accepted its worker's task");
    assert!(scene.cf4(&["board"]).contains("T-1  finished by lead1  lead1  Say hi"), "{}", scene.cf4(&["board"]));
    assert!(member_shown(&scene, "lead1").running, "a lead's terminal is its own across its features");
    assert_eq!(waiting_for(&scene, "chief"), [(cf_proto::MessageKind::Result, Some(1))]);

    // The planted defect, and the Chief back.
    std::fs::write(scene.project.join("hello.txt"), "hi!\n").unwrap();
    scene.cf4(&["team", "start", "chief"]);
    scene.wait_task("T-1", TaskState::Reopened);
    // B, and its worker's task, go on as they were.
    assert_eq!(scene.task_state("T-3"), Some(TaskState::Working));
    assert_eq!(scene.task_state("T-4"), Some(TaskState::Working));
    // Fixed beside B and finished again; only then may B's worker finish.
    scene.wait_task("T-1", TaskState::Checked);
    let defect = scene.out("lead-read.txt");
    assert!(defect.contains("task from chief · T-1") && defect.contains("hello.txt holds hi!, not hi"), "{defect}");
    assert!(defect.contains("T-3 stays in your hand as it is"), "{defect}");
    std::fs::write(&go_b, "").unwrap();
    scene.wait_task("T-3", TaskState::Checked);

    let brought = scene.out("chief-read.txt");
    assert_eq!(brought.matches("result from lead1 · T-1").count(), 2, "one for each finish: {brought}");
    assert_eq!(brought.matches("result from lead1 · T-3").count(), 1, "{brought}");
    assert!(brought.contains("cf4 task check T-1"), "{brought}");
    let checked = scene.cf4(&["task", "show", "T-1"]);
    assert!(checked.contains("Checked by chief: read hello.txt: it holds hi"), "{checked}");
    // What the Chief verified is written to the person by the board, in the Chief's words.
    let for_you = scene.cf4(&["messages"]);
    assert!(
        for_you.contains("T-1, finished by lead1, is checked. What I verified myself: read hello.txt: it holds hi"),
        "{for_you}"
    );

    let done = Program::new(env!("CARGO_BIN_EXE_cf4-demo-verdict"))
        .args(["--lead-demo", "lead1"])
        .args([scene.project.as_os_str()])
        .args(["30", "T-1", "hello.txt", "hi", "T-3", "bye.txt", "bye"])
        .env("CF4_SOCKET", &scene.host.socket)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&done.stdout);
    assert!(done.success() && said.starts_with("DEMO PASSED") && said.contains("while T-3 was under way"), "{said}");
}

/// A feature given to a lead by the person, as a task: the lead finishes it, and its result
/// goes to the Chief, which checks it rather than accepting it. Sent back after the lead has
/// opened its next, it is reopened beside that one, which stays in the lead's hand.
#[test]
fn a_feature_given_to_a_lead_is_finished_by_it_checked_by_the_chief_and_comes_back_beside_the_next() {
    let scene = Scene::new(Door::TypedLine);
    let (rework, accept, chief_read) = (scene.o("rework.txt"), scene.o("accept.txt"), scene.o("chief-read.txt"));
    scene.member(
        "chief",
        "chief",
        &[
            &format!("cf4 inbox > {chief_read}; cf4 task accept T-1 > {accept} 2>&1; cf4 task check T-1 'read hello.txt: hi' > /dev/null"),
            &format!("cf4 inbox > /dev/null; cf4 task rework T-1 'hello.txt must also say bye' > {rework} 2>&1"),
        ],
    );
    scene.member(
        "lead1",
        "lead",
        &[
            "cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt holds hi; I wrote and read it myself' > /dev/null",
            "cf4 inbox > /dev/null && cf4 feature open 'Next' --brief 'another feature' > /dev/null && cf4 task new 'Part' --to w1 > /dev/null",
            "cf4 inbox > /dev/null",
        ],
    );
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    // Given by the person, as a task: the lead holds it, and its result goes to the Chief.
    let given = scene.cf4(&["task", "new", "Say hi", "--brief", "hello.txt holding hi", "--to", "lead1"]);
    assert!(given.starts_with("T-1  queued  lead1  Say hi"), "{given}");
    scene.wait_task("T-1", TaskState::Checked);
    assert!(
        scene.out("chief-read.txt").contains("T-1 is finished by its lead, lead1"),
        "{}",
        scene.out("chief-read.txt")
    );
    // An accept is not a check: refused, with how to record one.
    assert!(scene.out("accept.txt").contains("cf4 task check T-1"), "{}", scene.out("accept.txt"));
    scene.cf4(&["say", "lead1", "Open the next one."]);
    scene.wait_task("T-2", TaskState::Working);
    // Its task read by w1 before anything is sent back, so that what is seen after is what
    // the send-back left.
    scene.wait_task("T-3", TaskState::Working);
    scene.cf4(&["say", "chief", "Send T-1 back."]);
    scene.wait_task("T-1", TaskState::Reopened);
    let said = scene.out("rework.txt");
    assert!(said.starts_with("T-1  reopened  lead1  Say hi"), "{said}");
    // The next stays in the lead's hand, and its task out with w1.
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));
    assert_eq!(scene.task_state("T-3"), Some(TaskState::Working));
}

/// The person's own flow, as the window's new-project form makes it: a plain folder, one lead
/// and no Chief, with its own hands on. The lead's terminal is started with the project; it is
/// told at its start that it does the work itself; briefed, it does the work itself (no worker
/// task), and its one result comes to the person. Turned off, it is told so, once.
#[test]
fn a_project_with_one_lead_and_no_chief_starts_its_lead_and_brings_you_its_result() {
    // Briefed with its first read, so that what it was told is in what it read.
    let scene =
        Scene::with(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: false, says: Says::Nothing });
    let folder = scene.root.join("fresh");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("README.md"), "fresh\n").unwrap();
    let (first, told) = (scene.o("first-read.txt"), scene.o("told.txt"));
    let lead_steps = scene.root.join("lead1.steps");
    std::fs::write(
        &lead_steps,
        format!(
            "cf4 inbox > {first} && cf4 feature open 'Say hi' --brief 'hello.txt holding hi' > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt holds hi; I wrote it and read it myself' > /dev/null\ncf4 inbox > {told}\n"
        ),
    )
    .unwrap();
    let worker_steps = scene.root.join("w1.steps");
    std::fs::write(&worker_steps, "cf4 inbox > /dev/null\n").unwrap();
    let spec = |name: &str, role, steps: &Path, own_hands| cf_proto::board::MemberSpec {
        tier: None,
        roles: Vec::new(),
        backup_of: None,
        name: name.to_owned(),
        role,
        harness: "scripted".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: vec![steps.to_string_lossy().into_owned()],
        own_hands,
    };
    let started = asked(
        &scene,
        cf_proto::BoardCall::ProjectStart {
            dir: folder.to_string_lossy().into_owned(),
            name: Some("Solo".to_owned()),
            members: vec![
                spec("lead1", cf_proto::MemberRole::Lead, &lead_steps, true),
                spec("w1", cf_proto::MemberRole::Worker, &worker_steps, false),
            ],
        },
    );
    let HostResponse::Board { reply } = started else { panic!("{started:?}") };
    let BoardReply::ProjectStarted { chief_failed, not_started, .. } = *reply else { panic!("{reply:?}") };
    assert_eq!((chief_failed, not_started), (None, Vec::new()));
    let cf4 = |args: &[&str]| {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", "solo"])
            .args(args)
            .cwd(&scene.root)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        assert!(done.success(), "{args:?}: {}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8_lossy(&done.stdout).into_owned()
    };
    // The lead's terminal is up with the project, before anything is written to it.
    wait(10, "the lead's terminal", || {
        cf4(&["board"]).lines().any(|line| line.starts_with("  lead1  lead (own hands)  scripted  idle"))
    });
    cf4(&["say", "lead1", "Get hello.txt holding hi added."]);
    wait(20, "the lead's finish", || cf4(&["board"]).contains("T-1  finished by lead1"));
    let read = scene.out("first-read.txt");
    assert!(read.contains("Do with your own hands is on") && !read.contains("own hands is off"), "{read}");
    // It did the work itself: no task was given to a worker.
    assert!(!cf4(&["board"]).contains("T-2"), "{}", cf4(&["board"]));
    // Its one result came to the person.
    let yours = cf4(&["messages"]);
    assert_eq!(yours.matches("result from lead1 · T-1").count(), 1, "{yours}");
    // Turned off: told once.
    assert!(cf4(&["team", "hands", "lead1", "off"]).contains("lead1's own hands is off"));
    cf4(&["team", "hands", "lead1", "off"]);
    wait(20, "the lead to be told", || scene.out("told.txt").contains("turned \"do with your own hands\" off"));
    assert_eq!(scene.out("told.txt").matches("own hands").count(), 1, "{}", scene.out("told.txt"));
    assert!(cf4(&["board"]).contains("lead1  lead  scripted"));
}

/// Through the host: a worker is given two tasks at once, one by tier and one by name. Each is
/// given at once and runs in a terminal of its own, on a conversation of its own, and reads
/// its own task and nothing of the other's. Each is finished and accepted apart: accepting the
/// first ends its terminal alone, and the second goes on in its own until it is accepted too.
#[test]
fn two_tasks_given_to_one_worker_at_once_run_in_terminals_of_their_own_and_are_accepted_apart() {
    let scene = Scene::new(Door::TypedLine);
    // The second task's terminal holds its turn until it is let go.
    std::fs::write(scene.out.join("hold-2"), "").unwrap();
    let then = format!(
        "cf4 inbox > {out}/read-$t.txt; if [ -f {out}/hold-$t ]; then while [ ! -f {out}/go-$t ]; do sleep 0.1; done; fi; \
         cf4 task finish \"did T-$t\" > /dev/null",
        out = scene.out.display()
    );
    let steps = steps_of_each_task(&scene, &then);
    scene.member_tiered("w1", "worker", "standard", &steps.iter().map(String::as_str).collect::<Vec<_>>());
    let by_tier = scene.cf4(&["task", "new", "A", "--brief", "Do A.", "--tier", "standard"]);
    assert!(by_tier.starts_with("T-1  queued  w1  A"), "{by_tier}");
    // It holds T-1: T-2 is given all the same, at once, and does not wait in a line.
    let by_name = scene.cf4(&["task", "new", "B", "--brief", "Do B.", "--to", "w1"]);
    assert!(by_name.starts_with("T-2  queued  w1  B"), "{by_name}");
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Working);
    // Each terminal read its own task, and nothing of the other's.
    let (read_1, read_2) = (scene.out("read-1.txt"), scene.out("read-2.txt"));
    assert!(read_1.contains("T-1: A") && !read_1.contains("T-2"), "{read_1}");
    assert!(read_2.contains("T-2: B") && !read_2.contains("T-1"), "{read_2}");
    // Each was started on a new conversation of its own, written down for its task.
    let started = std::fs::read_to_string(scene.root.join("w1.steps.conversations")).unwrap();
    assert_eq!(started.lines().filter(|line| line.starts_with("new ")).count(), 2, "{started}");
    let conversations = conversations_of_each_task(&scene);
    assert_eq!(conversations.len(), 2, "{conversations:?}");
    assert_ne!(conversations[0].1, conversations[1].1, "{conversations:?}");
    let store = store_of(&scene);
    let w1 = store.member_by_name(store.projects().unwrap()[0].id, "w1").unwrap().unwrap();
    for (task, conversation) in &conversations {
        let kept =
            store.conversation_of(w1.id, Some(task.parse().unwrap())).unwrap().map(|(_, name)| format!("new {name}"));
        assert_eq!(kept.as_deref(), Some(conversation.as_str()), "T-{task}");
    }
    // Two terminals on the board, oldest task first, each under w1's line.
    let shown = member_shown(&scene, "w1");
    let tasks: Vec<Option<&str>> = shown.terminals.iter().map(|terminal| terminal.task.as_deref()).collect();
    assert_eq!(tasks, [Some("T-1"), Some("T-2")], "{shown:?}");
    assert!(shown.terminals.iter().all(|terminal| terminal.running), "{shown:?}");
    let second = shown.terminals[1].pane_id.clone();
    assert_eq!(shown.pane_id.as_deref(), Some(shown.terminals[0].pane_id.as_str()));
    let board = scene.cf4(&["board"]);
    assert!(
        board.contains("holds T-1, T-2")
            && board.contains("\n    T-1's terminal: ")
            && board.contains("\n    T-2's terminal: working"),
        "{board}"
    );

    // T-1 accepted while T-2's terminal is in the middle of its turn: only T-1's ends.
    scene.accept("T-1");
    let shown = member_shown(&scene, "w1");
    let tasks: Vec<Option<&str>> = shown.terminals.iter().map(|terminal| terminal.task.as_deref()).collect();
    assert_eq!(tasks, [Some("T-2")], "{shown:?}");
    assert_eq!(shown.terminals[0].pane_id, second, "T-2's terminal is the one it had");
    assert!(shown.terminals[0].running && shown.running, "{shown:?}");
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));

    // Let go, T-2 is finished in its own terminal and accepted apart.
    std::fs::write(scene.out.join("go-2"), "").unwrap();
    scene.wait_task("T-2", TaskState::Done);
    scene.accept("T-2");
    let shown = member_shown(&scene, "w1");
    assert!(shown.terminals.is_empty() && !shown.running, "{shown:?}");
    // Each terminal was started once, and nothing else was started for w1.
    let starts = std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap();
    assert_eq!(starts.lines().count(), 2, "{starts}");
    assert_eq!(scene.out("read-1.txt"), read_1, "T-1's terminal read nothing more");
}

/// Through the host and cf4: work given by role and tier goes to the member of its slot, and
/// the answer says to whom; a tier nobody of the role holds goes to the nearest one held, and
/// says so; with the slot's member stopped it waits in the slot's line, nobody's,
/// and the first of them started takes it and reads it. The board shows each member's tier and
/// whose line a task waits in.
#[test]
fn work_is_given_by_each_of_consensflow_3s_roles_and_tiers() {
    let scene = Scene::new(Door::TypedLine);
    for (name, role) in [("fd1", "frontend"), ("ar1", "architect"), ("re1", "researcher"), ("in1", "integrator")] {
        scene.member_tiered(
            name,
            role,
            "standard",
            &[&format!("cf4 inbox > {} && cf4 task finish 'done' > /dev/null", scene.o(&format!("{name}.txt")))],
        );
    }
    let board = scene.cf4(&["board"]);
    for line in [
        "  fd1  standard frontend  scripted",
        "  ar1  standard architect  scripted",
        "  re1  standard researcher  scripted",
        "  in1  standard integrator  scripted",
    ] {
        assert!(board.contains(line), "{line:?} in {board}");
    }
    for (title, role, name) in [
        ("Look", "frontend", "fd1"),
        ("Frame", "architect", "ar1"),
        ("Find", "researcher", "re1"),
        ("Bring together", "integrator", "in1"),
    ] {
        scene.cf4(&["task", "new", title, "--brief", &format!("{title}."), "--tier", "standard", "--role", role]);
        wait(20, &format!("{name} to read its task"), || scene.out(&format!("{name}.txt")).contains(title));
    }
    let refused = scene.cf4_fails(&["task", "new", "X", "--brief", "x", "--tier", "standard", "--role", "painter"]);
    assert!(
        refused.contains("worker, frontend, architect, researcher, advisor, reviewer, tester, integrator or designer"),
        "{refused}"
    );
}

#[test]
fn the_image_designer_runs_on_codex_alone_takes_its_task_with_no_tier_and_its_result_says_each_image() {
    let scene = Scene::new(Door::TypedLine);
    let file = scene.root.join("d1.steps");
    // It saves a 512 by 256 PNG where the order says, and names it.
    std::fs::write(
        &file,
        "cf4 inbox > /dev/null && mkdir -p images && printf '\\211PNG\\r\\n\\032\\n\\0\\0\\0\\rIHDR\\0\\0\\2\\0\\0\\0\\1\\0' > images/logo.png && cf4 task finish 'images/logo.png' > /dev/null\n",
    )
    .unwrap();
    let file = file.to_string_lossy().into_owned();
    for (line, why) in [
        (vec!["team", "add", "d1", "--role", "designer", "--harness", "scripted", "--", &file], "runs on Codex"),
        (
            vec!["team", "add", "d1", "--role", "designer", "--harness", "codex", "--model", "m-1", "--", &file],
            "no model or effort",
        ),
        (
            vec!["team", "add", "d1", "--role", "designer", "--harness", "codex", "--tier", "light", "--", &file],
            "has no work tier",
        ),
    ] {
        let said = scene.cf4_fails(&line);
        assert!(said.contains(why), "{why:?} in {said}");
    }
    assert!(scene
        .cf4_fails(&["task", "new", "Logo", "--brief", "Draw it.", "--role", "designer"])
        .contains("this project has no image designer"));
    scene.cf4(&["team", "add", "d1", "--role", "designer", "--harness", "codex", "--", &file]);
    assert!(scene
        .cf4_fails(&["team", "add", "d2", "--role", "designer", "--harness", "codex"])
        .contains("a project has one image designer: @d1"));
    assert!(scene
        .cf4_fails(&["task", "new", "Logo", "--brief", "Draw it.", "--role", "designer", "--tier", "light"])
        .contains("has no tier"));
    scene.cf4(&[
        "task",
        "new",
        "Logo",
        "--brief",
        "A 512 by 256 logo, saved to images/logo.png.",
        "--role",
        "designer",
    ]);
    scene.wait_task("T-1", TaskState::Done);
    let shown = scene.cf4(&["task", "show", "T-1"]);
    assert!(shown.contains("· images/logo.png: a PNG image, 512 × 256, 24 bytes"), "{shown}");
}

#[test]
fn work_given_by_role_and_tier_goes_to_a_member_of_them_or_waits_in_their_line_while_each_is_stopped() {
    let scene = Scene::new(Door::TypedLine);
    // Each of r1's terminals reads its own task into a file of the task's, and reports.
    let then = format!(
        "cf4 inbox > {out}/r1-$t.txt && cf4 task finish \"reviewed T-$t\" > /dev/null",
        out = scene.out.display()
    );
    let steps = steps_of_each_task(&scene, &then);
    scene.member_tiered("r1", "reviewer", "complex", &steps.iter().map(String::as_str).collect::<Vec<_>>());
    scene.member_tiered("w1", "worker", "light", &["cf4 inbox > /dev/null && cf4 task finish 'did it' > /dev/null"]);
    let board = scene.cf4(&["board"]);
    assert!(
        board.contains("  r1  complex reviewer  scripted") && board.contains("  w1  light worker  scripted"),
        "{board}"
    );

    let review =
        scene.cf4(&["task", "new", "Review A", "--brief", "Review A.", "--tier", "complex", "--role", "reviewer"]);
    assert!(review.contains("Given by role and tier to r1, a complex reviewer."), "{review}");
    // Critical is held by no reviewer: it goes to complex, the nearest, whose only member holds
    // a task already and is given this one beside it.
    let beside =
        scene.cf4(&["task", "new", "Review B", "--brief", "Review B.", "--tier", "critical", "--role", "reviewer"]);
    assert!(beside.starts_with("T-2  queued  r1  Review B"), "{beside}");
    assert!(
        beside.contains("Given by role and tier to r1, a complex reviewer.")
            && beside.contains("No reviewer is critical: it went to the nearest tier held, complex."),
        "{beside}"
    );
    // The light worker is not given a reviewer's task.
    assert!(waiting_for(&scene, "w1").is_empty());
    // Made again: nothing new.
    let (ok, _, again) =
        scene.cf4_raw(&["task", "new", "Review B", "--brief", "Review B.", "--tier", "critical", "--role", "reviewer"]);
    assert!(!ok && again.contains("T-2 is this task, from you, with this title and brief, for the complex reviewers (r1 has it). Nothing new was made"), "{again}");
    // A member and a tier together, or a role with no tier, are refused.
    assert!(scene.cf4_raw(&["task", "new", "X", "--to", "w1", "--tier", "light"]).2.contains("not both"));
    assert!(scene.cf4_raw(&["task", "new", "X", "--role", "reviewer"]).2.contains("name the tier too"));
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);
    assert!(scene.out("r1-2.txt").contains("T-2: Review B"), "{}", scene.out("r1-2.txt"));
    scene.accept("T-1");
    scene.accept("T-2");

    // With the complex reviewer slot's member stopped by the person, the next waits for the slot,
    // nobody's, and r1 started takes it and reads it.
    scene.cf4(&["team", "stop", "r1"]);
    let lined =
        scene.cf4(&["task", "new", "Review C", "--brief", "Review C.", "--tier", "complex", "--role", "reviewer"]);
    assert!(lined.starts_with("T-3  in line  the complex reviewers  Review C"), "{lined}");
    assert!(
        lined.contains("It waits for the complex reviewer slot: no team member there is free to take it"),
        "{lined}"
    );
    scene.cf4(&["team", "start", "r1"]);
    scene.wait_task("T-3", TaskState::Done);
    assert!(scene.out("r1-3.txt").contains("T-3: Review C"), "{}", scene.out("r1-3.txt"));
    assert_eq!(
        scene.board().tasks.iter().find(|t| t.id == "T-3").and_then(|t| t.assignee.clone()).as_deref(),
        Some("r1")
    );
    // The person changes a member's tier, at once; a lead's is refused.
    assert!(scene.cf4(&["team", "tier", "w1", "complex"]).contains("w1"));
    assert!(scene.cf4(&["board"]).contains("  w1  complex worker  scripted"), "{}", scene.cf4(&["board"]));
    assert!(scene
        .cf4_raw(&["team", "tier", "w1", "hard"])
        .2
        .contains("a work tier is critical, complex, standard or light"));
}

#[test]
fn a_slot_holds_one_team_member_and_a_task_for_an_empty_slot_waits_for_the_member_added_there() {
    let scene = Scene::new(Door::TypedLine);
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &["cf4 inbox > /dev/null && cf4 task finish 'reviewed' > /dev/null"],
    );
    // Another in w1's slot is refused, naming whose, with its code on the wire.
    let refused = scene.cf4_fails(&["team", "add", "w2", "--harness", "scripted"]);
    assert!(refused.contains("the standard worker slot is @w1's: a role and tier holds one member"), "{refused}");
    let add = cf_proto::BoardCall::MemberAdd {
        name: "w2".to_owned(),
        role: cf_proto::MemberRole::Worker,
        tier: None,
        harness: "scripted".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
    };
    let HostResponse::Error { code, .. } = asked_of(&scene, Some("demo".to_owned()), add) else {
        panic!("w2 was added")
    };
    assert_eq!(code, "slot-taken");
    // w1 holds the reviewer's role at its tier too, and takes a standard reviewer's task.
    scene.cf4(&["team", "role", "w1", "add", "reviewer"]);
    assert!(
        scene.cf4(&["board"]).contains("  w1  standard worker and reviewer  scripted"),
        "{}",
        scene.cf4(&["board"])
    );
    let review =
        scene.cf4(&["task", "new", "Review", "--brief", "Review it.", "--tier", "standard", "--role", "reviewer"]);
    assert!(review.contains("Given by role and tier to w1, a standard reviewer."), "{review}");
    // No tester at all: a tester's task is not refused, it waits for the slot.
    let test = scene.cf4(&["task", "new", "Test it", "--brief", "Test it.", "--tier", "light", "--role", "tester"]);
    assert!(test.starts_with("T-2  in line  the light testers  Test it"), "{test}");
    assert!(test.contains("It waits for the light tester slot: no team member there is free to take it"), "{test}");
    // A tester added to that slot takes it at once.
    scene.member_tiered("t1", "tester", "light", &["cf4 inbox > /dev/null && cf4 task finish 'tested' > /dev/null"]);
    scene.wait_task("T-2", TaskState::Done);
    assert_eq!(
        scene.board().tasks.iter().find(|t| t.id == "T-2").and_then(|t| t.assignee.clone()).as_deref(),
        Some("t1")
    );
    assert!(scene
        .cf4_fails(&["team", "role", "t1", "remove", "tester"])
        .contains("tester is t1's only role: remove the team member (cf4 team remove t1)"));
    // A backup: a member of its own, one a member, never given a task by name.
    let backup = scene.cf4(&["team", "backup", "w1", "--harness", "scripted"]);
    assert!(
        backup.contains("w1-backup (scripted) is w1's backup: it takes w1's tasks only when w1 cannot run them."),
        "{backup}"
    );
    assert!(
        scene.cf4(&["board"]).contains("  w1-backup  backup of w1 (standard worker)  scripted"),
        "{}",
        scene.cf4(&["board"])
    );
    assert!(scene
        .cf4_fails(&["team", "backup", "w1", "--harness", "scripted"])
        .contains("w1 has a backup, @w1-backup"));
    assert!(scene
        .cf4_fails(&["task", "new", "X", "--brief", "x", "--to", "w1-backup"])
        .contains("w1-backup is a backup"));
    // Taken off the team once what it holds is accepted, its backup with it; its slot is free.
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.cf4_fails(&["team", "remove", "w1"]).contains("w1 holds T-1 still"));
    scene.accept("T-1");
    assert_eq!(scene.cf4(&["team", "remove", "w1"]), "w1 is taken off the team, and its backup w1-backup with it.\n");
    let names: Vec<String> = scene.board().members.iter().map(|m| m.name.clone()).collect();
    assert!(!names.iter().any(|name| name.starts_with("w1")), "{names:?}");
    scene.member_tiered("w2", "worker", "standard", &[]);
}

/// A worker whose harness ends as it starts, each time, cannot run its task: the task is
/// moved to its backup, starts over there and finishes there, and the person, who gave it,
/// is told once.
#[test]
fn a_task_whose_member_cannot_start_starts_over_with_its_backup_and_its_giver_is_told_once() {
    let scene = Scene::new(Door::TypedLine);
    scene.member_tiered("w1", "worker", "standard", &["#dies"]);
    let steps = scene.root.join("w1-backup.steps");
    std::fs::write(
        &steps,
        format!("cf4 inbox > {} && cf4 task finish 'built by the backup' > /dev/null\n", scene.o("backup-read.txt")),
    )
    .unwrap();
    scene.cf4(&["team", "backup", "w1", "--harness", "scripted", "--", &steps.to_string_lossy()]);
    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--tier", "standard", "--role", "worker"]);
    scene.wait_task("T-1", TaskState::Done);
    assert_eq!(
        scene.board().tasks.iter().find(|t| t.id == "T-1").and_then(|t| t.assignee.clone()).as_deref(),
        Some("w1-backup")
    );
    assert!(scene.out("backup-read.txt").contains("T-1: Build"), "{}", scene.out("backup-read.txt"));
    assert_eq!(
        std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap().lines().count(),
        2,
        "w1 was tried twice"
    );
    let told = scene.cf4(&["inbox"]);
    assert!(
        told.contains("T-1 is moved to @w1-backup, w1's backup: w1 could not run it (its harness ended at start 2 times in a row). It finishes there."),
        "{told}"
    );
    assert!(!told.contains("has not reached"), "told once: {told}");
    assert!(member_shown(&scene, "w1").held.is_none(), "w1 holds nothing now");
}

/// The owner, 2026-12-03: "if I answer a task question and the primary reads it before failing,
/// the backup loses that decision. Please carry the task's questions and answers into the
/// handoff whether the primary read them or not. Use that case to test quota failover." w1 asks
/// you, you answer, and w1 reads the answer; then its provider refuses its next turn for quota,
/// as its harness's record says. The task goes to its backup, on another harness, with the
/// question and your answer; you are told once, why; w1 is not reminded into a refused turn.
#[test]
fn a_worker_out_of_quota_after_reading_your_answer_hands_the_task_and_the_answer_to_its_backup() {
    let scene = Scene::new(Door::TypedLine);
    let refused = "printf 'refused\\t%s\\t429 Rate limit reached for requests\\n' \"$(perl -MTime::HiRes=time -e 'printf \"%d\", time*1000')\" >> \"$STANDIN_RECORD\"";
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &[
            "cf4 inbox > /dev/null && cf4 ask 'Which word?' > /dev/null",
            &format!("cf4 inbox > {} && {refused}", scene.o("w1-read.txt")),
        ],
    );
    let steps = scene.root.join("w1-backup.steps");
    std::fs::write(
        &steps,
        format!("cf4 inbox > {} && cf4 task finish 'wrote hi' > /dev/null\n", scene.o("backup-read.txt")),
    )
    .unwrap();
    scene.cf4(&["team", "backup", "w1", "--harness", "other", "--", &steps.to_string_lossy()]);
    scene.cf4(&["task", "new", "Write hello.txt", "--brief", "One word.", "--tier", "standard", "--role", "worker"]);
    let mut asked = String::new();
    wait(30, "w1's question to you", || {
        asked = scene
            .cf4(&["messages"])
            .lines()
            .find(|line| line.contains(" · question from w1 · "))
            .and_then(|line| line.split(' ').next())
            .unwrap_or_default()
            .to_owned();
        !asked.is_empty()
    });
    scene.cf4(&["answer", &asked, "hi"]);
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.out("w1-read.txt").contains("hi"), "w1 read the answer: {}", scene.out("w1-read.txt"));
    assert_eq!(
        scene.board().tasks.iter().find(|t| t.id == "T-1").and_then(|t| t.assignee.clone()).as_deref(),
        Some("w1-backup")
    );
    let given = scene.out("backup-read.txt");
    assert!(given.contains(&format!("@w1 asked {asked}: \"Which word?\"; it was answered: hi")), "{given}");
    let told = scene.cf4(&["inbox"]);
    let why = "T-1 is moved to @w1-backup, w1's backup: w1 could not run it (its quota ran out: 429 Rate limit reached for requests). It finishes there.";
    assert_eq!(told.matches(why).count(), 1, "told once: {told}");
    assert_eq!(std::fs::read_to_string(scene.root.join("w1.steps.turn")).unwrap().trim(), "2", "w1 was not reminded");
}

/// As above, but its provider refuses the turn your answer starts, before w1 can read it: the
/// board does not type it to w1 again into refused turns; the task goes to the backup with the
/// question and your answer.
#[test]
fn a_worker_refused_before_it_reads_your_answer_hands_the_task_and_the_answer_to_its_backup() {
    let scene = Scene::new(Door::TypedLine);
    let refused = "printf 'refused\\t%s\\tYou have hit your usage limit\\n' \"$(perl -MTime::HiRes=time -e 'printf \"%d\", time*1000')\" >> \"$STANDIN_RECORD\"";
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &["cf4 inbox > /dev/null && cf4 ask 'Which word?' > /dev/null", refused, refused, refused],
    );
    let steps = scene.root.join("w1-backup.steps");
    std::fs::write(
        &steps,
        format!("cf4 inbox > {} && cf4 task finish 'wrote hi' > /dev/null\n", scene.o("backup-read.txt")),
    )
    .unwrap();
    scene.cf4(&["team", "backup", "w1", "--harness", "other", "--", &steps.to_string_lossy()]);
    scene.cf4(&["task", "new", "Write hello.txt", "--brief", "One word.", "--tier", "standard", "--role", "worker"]);
    let mut asked = String::new();
    wait(30, "w1's question to you", || {
        asked = scene
            .cf4(&["messages"])
            .lines()
            .find(|line| line.contains(" · question from w1 · "))
            .and_then(|line| line.split(' ').next())
            .unwrap_or_default()
            .to_owned();
        !asked.is_empty()
    });
    scene.cf4(&["answer", &asked, "hi"]);
    scene.wait_task("T-1", TaskState::Done);
    assert_eq!(
        scene.board().tasks.iter().find(|t| t.id == "T-1").and_then(|t| t.assignee.clone()).as_deref(),
        Some("w1-backup")
    );
    let given = scene.out("backup-read.txt");
    assert!(given.contains(&format!("@w1 asked {asked}: \"Which word?\"; it was answered: hi")), "{given}");
    let told = scene.cf4(&["inbox"]);
    assert!(told.contains("w1 could not run it (its quota ran out: You have hit your usage limit)"), "{told}");
    assert_eq!(std::fs::read_to_string(scene.root.join("w1.steps.turn")).unwrap().trim(), "2", "not typed to again");
}

/// A worker whose harness reports an error that stands, after its provider refused its turn
/// for credit, as the harness's record says: the task goes to its backup, and you are told why.
/// The backup's own provider then refuses it for quota: it has no backup, and you are told of
/// that once, with why and what its harness wrote; it is not reminded into a refused turn.
#[test]
fn a_worker_out_of_credit_goes_to_its_backup_and_a_backup_out_of_quota_is_told_of_once() {
    let scene = Scene::new(Door::TypedLine);
    let refusal = |words: &str| {
        format!(
            "printf 'refused\\t%s\\t{words}\\n' \"$(perl -MTime::HiRes=time -e 'printf \"%d\", time*1000')\" >> \"$STANDIN_RECORD\""
        )
    };
    let error = "printf '\\033]7501;state=error:app=standin\\007' > /dev/tty";
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &[&format!("cf4 inbox > /dev/null; {}; {error}; sleep 600", refusal("402 Your credit balance is too low"))],
    );
    let steps = scene.root.join("w1-backup.steps");
    std::fs::write(&steps, format!("cf4 inbox > /dev/null && {}\n", refusal("429 Rate limit reached"))).unwrap();
    scene.cf4(&["team", "backup", "w1", "--harness", "other", "--", &steps.to_string_lossy()]);
    scene.cf4(&["task", "new", "Write hello.txt", "--brief", "One word.", "--tier", "standard", "--role", "worker"]);
    let mut yours = String::new();
    wait(30, "the backup's refusal told of", || {
        yours = scene.cf4(&["messages"]);
        yours.contains("provider refused")
    });
    let moved = "T-1 is moved to @w1-backup, w1's backup: w1 could not run it (its account is out of credit: 402 Your credit balance is too low). It finishes there.";
    assert_eq!(yours.matches(moved).count(), 1, "{yours}");
    let refused = "Worker w1-backup's provider refused its turn while it held T-1: its quota ran out.\nWhat its harness said (not a report, and not the board's words):\n> 429 Rate limit reached\n";
    assert_eq!(yours.matches(refused).count(), 1, "{yours}");
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert_eq!(scene.cf4(&["messages"]).matches("provider refused").count(), 1, "told once");
    let task = scene.board().tasks.into_iter().find(|t| t.id == "T-1").unwrap();
    assert_eq!((task.assignee.as_deref(), task.state), (Some("w1-backup"), TaskState::Working));
    assert_eq!(std::fs::read_to_string(scene.root.join("w1-backup.steps.turn")).unwrap().trim(), "1", "not reminded");
}

/// An error of the harness's own that stands, or a sign-in it asks for that stands past a
/// harness's start (agy asks to sign in for a moment as it starts), is a member that cannot
/// run its task: the task goes to its backup. A moment's sign-in is not.
#[test]
fn a_task_whose_harness_errs_or_asks_to_sign_in_and_stays_so_goes_to_the_backup() {
    let scene = Scene::new(Door::TypedLine);
    let report = |state: &str| format!("printf '\\033]7501;state={state}:app=standin\\007' > /dev/tty");
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &[&format!("cf4 inbox > /dev/null; {}; sleep 600", report("error"))],
    );
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!("cf4 inbox > /dev/null; {}; sleep 600", report("blocked:kind=auth"))],
    );
    // w3 asks to sign in for a moment, and goes on.
    let w3_then = format!(
        "{}; sleep 0.5; {}; cf4 task finish 'did it' > /dev/null",
        report("blocked:kind=auth"),
        report("working")
    );
    scene.member_tiered("w3", "worker", "light", &[&format!("cf4 inbox > /dev/null; {w3_then}")]);
    for of in ["w1", "w2", "w3"] {
        let steps = scene.root.join(format!("{of}-backup.steps"));
        std::fs::write(&steps, "cf4 inbox > /dev/null && cf4 task finish 'done by the backup' > /dev/null\n").unwrap();
        scene.cf4(&["team", "backup", of, "--harness", "scripted", "--", &steps.to_string_lossy()]);
    }
    scene.cf4(&["task", "new", "One", "--brief", "One.", "--tier", "standard", "--role", "worker"]);
    scene.cf4(&["task", "new", "Two", "--brief", "Two.", "--tier", "complex", "--role", "worker"]);
    scene.cf4(&["task", "new", "Three", "--brief", "Three.", "--tier", "light", "--role", "worker"]);
    let holder = |id: &str| scene.board().tasks.iter().find(|t| t.id == id).and_then(|t| t.assignee.clone());
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);
    scene.wait_task("T-3", TaskState::Done);
    assert_eq!(
        [holder("T-1"), holder("T-2"), holder("T-3")],
        [Some("w1-backup".to_owned()), Some("w2-backup".to_owned()), Some("w3".to_owned())]
    );
    let told = scene.cf4(&["inbox"]);
    assert!(
        told.contains("T-1 is moved to @w1-backup, w1's backup: w1 could not run it (its harness reported an error"),
        "{told}"
    );
    assert!(
        told.contains(
            "T-2 is moved to @w2-backup, w2's backup: w2 could not run it (its harness waits to be signed in"
        ),
        "{told}"
    );
    assert!(!told.contains("T-3 is moved") && !told.contains("has not reached"), "{told}");
}

/// A task given by name is its member's: it is never moved to the backup, whatever becomes of
/// the member.
#[test]
fn a_task_given_by_name_stays_with_its_member_though_it_cannot_start() {
    let scene = Scene::new(Door::TypedLine);
    scene.member_tiered("w1", "worker", "standard", &["#dies"]);
    let steps = scene.root.join("w1-backup.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null && cf4 task finish done > /dev/null\n").unwrap();
    scene.cf4(&["team", "backup", "w1", "--harness", "scripted", "--", &steps.to_string_lossy()]);
    scene.cf4(&["task", "new", "Mine", "--brief", "Do it.", "--to", "w1"]);
    wait(20, "the person to be told the task did not reach w1", || scene.board().unread_for_you >= 1);
    assert!(scene.cf4(&["inbox"]).contains("T-1 has not reached worker w1"));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        scene.board().tasks.iter().find(|t| t.id == "T-1").and_then(|t| t.assignee.clone()).as_deref(),
        Some("w1")
    );
    assert!(!scene.root.join("w1-backup.steps.starts").exists(), "the backup was never started");
}

/// A member of two roles works each task in the role it was given by: its terminal for a
/// reviewer's task is a reviewer's, and its terminal for a worker's task a worker's.
#[test]
fn a_member_of_two_roles_works_each_task_in_the_role_it_was_given_by() {
    let scene = Scene::new(Door::TypedLine);
    let then = format!(
        "echo \"$CF4_ROLE\" > {out}/role-$t.txt && cf4 inbox > /dev/null && cf4 task finish done > /dev/null",
        out = scene.out.display()
    );
    let steps = steps_of_each_task(&scene, &then);
    scene.member_tiered("w1", "worker", "standard", &steps.iter().map(String::as_str).collect::<Vec<_>>());
    scene.cf4(&["team", "role", "w1", "add", "reviewer"]);
    scene.cf4(&["task", "new", "Review", "--brief", "Review it.", "--tier", "standard", "--role", "reviewer"]);
    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--tier", "standard", "--role", "worker"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);
    assert_eq!((scene.out("role-1.txt").trim(), scene.out("role-2.txt").trim()), ("reviewer", "worker"));
}

/// Through the host: a task given by tier while every member of the tier is stopped waits in
/// their line; when the person starts one of them, it is given the task and reads it.
#[test]
fn a_task_waiting_for_a_tier_whose_members_are_all_stopped_goes_to_the_first_started() {
    let scene = Scene::new(Door::TypedLine);
    let read = scene.o("w1-read.txt");
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &[&format!("cf4 inbox > {read} && cf4 task finish 'did it' > /dev/null")],
    );
    scene.cf4(&["team", "stop", "w1"]);
    let lined = scene.cf4(&["task", "new", "A", "--brief", "Do A.", "--tier", "standard"]);
    assert!(lined.starts_with("T-1  in line  the standard workers  A"), "{lined}");
    scene.cf4(&["team", "start", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.out("w1-read.txt").contains("T-1: A"), "{}", scene.out("w1-read.txt"));
}

/// Through the host: a lead holding B, with A sent back to it, asks about A by naming it. The
/// question goes to the Chief about A; B and its worker's task stay as they were (B is not
/// made to wait); the Chief's answer comes back to the lead about A.
#[test]
fn a_question_about_reopened_a_leaves_b_as_it_was_and_its_answer_comes_back_about_a() {
    let scene = Scene::new(Door::TypedLine);
    let (asked, answer, go_b) = (scene.o("asked.txt"), scene.o("answer.txt"), scene.o("go-b"));
    scene.member(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null && cf4 task rework T-1 'hello.txt must hold exactly hi' > /dev/null",
            "cf4 inbox > q.txt && cf4 answer \"$(sed -n 's/^\\(m-[0-9]*\\) · question.*/\\1/p' q.txt)\" 'Yes: exactly the two bytes hi.' > /dev/null",
        ],
    );
    scene.member(
        "lead1",
        "lead",
        &[
            LEAD_OPENS_AND_GIVES,
            &format!(
                "{LEAD_CHECKS_AND_FINISHES} && cf4 feature open 'Say bye' --brief 'bye.txt holding bye' > /dev/null && \
                 cf4 task new 'Write bye' --brief 'Write the single word bye into bye.txt.' --to w2 > /dev/null"
            ),
            &format!("cf4 inbox > /dev/null && cf4 ask T-1 'Is a line end after hi a defect too?' > {asked} 2>&1"),
            &format!("cf4 inbox > {answer}"),
        ],
    );
    scene.member("w1", "worker", &[WORKER_WRITES_HI]);
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!("cf4 inbox > /dev/null && while [ ! -f {go_b} ]; do sleep 0.1; done && echo bye > bye.txt && cf4 task finish 'wrote bye'")],
    );
    scene.cf4(&["say", "lead1", "A, then B."]);
    wait(30, "the lead's question", || scene.out("asked.txt").contains("is sent to chief"));
    // A stays sent back; B is not made to wait, and its worker's task is as it was.
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Reopened));
    assert_eq!(scene.task_state("T-3"), Some(TaskState::Working));
    assert_eq!(scene.task_state("T-4"), Some(TaskState::Working));
    wait(30, "the answer", || scene.out("answer.txt").contains("answer from chief · T-1"));
    assert!(scene.out("answer.txt").contains("Yes: exactly the two bytes hi."), "{}", scene.out("answer.txt"));
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Reopened));
    assert_eq!(scene.task_state("T-3"), Some(TaskState::Working));
    assert_eq!(scene.task_state("T-4"), Some(TaskState::Working));
    // In the store: the question and its answer are both about T-1.
    std::fs::write(&go_b, "").unwrap();
    let store = store_of(&scene);
    let project = store.projects().unwrap()[0].id;
    let about: Vec<(cf_proto::MessageKind, Option<i64>)> = store
        .messages_of(project)
        .unwrap()
        .iter()
        .filter(|m| matches!(m.kind, cf_proto::MessageKind::Question | cf_proto::MessageKind::Answer))
        .map(|m| (m.kind, m.task_id))
        .collect();
    assert_eq!(about, [(cf_proto::MessageKind::Question, Some(1)), (cf_proto::MessageKind::Answer, Some(1))]);
}

/// Through the host: a lead with A sent back to it asks about A while the Chief is away. While
/// the question is outstanding, the board asks the lead nothing, however its turns end; once
/// the answer is read and the lead goes quiet with A open, it is asked once.
#[test]
fn no_finish_reminder_reaches_a_lead_while_its_question_is_outstanding() {
    let scene = Scene::new(Door::TypedLine);
    let (asked, nudged) = (scene.o("asked.txt"), scene.o("nudged.txt"));
    scene.member(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null",
            "cf4 inbox > q.txt && cf4 answer \"$(sed -n 's/^\\(m-[0-9]*\\) · question.*/\\1/p' q.txt)\" 'Yes: exactly the two bytes hi.' > /dev/null",
        ],
    );
    scene.cf4(&["team", "stop", "chief"]);
    scene.member(
        "lead1",
        "lead",
        &[
            "cf4 inbox > /dev/null && cf4 feature open 'Say hi' --brief 'hello.txt holding hi' > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt holds hi' > /dev/null",
            &format!("cf4 inbox > /dev/null && cf4 ask 'Is a line end after hi a defect too?' > {asked} 2>&1"),
            "cf4 inbox > /dev/null",
            &format!("cf4 inbox > {nudged}"),
        ],
    );
    scene.cf4(&["say", "lead1", "Get hello.txt holding hi added."]);
    scene.wait_task("T-1", TaskState::Finished);
    // You send it back; the lead asks the Chief, which is away.
    scene.cf4(&["task", "rework", "T-1", "hello.txt must hold exactly hi"]);
    wait(20, "the lead's question", || scene.out("asked.txt").contains("is sent to chief"));
    std::thread::sleep(Duration::from_millis(2500));
    let store = store_of(&scene);
    let project = store.projects().unwrap()[0].id;
    let nudges = |store: &cf_ledger::Ledger| {
        store.messages_of(project).unwrap().iter().filter(|m| m.kind == cf_proto::MessageKind::Nudge).count()
    };
    assert_eq!(nudges(&store), 0, "no reminder while the question is outstanding");
    assert!(waiting_for(&scene, "lead1").is_empty());
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Reopened));
    // Answered: the lead reads it and goes quiet with T-1 open, and is asked once.
    scene.cf4(&["team", "start", "chief"]);
    wait(30, "the board's question", || scene.out("nudged.txt").contains("Is it finished?"));
    assert!(scene.out("nudged.txt").contains("nudge from board · T-1"), "{}", scene.out("nudged.txt"));
    assert_eq!(nudges(&store_of(&scene)), 1);
}

/// A lead whose turn ends with its feature open, nothing of its own out and no question
/// waiting is asked once, by the board, whether the feature is finished; asking finishes
/// nothing, and nothing goes to the Chief. With each way a harness hands over what the agent
/// said as a turn ends.
fn a_lead_quiet_with_its_feature_open_is_asked_once(scene: Scene) {
    let asked = scene.o("asked.txt");
    scene.member("chief", "chief", &["cf4 inbox > /dev/null"]);
    scene.cf4(&["team", "stop", "chief"]);
    scene.member(
        "lead1",
        "lead",
        &[
            // Its own hands: the feature open, the file written, and no finish.
            "cf4 inbox > /dev/null && cf4 feature open 'Say hi' --brief 'hello.txt holding hi' > /dev/null && echo hi > hello.txt",
            &format!("cf4 inbox > {asked}"),
            "cf4 inbox > /dev/null",
        ],
    );
    scene.cf4(&["say", "lead1", "Get hello.txt holding hi added."]);
    wait(20, "the board's question", || scene.out("asked.txt").contains("Is it finished?"));
    let said = scene.out("asked.txt");
    assert!(said.contains("nudge from board · T-1") && said.contains("cf4 task finish T-1"), "{said}");
    // Once: quiet again after its one nudge, the lead is asked nothing more, and the Chief
    // receives one escalation note (`ARCH-21`).
    wait(10, "Chief to receive one silence escalation note", || {
        waiting_for(&scene, "chief") == [(cf_proto::MessageKind::Note, Some(1))]
    });
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working), "asking finishes nothing");
    assert!(waiting_for(&scene, "lead1").is_empty());
    assert_eq!(waiting_for(&scene, "chief"), [(cf_proto::MessageKind::Note, Some(1))]);
    let store = store_of(&scene);
    let project = store.projects().unwrap()[0].id;
    let nudges = store.messages_of(project).unwrap().iter().filter(|m| m.kind == cf_proto::MessageKind::Nudge).count();
    assert_eq!(nudges, 1);
}

#[test]
fn a_lead_quiet_with_its_feature_open_is_asked_once_when_its_harness_says_nothing() {
    a_lead_quiet_with_its_feature_open_is_asked_once(Scene::new(Door::TypedLine));
}

#[test]
fn a_lead_quiet_with_its_feature_open_is_asked_once_when_its_harness_leaves_what_was_said_in_a_file() {
    a_lead_quiet_with_its_feature_open_is_asked_once(Scene::saying());
}

#[test]
fn a_lead_quiet_with_its_feature_open_is_asked_once_when_its_harness_says_it_with_its_report() {
    a_lead_quiet_with_its_feature_open_is_asked_once(Scene::saying_with_its_report());
}
