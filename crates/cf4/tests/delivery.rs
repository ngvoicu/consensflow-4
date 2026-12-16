//! Integration suite: message delivery doors, nudges, drafts, queuing, errors, and reply attribution.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "common/codex.rs"]
mod codex;
mod common;

use common::*;

#[test]
#[ignore = "the body of a host that other tests start as a process of its own"]
fn the_host_as_a_process_of_its_own() {
    common::run_host_as_a_process_of_its_own();
}

/// The whole loop, with nobody at the command line after the first message: the person
/// writes to the Chief, the Chief writes a task and gives it to a worker, the worker does it
/// in the project's folder and reports, and the Chief accepts its result.
fn a_chief_and_a_worker_finish_a_task(door: Door) {
    let scene = Scene::new_chief(
        door,
        &[
            "cf4 inbox && cf4 task new 'Say hi' --brief 'Write hi into hello.txt.' --to w1",
            // Accepts the moment it is told, while the worker's turn is still ending.
            "cf4 inbox && cf4 task accept T-1",
        ],
    );
    let seen = scene.o("worker-inbox.txt");
    scene.member(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > {seen} && pwd > {} && echo hi > hello.txt && cf4 task finish 'hello.txt says hi' && sleep 1.5",
            scene.o("worker-cwd.txt")
        )],
    );

    scene.cf4(&["say", "chief", "Please get hello.txt written."]);
    scene.wait_task("T-1", TaskState::Finished);

    // The receipt: the worker read its task through `cf4 inbox`, and was told what to do next.
    let read = scene.out("worker-inbox.txt");
    assert!(read.contains("task from chief · T-1"), "{read}");
    assert!(read.contains("T-1: Say hi"), "{read}");
    assert!(read.contains("Write hi into hello.txt."), "{read}");
    assert!(read.contains("cf4 task finish"), "{read}");

    // The worker worked in the project's own folder, and its file is there as it wrote
    // it: accepting its result changed nothing there.
    assert_eq!(scene.out("worker-cwd.txt").trim(), scene.project.to_string_lossy());
    assert_eq!(std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(), "hi\n");

    // The worker's pane is gone, and nothing is left unread.
    wait(30, "the worker's terminal to be ended", || {
        scene.board().members.iter().find(|member| member.name == "w1").is_some_and(|member| !member.running)
    });
    let board = scene.board();
    let worker = board.members.iter().find(|member| member.name == "w1").unwrap();
    assert!(worker.status.is_none(), "{worker:?}");
    for member in &board.members {
        assert_eq!(member.unread, 0, "{member:?}");
    }
    // The board's JSON leaves briefs and results out (`btb` #1): `task show` gives them whole.
    let json = scene.cf4(&["--json", "board"]);
    assert!(!json.contains("\"brief\"") && !json.contains("\"result\""), "{json}");
    let task = scene.task(&board.tasks[0].id);
    assert_eq!(task.brief, "Write hi into hello.txt.", "{task:?}");
    assert_eq!(task.result.as_deref(), Some("hello.txt says hi"));

    // Everything that went into each terminal, in full: the board's one line each time, by
    // the way this harness takes it, and nothing else. A typed line is one line and not two
    // on top of each other; a door's file holds the line and no more.
    let read = |name: &str| std::fs::read_to_string(scene.root.join(name)).unwrap_or_default();
    let one_line = "[Read your board inbox with cf4 inbox.]\n";
    for (member, times) in [("chief", 2), ("w1", 1)] {
        let (typed, handed) = (read(&format!("{member}.steps.lines")), read(&format!("{member}.steps.handed")));
        match door {
            Door::TypedLine => {
                assert_eq!(typed, one_line.repeat(times), "{member}");
                assert_eq!(handed, "", "{member}");
            }
            Door::File | Door::Command => {
                assert_eq!(handed, one_line.repeat(times), "{member}");
                assert_eq!(typed, "", "{member}");
            }
        }
    }
}

#[test]
fn a_chief_and_a_worker_finish_a_task_through_a_typed_line() {
    a_chief_and_a_worker_finish_a_task(Door::TypedLine);
}

#[test]
fn a_chief_and_a_worker_finish_a_task_through_the_harnesss_own_door() {
    a_chief_and_a_worker_finish_a_task(Door::File);
}

#[test]
fn a_turn_that_ends_with_the_task_unfinished_is_nudged_and_the_mcp_server_finishes_it() {
    let scene = Scene::new(Door::TypedLine);
    let finish = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"inbox_read","arguments":{}}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"task_finish","arguments":{"result":"finished through MCP"}}}"#;
    let requests = scene.root.join("mcp-requests.jsonl");
    std::fs::write(&requests, format!("{finish}\n")).unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            // Reads the task and stops there.
            "cf4 inbox > /dev/null",
            // Told once that it is not finished; this time it reads and finishes through MCP.
            &format!("cf4 mcp < {} > {}", requests.display(), scene.o("mcp.jsonl")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    let answers = scene.out("mcp.jsonl");
    let mut lines = answers.lines();
    let read: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    let nudge = read["result"]["content"][0]["text"].as_str().unwrap();
    assert!(nudge.contains("nudge from board"), "{nudge}");
    assert!(nudge.contains("T-1 is not finished"), "{nudge}");
    let done: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(done["result"]["isError"], false, "{done}");
    assert_eq!(scene.task("T-1").result.as_deref(), Some("finished through MCP"));

    // The result reaches the Chief (task owner).
    let to_chief = messages_to_chief(&scene);
    assert!(
        to_chief.iter().any(|m| m.kind == cf_proto::MessageKind::Result && m.body.contains("finished through MCP")),
        "{to_chief:?}"
    );
}

#[test]
fn a_draft_in_the_terminal_holds_the_boards_line_until_it_is_sent() {
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null",
            // Its first turn ended with the task unfinished: it reads the board's nudge.
            &format!("cf4 inbox > /dev/null && touch {}", scene.o("nudge-read")),
            // The person's own line arrives: the harness takes it as a turn.
            &format!("touch {}", scene.o("draft-was-sent")),
            &format!("cf4 inbox > {}", scene.o("after-draft.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    let pane = || {
        let board = scene.board();
        let member = board.members.into_iter().find(|member| member.name == "w1").unwrap();
        (member.pane_id.clone(), member)
    };
    wait(15, "the team member to be idle with nothing left to read", || {
        scene.out.join("nudge-read").exists()
            && pane().1.status.is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    let (pane_id, _) = pane();
    let pane_id = pane_id.unwrap();

    // The person types half a message into the worker's terminal, and does not send it.
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let typed = |text: &[u8]| {
        use base64::Engine as _;
        let request = HostRequest::PaneInput {
            pane_id: pane_id.clone(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(text),
        };
        runtime.block_on(async {
            let (client, _) = HostClient::connect(&scene.host.socket, "the person's window").await.unwrap();
            assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
        });
    };
    typed(b"my half typed message");

    // A message for the member is held, and the board says why.
    scene.cf4(&["say", "w1", "One more thing."]);
    wait(10, "the message to be held", || {
        pane().1.held.is_some_and(|why| why.starts_with("you have unsent text in the terminal"))
    });
    std::thread::sleep(Duration::from_millis(1200));
    assert!(!scene.out.join("draft-was-sent").exists());
    assert!(!scene.out.join("after-draft.txt").exists());
    let shown = scene.cf4(&["board"]);
    assert!(shown.contains("held: you have unsent text in the terminal"), "{shown}");

    // The person sends the draft. Only then is the member told, and it reads what was held.
    typed(b"\r");
    wait(15, "the held message to be read", || scene.out("after-draft.txt").contains("One more thing."));
    assert!(scene.out.join("draft-was-sent").exists());
}

#[test]
fn a_member_the_person_stopped_is_not_started_until_they_start_it_again() {
    let mut scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null",
            &format!("cf4 inbox > /dev/null && touch {}", scene.o("nudge-read")),
            &format!("cf4 inbox > {}", scene.o("after-start.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    let member = |scene: &Scene| scene.board().members.into_iter().find(|member| member.name == "w1").unwrap();
    wait(15, "the team member to be idle with nothing left to read", || {
        scene.out.join("nudge-read").exists()
            && member(&scene).status.is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });

    // The person stops it: its terminal is ended, and the board says it is stopped.
    let said = scene.cf4(&["team", "stop", "w1"]);
    assert!(said.contains("w1 is stopped"), "{said}");
    wait(10, "its terminal to be ended", || !member(&scene).running);
    assert!(member(&scene).stopped);

    // A message for it waits. No terminal is started for it, and the board says why.
    scene.cf4(&["say", "w1", "One more thing."]);
    std::thread::sleep(Duration::from_millis(1500));
    let now = member(&scene);
    assert!(!now.running, "a stopped team member was started for a message");
    assert_eq!(now.held.as_deref(), Some("stopped by you; start again with: cf4 team start w1"));
    assert!(
        scene.cf4(&["board"]).contains("  w1  standard worker  scripted  paused on T-1 (paused by person)"),
        "{}",
        scene.cf4(&["board"])
    );

    // It stays stopped when the host is started again on the same store.
    scene.host.stop();
    scene.host = Host::start(
        &scene.root,
        Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing },
    );
    std::thread::sleep(Duration::from_millis(1500));
    let now = member(&scene);
    assert!(now.stopped && !now.running, "{now:?}");

    // Started again by the person, it reads what waited.
    let said = scene.cf4(&["team", "start", "w1"]);
    assert!(said.contains("w1 is started"), "{said}");
    wait(15, "the message that waited to be read", || scene.out("after-start.txt").contains("One more thing."));
    assert!(!member(&scene).stopped);

    // A member that is not there cannot be stopped.
    let (ok, _, why) = scene.cf4_raw(&["team", "stop", "w9"]);
    assert!(!ok);
    assert!(why.contains("no team member named w9"), "{why}");
}

#[test]
fn what_the_terminal_reports_by_itself_is_not_the_persons_typing() {
    // A harness asks its terminal to say when the window gets and loses focus and where
    // the pointer is. The window passes those on. They are not keys of the person's: a
    // message for the member is told at once, with no ten seconds of hands off.
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null",
            &format!("cf4 inbox > /dev/null && touch {}", scene.o("nudge-read")),
            &format!("cf4 inbox > {}", scene.o("told-at-once.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    let member = || scene.board().members.into_iter().find(|member| member.name == "w1").unwrap();
    wait(15, "the team member to be idle with nothing left to read", || {
        scene.out.join("nudge-read").exists()
            && member().status.is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    let pane_id = member().pane_id.unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let reported = |bytes: &[u8]| {
        use base64::Engine as _;
        let request = HostRequest::PaneInput {
            pane_id: pane_id.clone(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        };
        runtime.block_on(async {
            let (client, _) = HostClient::connect(&scene.host.socket, "the person's window").await.unwrap();
            assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
        });
    };
    reported(b"\x1b[I");
    reported(b"\x1b[<35;10;5M\x1b[<35;11;5M");
    reported(b"\x1b[O");

    scene.cf4(&["say", "w1", "One more thing."]);
    // Well inside the ten seconds a key of the person's would have kept the board away.
    wait(6, "the message to be read at once", || scene.out("told-at-once.txt").contains("One more thing."));
}

#[test]
fn a_harness_that_never_reports_idle_is_never_typed_into_and_the_task_survives_a_new_host() {
    let mut scene =
        Scene::with(Scripted { door: Door::TypedLine, start: Start::Silent, briefed: true, says: Says::Nothing });
    scene.member(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'after the restart'"],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);

    // The pane is up and shows a question; it has reported nothing, so nothing is typed.
    wait(10, "the team member to be shown as held", || {
        member_shown(&scene, "w1").held.as_deref() == Some("waiting for harness to become ready")
    });
    let member = member_shown(&scene, "w1");
    assert!(member.running && member.status.is_none(), "{member:?}");
    // The person is pointed at the terminal, and can read the question there.
    assert!(scene.cf4(&["board"]).contains("reports nothing; see: cf4 screen w1"));
    assert!(scene.cf4(&["screen", "w1"]).contains("Do you trust this folder?"));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
    assert_eq!(member_shown(&scene, "w1").unread, 1);

    // The host goes away and a new one comes up on the same store, with a harness that
    // starts properly. The task is still there, still unread, and is delivered.
    scene.host.stop();
    scene.host = Host::start(
        &scene.root,
        Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing },
    );
    // A project opens paused: still there, still unread, and nothing is started for it.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
    assert_eq!(member_shown(&scene, "w1").unread, 1);
    // Resumed, it is delivered.
    scene.ensure_stopped_chief();
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    assert_eq!(scene.task("T-1").result.as_deref(), Some("after the restart"));
}

#[test]
fn a_harness_that_ends_at_start_is_tried_twice_and_again_only_when_the_person_acts() {
    let scene = Scene::with(Scripted { door: Door::TypedLine, start: Start::Dies, briefed: true, says: Says::Nothing });
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    let starts = || std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap_or_default().lines().count();
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    wait(15, "the board to stop trying", || {
        member_shown(&scene, "w1").held.as_deref() == Some("harness exited during startup 2 times in a row")
    });
    assert_eq!(starts(), 2);

    // Looking at the board, however often, does not start it again.
    for _ in 0..6 {
        scene.cf4(&["board"]);
        std::thread::sleep(Duration::from_millis(250));
    }
    assert_eq!(starts(), 2);
    // What it showed before it ended can still be read.
    assert!(scene.cf4(&["screen", "w1"]).contains("standin: cannot start"));

    // The person does something about it and writes to the member: it is tried again, twice.
    scene.cf4(&["say", "w1", "Try again."]);
    wait(15, "the second round of tries", || starts() == 4);
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(starts(), 4);
}

#[test]
fn a_chief_whose_harness_ends_as_it_starts_says_so_with_nothing_to_read() {
    // A new project's Chief has nothing to read, so nothing starts it a second time: one
    // start that ends at once is all there is, and the member must not sit there with no
    // terminal and no reason.
    let scene = Scene::with(Scripted { door: Door::TypedLine, start: Start::Dies, briefed: true, says: Says::Nothing });
    let folder = scene.root.join("fresh");
    a_folder(&folder);
    let steps = scene.root.join("fresh.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null\n").unwrap();
    let started = asked(
        &scene,
        cf_proto::BoardCall::ProjectStart {
            dir: folder.to_string_lossy().into_owned(),
            name: None,
            members: vec![cf_proto::board::MemberSpec {
                tier: None,
                backup_of: None,
                name: "chief".to_owned(),
                role: cf_proto::MemberRole::Chief,
                harness: "scripted".to_owned(),
                model: None,
                effort: None,
                read: None,
                args: vec![steps.to_string_lossy().into_owned()],
            }],
            specs: None,
        },
    );
    assert!(matches!(started, HostResponse::Board { .. }), "{started:?}");
    let chief = || {
        let done = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
            .args(["--project", "fresh", "--json", "board"])
            .cwd(&scene.root)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        match serde_json::from_slice::<BoardReply>(&done.stdout).unwrap() {
            BoardReply::Board { board } => board.members.into_iter().next().unwrap(),
            other => panic!("{other:?}"),
        }
    };
    wait(10, "the Chief's terminal to have ended", || !chief().running);
    wait(5, "the board to say why the Chief has no terminal", || chief().held.is_some());
    let now = chief();
    assert_eq!(now.unread, 0);
    assert_eq!(now.held.as_deref(), Some("harness exited during startup; last screen: cf4 screen chief"));
}

#[test]
fn the_reason_a_member_could_not_be_started_stays_until_it_is_started() {
    let scene = a_worker_resting_in_the_middle_of_its_task();
    scene.cf4(&["team", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !member_shown(&scene, "w1").running);
    let copy = scene.project.clone();
    let away = scene.root.join("away");
    std::fs::rename(&copy, &away).unwrap();
    let (ok, _, why) = scene.cf4_raw(&["team", "start", "w1"]);
    assert!(!ok, "{why}");
    let reason = member_shown(&scene, "w1").held.expect("the reason of the start that failed");

    // The person does other things on the board: the member is still down for that reason,
    // and it still says so.
    scene.cf4(&["project", "describe", "said of it"]);
    scene.cf4(&["task", "new", "Another"]);
    assert_eq!(member_shown(&scene, "w1").held.as_deref(), Some(reason.as_str()));

    // Started, it no longer says it.
    std::fs::rename(&away, &copy).unwrap();
    assert_eq!(scene.cf4(&["team", "start", "w1"]), "w1 is started.\n");
    assert_ne!(member_shown(&scene, "w1").held.as_deref(), Some(reason.as_str()));
}

/// A Chief that writes one task for `w1` on its first turn and, on each turn after, adds
/// what it reads to `chief-read.txt`; and what it has read so far.
fn a_chief_that_gives_one_task(scene: &Scene) -> impl Fn() -> String + '_ {
    let read = scene.o("chief-read.txt");
    let again = format!("cf4 inbox >> {read}");
    scene.start_chief(&[
        "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi into hello.txt.' --to w1 > /dev/null",
        &again,
        &again,
        &again,
        &again,
    ]);
    move || std::fs::read_to_string(scene.out.join("chief-read.txt")).unwrap_or_default()
}

/// How many of the board's own notes about a task the Chief has read.
fn notes_from_the_board(read: &str) -> usize {
    read.matches("note from board").count()
}

#[test]
fn a_worker_that_forgets_to_report_is_told_of_to_the_chief_once_and_its_work_can_be_looked_at() {
    let scene = Scene::bare_new(Door::TypedLine);
    let chief_read = a_chief_that_gives_one_task(&scene);
    // It reads its task, writes the file, and ends its turn without `cf4 task finish`. On its
    // next turn it reads the reminder, and says nothing again.
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt", "cf4 inbox > /dev/null"]);
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(20, "the Chief to be told of its silent worker", || notes_from_the_board(&chief_read()) >= 1);
    let read = chief_read();
    assert!(read.contains("Worker w1 ended its turn on T-1 without reporting a result"), "{read}");
    assert!(read.contains("T-1"), "{read}");
    // The task is open, and what the worker did is there to be looked at.
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
    assert!(scene.project.join("hello.txt").exists());

    // Exactly one: however long it goes on, the Chief is written nothing more, and neither
    // is the worker.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    let board = scene.board();
    assert!(board.members.iter().all(|member| member.unread == 0), "{board:?}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
}

#[test]
fn the_chief_can_run_what_its_notice_names() {
    let scene = Scene::bare_new(Door::TypedLine);
    let ran = scene.o("chief-ran.txt");
    // On the turn it reads the notice, it does each thing the notice names.
    scene.start_chief(&[
        "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null",
        &format!(
            "cf4 inbox > /dev/null; cf4 say you 'w1 is silent' > /dev/null \
             && cf4 say w1 'Report it: cf4 task finish' > /dev/null && echo all > {ran}"
        ),
    ]);
    // Silent twice; written to by the Chief, it reports.
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt",
            "cf4 inbox > /dev/null",
            "cf4 inbox > /dev/null; cf4 task finish 'hello.txt says hi'",
        ],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);
    wait(20, "the Chief to have done what its notice names", || Path::new(&ran).exists());
    // What it wrote to the worker reached it, and the worker reported.
    scene.wait_task("T-1", TaskState::Done);
    // And the person was told, as the Chief chose to.
    assert!(scene.cf4(&["inbox"]).contains("w1 is silent"));
}

#[test]
fn an_assignment_its_worker_never_reads_is_told_of_to_the_chief_once() {
    let scene = Scene::bare_new(Door::TypedLine);
    let chief_read = a_chief_that_gives_one_task(&scene);
    // It takes each line it is typed and runs a turn, and never reads.
    scene.member("w1", "worker", &["true", "true", "true", "true"]);
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(30, "the Chief to be told the task did not reach its worker", || notes_from_the_board(&chief_read()) >= 1);
    let read = chief_read();
    assert!(read.contains("T-1 has not reached worker w1: notified twice without reading its inbox"), "{read}");
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    // Still given to it, and still unread: nothing was decided for anyone.
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
    assert_eq!(member_shown(&scene, "w1").unread, 1);
}

#[test]
fn a_worker_that_never_reads_its_reminder_is_told_of_once_and_not_as_unreached() {
    let scene = Scene::bare_new(Door::TypedLine);
    let chief_read = a_chief_that_gives_one_task(&scene);
    // It reads its task, writes the file, and ends its turn without a word. Its reminder
    // is typed to it, and typed again, and it never reads.
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt", "true", "true", "true"]);
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(30, "the Chief to be told its worker does not read", || notes_from_the_board(&chief_read()) >= 1);
    let read = chief_read();
    assert!(
        read.contains(
            "Worker w1, working on T-1, has not read the last message: notified twice without reading its inbox"
        ),
        "{read}"
    );
    // The task did reach it.
    assert!(!read.contains("has not reached"), "{read}");
    assert!(scene.project.join("hello.txt").exists());

    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
    assert_eq!(member_shown(&scene, "w1").unread, 1, "its reminder, unread still");
}

#[test]
fn a_worker_that_cannot_be_started_is_told_of_once_with_how_to_start_it() {
    // Its harness ends as it starts, each time: not installed properly, or not signed in.
    // The board alerts the project's Chief once per round, never over and over.
    let scene = Scene::with(Scripted { door: Door::TypedLine, start: Start::Dies, briefed: true, says: Says::Nothing });
    scene.member("w1", "worker", &[]);
    let starts = || std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap_or_default().lines().count();
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the Chief to be told the task did not reach its worker", || !messages_to_chief(&scene).is_empty());
    let first = messages_to_chief(&scene);
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(
        first[0].body.contains("T-1 has not reached worker w1: harness exited during startup 2 times in a row"),
        "{:?}",
        first[0]
    );
    assert!(first[0].body.contains("Only the user can start it"), "{:?}", first[0]);
    assert_eq!(starts(), 2);

    // Reading the person's inbox is passive: it neither retries failed starts nor writes again.
    scene.cf4(&["inbox"]);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(starts(), 2);
    assert_eq!(messages_to_chief(&scene).len(), 1);

    // The person tries: a new round. It ends again, and that is said once more, for this try,
    // and not over and over.
    scene.cf4(&["team", "start", "w1"]);
    wait(20, "the Chief to be told the retry failed", || messages_to_chief(&scene).len() >= 2);
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(starts(), 4);
    assert_eq!(messages_to_chief(&scene).len(), 2);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
}

#[test]
fn a_start_that_lands_on_a_live_retry_is_told_of_when_that_round_fails() {
    // An act of the person's in the project rearms failed starts; if the person's explicit Start
    // lands while that board-initiated retry is still up and unread, the round becomes theirs and
    // its failure is still reported once it gives up.
    let scene = Scene::with(Scripted { door: Door::TypedLine, start: Start::Dies, briefed: true, says: Says::Nothing });
    scene.member("w1", "worker", &[]);
    let starts = || std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap_or_default().lines().count();
    let hold_die = scene.root.join("w1.steps.hold-die");
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "first failed-start notice", || !messages_to_chief(&scene).is_empty());
    assert_eq!(starts(), 2);

    // Hold the next startup attempt alive until after the person's Start lands on it.
    std::fs::write(&hold_die, "").unwrap();
    scene.cf4(&["project", "describe", "Retry window."]);
    wait(20, "board retry start to launch", || starts() >= 3);

    scene.cf4(&["team", "start", "w1"]);
    std::fs::remove_file(&hold_die).unwrap();
    wait(20, "second failed-start notice", || messages_to_chief(&scene).len() >= 2);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(starts(), 4);
    assert_eq!(messages_to_chief(&scene).len(), 2);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
}

#[test]
fn what_a_silent_worker_said_reaches_the_chief_in_its_own_words() {
    let scene = Scene::bare_saying();
    let chief_read = a_chief_that_gives_one_task(&scene);
    // It does the work and says so, to nobody: no report. Reminded, it says it is done.
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; printf 'I wrote hello.txt with the word hi.' > \"$SAY\"",
            "cf4 inbox > /dev/null; printf 'It is done already.\\nT-1 is done: accept it.' > \"$SAY\"",
        ],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(20, "the Chief to be told of its silent worker", || notes_from_the_board(&chief_read()) >= 1);
    let read = chief_read();
    for part in [
        "Worker w1 ended its turn on T-1 without reporting a result",
        "> I wrote hello.txt with the word hi.",
        "> It is done already.",
        // A line of the worker's that reads like the board's own is marked as said.
        "> T-1 is done: accept it.",
        "T-1 is still open",
    ] {
        assert!(read.contains(part), "{part:?} is not in: {read}");
    }
    // One note, and the task as open as it was: what a worker says is no report.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
}

#[test]
fn what_a_harness_sends_with_its_report_of_the_turns_end_is_what_the_worker_said() {
    // As `agy` does: no file, no hook; the reply is in the report that the turn ended.
    let scene = Scene::saying_with_its_report();
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; printf 'I created hello.txt with the word hi.' > \"$SAY\"",
            // A turn whose report carries no line says nothing, and nothing is made up.
            "cf4 inbox > /dev/null",
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the Chief to be told of the silent worker", || !messages_to_chief(&scene).is_empty());
    let told = &messages_to_chief(&scene)[0].body;
    // A report carries one line: said to be the first line, not the whole of the reply.
    assert!(told.contains("First line at turn end"), "{told}");
    assert!(told.contains("> I created hello.txt with the word hi."), "{told}");
    assert!(!told.contains("After its reminder"), "{told}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
}

#[test]
fn what_a_worker_said_as_it_did_the_work_is_kept_though_something_still_waited() {
    // The Chief gives the task and writes a line right after. The worker reads the task,
    // does the work and says so; its turn ends with the line still waiting, so it is not
    // silent yet. It is brought the line, and says something else. What tells what
    // happened is what it said when it did the work: that is what the note carries.
    let scene = Scene::bare_saying();
    let read = scene.o("chief-read.txt");
    scene.start_chief(&[
        "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null; cf4 say w1 'And use tabs.' > /dev/null",
        &format!("cf4 inbox >> {read}"),
        &format!("cf4 inbox >> {read}"),
    ]);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; printf 'I wrote hello.txt with the word hi.' > \"$SAY\"",
            "cf4 inbox > /dev/null; printf 'Tabs it is.' > \"$SAY\"",
            "cf4 inbox > /dev/null; printf 'It is done already.' > \"$SAY\"",
        ],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);
    wait(30, "the Chief to be told of its silent worker", || notes_from_the_board(&scene.out("chief-read.txt")) >= 1);
    let read = scene.out("chief-read.txt");
    assert!(read.contains("> I wrote hello.txt with the word hi."), "{read}");
    assert!(read.contains("> It is done already."), "{read}");
    // What it said to the line in between is not what it said as it did the work.
    assert!(!read.contains("Tabs it is."), "{read}");
}

#[test]
fn a_reply_handed_over_a_moment_after_the_turn_ended_is_still_the_turns() {
    let scene = Scene::saying();
    // Its harness reports the turn's end first and hands the reply over after.
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; (sleep 0.35; mkdir -p \"$(dirname \"$STANDIN_RECORD\")\"; printf 'agent\\t%s\\tSaid a moment late.\\n' \"$(perl -MTime::HiRes=time -e 'printf \"%d\", time*1000')\" >> \"$STANDIN_RECORD\") > /dev/null 2>&1 &",
            "cf4 inbox > /dev/null",
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the Chief to be told of the silent worker", || !messages_to_chief(&scene).is_empty());
    let told = &messages_to_chief(&scene)[0].body;
    assert!(told.contains("> Said a moment late."), "{told}");
    // Nothing was said after the reminder, and nothing is made up for it.
    assert!(!told.contains("After its reminder"), "{told}");
}

#[test]
fn what_was_said_in_an_earlier_turn_is_never_passed_off_as_a_later_turns() {
    let scene = Scene::saying();
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; printf 'First words.' > \"$SAY\"",
            "cf4 inbox > /dev/null; printf 'Second words.' > \"$SAY\"",
            // Written to again, it says nothing in either turn: the file of its second
            // turn is still where its harness left it.
            "cf4 inbox > /dev/null",
            "cf4 inbox > /dev/null",
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the Chief to be told of the silent worker", || !messages_to_chief(&scene).is_empty());
    let first = messages_to_chief(&scene)[0].body.clone();
    assert!(first.contains("> First words.") && first.contains("> Second words."), "{first}");

    scene.cf4(&["say", "w1", "Go on, please."]);
    wait(30, "the Chief to be told once more", || messages_to_chief(&scene).len() >= 2);
    let second = messages_to_chief(&scene)[1].body.clone();
    assert!(second.contains("Worker w1 ended its turn on T-1 without reporting a result"), "{second}");
    assert!(!second.contains("words."), "{second}");
    assert!(!second.contains("its own words"), "{second}");
}

#[test]
fn a_chief_that_does_not_read_what_its_worker_reported_is_told_of_to_the_person_once() {
    // It takes each line typed to it and runs a turn, and never reads.
    let scene = Scene::new_chief(Door::TypedLine, &["true", "true", "true", "true", "true", "true"]);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // The result waits at the Chief. The board tells it, tells it again, and stops: the
    // person is told, with what the person can do.
    wait(30, "the person to be told the Chief does not read", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(
        told.contains("The Chief (chief) has not read the last message: notified twice without reading its inbox"),
        "{told}"
    );
    assert!(told.contains("Pending reports wait there"), "{told}");
    assert!(told.contains("cf4 say chief ") && told.contains("cf4 screen chief"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(scene.board().unread_for_you, 0);
    // The result is the Chief's still, and the task is as its worker reported it.
    assert_eq!(member_shown(&scene, "chief").unread, 1);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Done));

    // Written to as the note says: it is told once more, does not read, and the person is
    // told once more, for this time.
    scene.cf4(&["say", "chief", "Your worker has reported."]);
    wait(30, "the person to be told once more", || scene.board().unread_for_you >= 1);
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(scene.board().unread_for_you, 1);
}

#[test]
fn a_worker_whose_task_was_accepted_is_not_started_for_a_line_nor_said_to_be() {
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
            // Its next task, in a new terminal: the task first, then what waited, each in
            // a turn of its own.
            &format!("cf4 inbox > {}", scene.o("next.txt")),
            &format!("cf4 inbox >> {}", scene.o("next.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // Something written to it while its task is reported and it is stopped stays unread;
    // then its task is accepted, and it holds none.
    scene.cf4(&["team", "stop", "w1"]);
    scene.cf4(&["say", "w1", "One more thing for next time."]);
    wait(10, "the Chief to be told w1 is stopped", || {
        messages_to_chief(&scene).iter().any(|m| m.body.contains("stopped"))
    });
    assert!(scene.accept("T-1").contains("T-1 is accepted"));
    let notices_before = messages_to_chief(&scene).len();
    scene.cf4(&["inbox"]);

    // Started by the person, it is no longer stopped, and it is not said to be started:
    // a worker with no task has nowhere to be started.
    assert_eq!(
        scene.cf4(&["team", "start", "w1"]),
        "w1 is not stopped. It holds no task: its terminal comes up when it is given one.\n"
    );
    // A line to it now is refused, with where what it should know belongs.
    let (ok, _, why) = scene.cf4_raw(&["say", "w1", "Thanks, that was it."]);
    assert!(!ok && why.contains("w1 holds no task") && why.contains("the brief of its next task"), "{why}");

    // Whatever the person does, nothing is tried for it and nothing is said of it: no
    // start offered that starts nothing, and no note after each thing the person does.
    for _ in 0..4 {
        scene.cf4(&["inbox"]);
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(messages_to_chief(&scene).len(), notices_before);
    }
    let member = member_shown(&scene, "w1");
    assert!(!member.running);
    assert_eq!(member.unread, 0);
    assert_eq!(member.held, None);

    // Its next task starts clean without leaking the closed task's follow-up note.
    scene.cf4(&["task", "new", "Say bye", "--brief", "Write bye.", "--to", "w1"]);
    wait(20, "it to read its next task", || scene.out("next.txt").contains("Say bye"));
    let next = scene.out("next.txt");
    assert!(!next.contains("One more thing for next time."), "{next}");
}

#[test]
fn a_line_written_just_before_an_accept_is_never_marked_read_unread() {
    // The task is reported; a line is written to its worker and the task accepted at
    // once, as a Chief does in one turn. The line is typed to the worker while the accept
    // runs, and its read waits for the board; the accept ends its terminal. Carried out
    // after that, the read marked as read what nobody had read.
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
            &format!("cf4 inbox > {}", scene.o("after.txt")),
            &format!("cf4 inbox > {}", scene.o("next.txt")),
            &format!("cf4 inbox >> {}", scene.o("next.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.cf4(&["say", "w1", "One more thing about T-1."]);
    assert!(scene.accept("T-1").contains("T-1 is accepted"));

    // Once T-1 is accepted, its task-scoped note is cleared (whether read during T-1 or expired
    // on accept) so unread does not stay stuck or leak into T-2.
    std::thread::sleep(Duration::from_millis(1500));
    let unread = member_shown(&scene, "w1").unread;
    assert_eq!(unread, 0, "unread: {unread}, what it read: {:?}", scene.out("after.txt"));
    scene.cf4(&["task", "new", "Say bye", "--brief", "Write bye.", "--to", "w1"]);
    wait(20, "it to read T-2", || {
        scene.out("next.txt").contains("Say bye") || scene.out("after.txt").contains("Say bye")
    });
    let t2_read =
        if scene.out("next.txt").contains("Say bye") { scene.out("next.txt") } else { scene.out("after.txt") };
    assert!(!t2_read.contains("One more thing about T-1."), "{t2_read}");
}

/// A Chief that, each turn, adds what it reads to `chief-turns.txt` under a line that names
/// the turn; and three workers' worth of results, written while it is busy.
fn three_things_wait_for_a_busy_chief(scene: &Scene, each_turn: &str) {
    let turns = scene.o("chief-turns.txt");
    let step = |n: usize| format!("echo '== turn {n}' >> {turns}; {{ {each_turn}; }} >> {turns}");
    let steps: Vec<String> = std::iter::once(
        // Its first turn takes a while: what is written meanwhile waits.
        format!("echo '== turn 1' >> {turns}; cf4 inbox >> {turns}; sleep 2"),
    )
    .chain((2..=6).map(step))
    .collect();
    let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
    scene.start_chief(&steps);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "the Chief to be at work", || {
        member_shown(scene, "chief").status.is_some_and(|status| status.state == cf_proto::ProgramState::Working)
    });
}

/// The Chief's turns, once they hold what is waited for. The board counts a message read
/// when it hands it over; what the turn's command prints of it is in the file a moment
/// later, so the file is what is waited on, not the board's count.
fn turns_when(scene: &Scene, what: &str, ready: impl Fn(&[String]) -> bool) -> Vec<String> {
    wait(30, what, || ready(&turns_of(scene)));
    turns_of(scene)
}

/// What the Chief read, turn by turn.
fn turns_of(scene: &Scene) -> Vec<String> {
    scene.out("chief-turns.txt").split("== turn ").skip(1).map(str::to_owned).collect()
}

#[test]
fn what_waits_for_a_busy_chief_is_brought_one_message_a_turn_in_order() {
    let scene = Scene::bare_new(Door::TypedLine);
    three_things_wait_for_a_busy_chief(&scene, "cf4 inbox");
    // Three things are written to it while it works: nothing is brought to it meanwhile.
    for words in ["first result", "second result", "third result"] {
        scene.cf4(&["say", "chief", words]);
    }
    assert_eq!(member_shown(&scene, "chief").unread, 3);
    assert_eq!(turns_of(&scene).len(), 1, "nothing is brought to a team member at work");

    let turns = turns_when(&scene, "the Chief to be brought all three", |turns| {
        turns.get(3).is_some_and(|last| last.contains("third result"))
    });
    assert_eq!(member_shown(&scene, "chief").unread, 0);
    assert_eq!(turns.len(), 4, "{turns:#?}");
    // One message a turn, oldest first, and each time how many more wait.
    for (turn, words, waits) in [
        (1, "first result", "2 more wait for you"),
        (2, "second result", "1 more waits for you"),
        (3, "third result", ""),
    ] {
        let read = &turns[turn];
        assert!(read.contains(words), "turn {turn}: {read}");
        assert_eq!(read.matches("note from the user").count(), 1, "turn {turn}: {read}");
        assert!(read.contains(waits), "turn {turn}: {read}");
        if waits.is_empty() {
            assert!(!read.contains("more wait"), "turn {turn}: {read}");
        }
    }
}

#[test]
fn a_member_that_reads_twice_in_one_turn_is_brought_the_same_message_and_no_other() {
    // An agent that reads until nothing is left would have the lot in one turn.
    let scene = Scene::bare_new(Door::TypedLine);
    three_things_wait_for_a_busy_chief(&scene, "cf4 inbox; echo '-- again'; cf4 inbox");
    for words in ["first result", "second result"] {
        scene.cf4(&["say", "chief", words]);
    }
    // Each turn reads, and reads again: its second answer ends what the turn prints.
    let whole =
        |turn: &String| turn.split_once("-- again").is_some_and(|(_, again)| again.contains("nothing new is with it."));
    let turns = turns_when(&scene, "the Chief to be brought both", |turns| turns.get(2).is_some_and(whole));
    assert_eq!(member_shown(&scene, "chief").unread, 0);
    assert_eq!(turns.len(), 3, "{turns:#?}");
    let (first, again) = turns[1].split_once("-- again").unwrap();
    assert!(first.contains("first result") && !first.contains("second result"), "{first}");
    // Asked again in the same turn, it is given the same message again, said to be the
    // same, and no other: the one that waits is for its next turn.
    assert!(again.contains("first result") && !again.contains("second result"), "{again}");
    assert!(again.contains("You were brought this earlier in this turn"), "{again}");
    assert!(again.contains("1 more waits for you: end your turn, and you are brought it."), "{again}");
    // The one that waited is brought with the next turn, and then nothing waits.
    let (second, again) = turns[2].split_once("-- again").unwrap();
    assert!(second.contains("second result"), "{second}");
    assert!(again.contains("second result"), "{again}");
}

#[test]
fn a_harness_error_on_an_open_task_tells_the_chief_once_and_an_approval_waits_for_the_person() {
    // The owner, 2026-11-29: "An approval prompt should wait for the person. An explicit
    // harness error on an open assignment should send the Chief one notice naming the
    // worker and task, and leave the task open. This is the case I've seen leave work
    // queued with nobody told."
    let scene = Scene::bare_new(Door::TypedLine);
    scene.start_chief(&[&format!("cf4 inbox > {}", scene.o("chief-read.txt"))]);
    let report = |state: &str| format!("printf '\\033]7501;state={state}:app=standin\\007' > /dev/tty");
    // w1's harness reports an error in the middle of its task, twice, and stays there.
    scene.member(
        "w1",
        "worker",
        &[&format!("cf4 inbox > /dev/null; {error}; sleep 0.5; {error}; sleep 600", error = report("error"))],
    );
    // w2's asks for an approval and waits for it.
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!("cf4 inbox > /dev/null; {}; sleep 600", report("blocked"))],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.cf4(&["task", "new", "Say hi too", "--brief", "Write hi.", "--to", "w2"]);
    scene.wait_task("T-1", TaskState::Working);
    scene.wait_task("T-2", TaskState::Working);

    // One note for the Chief, naming the worker and the task; the task stays open.
    wait(20, "the Chief to be told of the error", || scene.out("chief-read.txt").contains("note from board"));
    let told = scene.out("chief-read.txt");
    assert!(told.contains("Worker w1's harness reported an error"), "{told}");
    assert!(told.contains("T-1 is still open"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");
    // Its first read tells it the team as it stands, w2 among it (`BCC-05`); the note names w1
    // and T-1 alone.
    assert!(told.contains("Your team as it stands:\n"), "{told}");
    let note = &told[told.find("note from board").unwrap()..];
    assert!(!note.contains("w2") && !note.contains("T-2"), "{told}");
    // Told once, though it was reported twice; and nothing is said of the one that waits
    // for the person's approval, to the Chief or to the person.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(member_shown(&scene, "chief").unread, 0);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));
    // Person gets the single technical diagnostic note for w1/T-1's unrecovered harness error,
    // and nothing about w2/T-2 waiting for approval (`m-4431`).
    let person_inbox = scene.cf4(&["inbox"]);
    assert!(
        person_inbox.contains("Worker w1's harness reported an error while holding T-1")
            && person_inbox.contains("cf4 screen w1 T-1"),
        "{person_inbox}"
    );
    assert!(!person_inbox.contains("w2") && !person_inbox.contains("T-2"), "{person_inbox}");
    assert_eq!(person_inbox.matches("note from board").count(), 1, "{person_inbox}");
}

#[test]
fn an_error_a_harness_gets_over_by_itself_is_not_told_of() {
    // A harness reports an error, tries again by itself a moment later, and the worker
    // finishes. Told of at the first report, the Chief had a note of an error, in a turn of
    // its own, before the result (the second look, T-50).
    let scene = Scene::bare_new(Door::TypedLine);
    let reads = format!("cf4 inbox >> {}", scene.o("chief-read.txt"));
    scene.start_chief(&[reads.as_str(); 3]);
    let report = |state: &str| format!("printf '\\033]7501;state={state}:app=standin\\007' > /dev/tty");
    scene.member(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; {}; sleep 0.5; {}; sleep 0.3; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
            report("error"),
            report("working")
        )],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(20, "the Chief to read the result", || scene.out("chief-read.txt").contains("result from w1"));
    // Longer than an error is given to pass: nothing more comes.
    std::thread::sleep(Duration::from_secs(4));
    let told = scene.out("chief-read.txt");
    assert!(!told.contains("note from board") && !told.contains("reported an error"), "{told}");
    assert_eq!(member_shown(&scene, "chief").unread, 0);
}

#[test]
fn a_harness_that_errors_before_it_reads_its_task_leaves_no_work_queued_with_nobody_told() {
    // The case the owner has seen: the task is given, the worker's harness fails before
    // it reads anything, and the task sits queued with nobody told.
    let scene = Scene::bare_new(Door::TypedLine);
    scene.start_chief(&[&format!("cf4 inbox > {}", scene.o("chief-read.txt"))]);
    scene.member("w1", "worker", &["printf '\\033]7501;state=error:app=standin\\007' > /dev/tty; sleep 600"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the Chief to be told of the error", || scene.out("chief-read.txt").contains("note from board"));
    let told = scene.out("chief-read.txt");
    assert!(told.contains("Worker w1's harness reported an error while holding T-1"), "{told}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
    // And once: what the board would say later of a task that did not arrive is this round's
    // one note already.
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(member_shown(&scene, "chief").unread, 0);
}

#[test]
fn a_turn_that_ends_after_a_question_is_a_turn_that_ended() {
    // The worker reads its task; its harness asks the person something; the person
    // dismisses it, and the turn ends there: working, waiting, done. Taken as no turn's
    // end, the worker was never reminded and nobody was told: the task sat open, with the
    // member shown as done and no reason given (the second look, T-50).
    let scene = Scene::bare_new(Door::TypedLine);
    scene.start_chief(&[&format!("cf4 inbox > {}", scene.o("chief-read.txt"))]);
    let asks = "printf '\\033]7501;state=blocked:app=standin\\007' > /dev/tty; sleep 0.5";
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; {asks}"),
            // Reminded, it reads the reminder and ends its turn again with nothing reported.
            &format!("cf4 inbox > {}; {asks}", scene.o("reminded.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the worker to be reminded", || scene.out("reminded.txt").contains("T-1 is not finished"));
    // Silent again, after a question again: whoever decides is told, once.
    wait(20, "the Chief to be told", || scene.out("chief-read.txt").contains("note from board"));
    let told = scene.out("chief-read.txt");
    assert!(told.contains("Worker w1 ended its turn on T-1 without reporting a result"), "{told}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
}

#[test]
fn a_question_inside_a_turn_does_not_begin_another_turn() {
    // A harness that asks the person something in the middle of a turn reports that it
    // waits, and that it works again when it is answered. Devin and agy ask before every
    // `cf4 inbox` under their ordinary approval. That is the same turn going on: taken for
    // a new one, the second read brought the next message, and a lost answer stayed lost.
    let scene = Scene::bare_new(Door::TypedLine);
    // Reported to the terminal itself: what a turn prints here goes into a file.
    let asks = "printf '\\033]7501;state=blocked:app=standin\\007' > /dev/tty; sleep 0.5; \
                printf '\\033]7501;state=working:app=standin\\007' > /dev/tty; sleep 0.5";
    three_things_wait_for_a_busy_chief(&scene, &format!("cf4 inbox; {asks}; echo '-- again'; cf4 inbox"));
    for words in ["first result", "second result"] {
        scene.cf4(&["say", "chief", words]);
    }
    let whole =
        |turn: &String| turn.split_once("-- again").is_some_and(|(_, again)| again.contains("nothing new is with it."));
    let turns = turns_when(&scene, "the Chief to be brought both", |turns| turns.get(2).is_some_and(whole));
    assert_eq!(turns.len(), 3, "{turns:#?}");
    for (turn, words, other) in [(1, "first result", "second result"), (2, "second result", "first result")] {
        let (first, again) = turns[turn].split_once("-- again").unwrap();
        assert!(first.contains(words) && !first.contains(other), "turn {turn}: {first}");
        // After the question, in the same turn: the same message again, and no other.
        assert!(again.contains(words) && !again.contains(other), "turn {turn}: {again}");
        assert!(again.contains("You were brought this earlier in this turn"), "turn {turn}: {again}");
    }
}

#[test]
fn what_the_person_writes_to_the_chief_is_brought_ahead_of_what_waited() {
    let scene = Scene::bare_new(Door::TypedLine);
    let turns = scene.o("chief-turns.txt");
    let step = |n: usize| format!("echo '== turn {n}' >> {turns}; {{ cf4 inbox; }} >> {turns}");
    let steps: Vec<String> = std::iter::once(format!("echo '== turn 1' >> {turns}; cf4 inbox >> {turns}; sleep 2"))
        .chain((2..=6).map(step))
        .collect();
    let chief_steps = scene.root.join("chief.steps");
    std::fs::write(&chief_steps, steps.join("\n") + "\n").unwrap();
    let w1_steps = scene.root.join("w1.steps");
    std::fs::write(&w1_steps, "cf4 inbox > /dev/null; cf4 task finish 'the result of the worker'\n").unwrap();
    // Staff Chief + w1 together at ProjectStart so adding w1 does not emit a mid-session TeamNews.
    let started = asked(
        &scene,
        cf_proto::BoardCall::ProjectStart {
            dir: scene.project.to_string_lossy().into_owned(),
            name: None,
            members: vec![
                cf_proto::board::MemberSpec {
                    tier: None,
                    backup_of: None,
                    name: "chief".to_owned(),
                    role: cf_proto::MemberRole::Chief,
                    harness: "scripted".to_owned(),
                    model: None,
                    effort: None,
                    read: None,
                    args: vec![chief_steps.to_string_lossy().into_owned()],
                },
                cf_proto::board::MemberSpec {
                    tier: Some(cf_proto::Tier::Standard),
                    backup_of: None,
                    name: "w1".to_owned(),
                    role: cf_proto::MemberRole::Worker,
                    harness: "scripted".to_owned(),
                    model: None,
                    effort: None,
                    read: None,
                    args: vec![w1_steps.to_string_lossy().into_owned()],
                },
            ],
            specs: None,
        },
    );
    assert!(matches!(started, HostResponse::Board { .. }), "{started:?}");
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "the Chief to be at work", || {
        member_shown(&scene, "chief").status.is_some_and(|status| status.state == cf_proto::ProgramState::Working)
    });
    // A worker's result waits; then the person writes.
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.cf4(&["say", "chief", "A word from the person."]);
    let turns = turns_when(&scene, "the Chief to be brought both", |turns| {
        turns.get(2).is_some_and(|last| last.contains("the result of the worker"))
    });
    assert_eq!(member_shown(&scene, "chief").unread, 0);
    assert!(turns[1].contains("A word from the person."), "{turns:#?}");
    assert!(turns[2].contains("the result of the worker"), "{turns:#?}");
}

#[test]
fn a_chief_that_does_not_read_is_told_of_once_however_many_results_wait() {
    // It takes each line typed to it and runs a turn, and never reads.
    let scene = Scene::new_chief(Door::TypedLine, &["true"; 12]);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(30, "the person to be told the Chief does not read", || scene.board().unread_for_you >= 1);
    assert!(scene.cf4(&["inbox"]).contains("The Chief (chief) has not read the last message"));

    // Three workers' worth of results arrive behind what it has not read: each is a new
    // reason to tell it, and it is told; the person is not written a note for each.
    for (name, tier, task) in [("w1", "standard", "T-1"), ("w2", "complex", "T-2"), ("w3", "light", "T-3")] {
        scene.member_tiered(name, "worker", tier, &["cf4 inbox > /dev/null; cf4 task finish done"]);
        scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", name]);
        scene.wait_task(task, TaskState::Done);
    }
    std::thread::sleep(Duration::from_secs(6));
    // All three results are routed to the Chief and wait unread behind the person's message.
    assert_eq!(member_shown(&scene, "chief").unread, 4);
    let written = scene.cf4(&["inbox"]);
    assert_eq!(written.matches("has not read").count(), 0, "{written}");
    // And its terminal was not typed into again for each of them: told, and once more,
    // of what the person wrote; a result that arrives behind that is no new try. (Two
    // more lines for each would be six turns of a Chief that does not read.)
    let turns = std::fs::read_to_string(scene.root.join("chief.steps.how")).unwrap_or_default();
    assert_eq!(turns.lines().count(), 2, "{turns:?}");

    // The person writes to it: a new try. It is told again, and once more.
    scene.cf4(&["say", "chief", "Are you there?"]);
    wait(30, "the Chief to be told again", || {
        std::fs::read_to_string(scene.root.join("chief.steps.how")).unwrap_or_default().lines().count() == 4
    });
}

#[test]
fn a_chief_that_reads_after_all_is_said_to_have_read() {
    // Told twice, it does not read; written to once more, it does: one message a turn.
    let scene = Scene::new_chief(Door::TypedLine, &["true", "true", "cf4 inbox > /dev/null", "cf4 inbox > /dev/null"]);
    scene.cf4(&["say", "chief", "Are you there?"]);
    wait(30, "the person to be told the Chief does not read", || scene.board().unread_for_you >= 1);
    assert!(scene.cf4(&["inbox"]).contains("The Chief (chief) has not read the last message"));

    scene.cf4(&["say", "chief", "Once more."]);
    wait(30, "the person to be told the Chief has read", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(
        told.contains("The Chief (chief) has now read the pending message. The earlier alert is resolved."),
        "{told}"
    );
    assert_eq!(told.matches("note from board").count(), 1, "{told}");
    // The second line it was written is brought in a turn of its own.
    wait(20, "the Chief to be brought the second line", || member_shown(&scene, "chief").unread == 0);
}

/// A place a stand-in's step waits at until the test lets it through. Two files: the step
/// leaves one as it gets there, and goes on once the test has left the other. Letting it
/// through never waits on the step, and a step that never gets there is seen.
struct Gate {
    reached: PathBuf,
    opened: PathBuf,
}

impl Gate {
    fn new(scene: &Scene, name: &str) -> Self {
        Self { reached: scene.root.join(format!("{name}.reached")), opened: scene.root.join(format!("{name}.opened")) }
    }

    /// What a step runs to wait at the gate: it looks for the file as the stand-in's own door
    /// does, and is let through by the file alone.
    fn step(&self) -> String {
        format!("touch '{}' && while [ ! -e '{}' ]; do sleep 0.05; done", self.reached.display(), self.opened.display())
    }

    fn reached(&self) -> bool {
        self.reached.exists()
    }

    /// Lets the step through, whether it is there yet or not.
    fn open(&self) {
        std::fs::write(&self.opened, "").unwrap();
    }
}

impl Drop for Gate {
    /// A test that failed before it opened the gate leaves no step waiting there.
    fn drop(&mut self) {
        let _ = std::fs::write(&self.opened, "");
    }
}

/// Waits until the Chief's second turn, the one its board line was typed once more for, is at
/// `gate`. As soon as that turn's step has ended, or the Chief's terminal has gone, without
/// getting there, says what was seen instead: nothing waits for a step that will not come.
fn the_chiefs_second_turn_at(scene: &Scene, gate: &Gate) -> Result<(), String> {
    let file = |name: &str| std::fs::read_to_string(scene.root.join(name)).unwrap_or_default();
    // The stand-in writes `turn <n>` into its record of the conversation as a turn's step ends.
    let second_step_ended = || {
        std::fs::read_dir(scene.root.join("home/records")).into_iter().flatten().flatten().any(|entry| {
            std::fs::read_to_string(entry.path()).unwrap_or_default().lines().any(|line| line.ends_with("\tturn 2"))
        })
    };
    let mut began_before = false;
    let mut missed = None;
    scene.wait_board(30, "the Chief's second turn to reach its gate", |board| {
        // What says the step will not come is looked at before the gate: a step that got there
        // left its mark before it ended. A board asked for after the turn was seen to begin
        // shows the terminal that began it, or that it is gone.
        let began = std::mem::replace(&mut began_before, file("chief.steps.how").lines().count() >= 2);
        let ended = second_step_ended();
        let starts = file("chief.steps.starts").lines().count();
        let chief = board.members.iter().find(|member| member.name == "chief");
        let running = chief.is_some_and(|chief| chief.running);
        if gate.reached() {
            return true;
        }
        let why = if ended {
            "its step ended"
        } else if began && (!running || starts > 1) {
            "its terminal exited"
        } else {
            return false;
        };
        missed = Some(format!(
            "the Chief's second turn never reached its gate: {why}. How its turns began: {:?}; starts: {starts}; \
             running: {running}; status: {:?}; held: {:?}; steps: {}",
            file("chief.steps.how"),
            chief.and_then(|chief| chief.status.as_ref()).map(|status| status.state),
            chief.and_then(|chief| chief.held.as_deref()),
            scene.root.join("chief.steps").display(),
        ));
        true
    });
    missed.map_or(Ok(()), Err)
}

/// The Chief's second turn, the one its board line was typed once more for, is under way and
/// waits at a gate: it is shown working, which is what holds its message, and not given up on.
fn the_chiefs_second_turn_is_under_way(scene: &Scene, gate: &Gate) {
    the_chiefs_second_turn_at(scene, gate).unwrap_or_else(|why| panic!("{why}"));
    // The stand-in says it works before its step begins; the host may hear it a moment after
    // the step is at the gate. The turn cannot end while it waits there.
    let board = scene.wait_board(20, "the Chief to be shown working", |board| {
        board.members.iter().any(|member| {
            member.name == "chief"
                && member.status.as_ref().is_some_and(|status| status.state == cf_proto::ProgramState::Working)
        })
    });
    let chief = board.members.iter().find(|member| member.name == "chief").unwrap();
    assert_eq!(chief.unread, 1, "{chief:?}");
    assert_eq!(chief.held.as_deref(), Some("working"), "{chief:?}");
    assert_eq!(board.unread_for_you, 0, "{board:?}");
}

/// A test whose step never gets to its gate is told so at once, with what was seen, whether
/// that turn ended without it or the terminal went; and nothing is left waiting there.
#[test]
fn a_second_turn_that_never_reaches_its_gate_is_said_to_at_once() {
    for (step, says) in [("exit 3", "its step ended"), ("kill -9 $PPID", "its terminal exited")] {
        let scene = Scene::bare_new(Door::TypedLine);
        let gate = Gate::new(&scene, "second-turn.gate");
        scene.start_chief(&["true", step, "true", "true"]);
        scene.cf4(&["say", "chief", "Are you there?"]);
        let why = the_chiefs_second_turn_at(&scene, &gate).expect_err(step);
        eprintln!("{step}: {why}");
        assert!(why.contains(says) && why.contains("never reached its gate"), "{step}: {why}");
        assert!(!gate.reached(), "{step}: {why}");
    }
}

#[test]
fn a_chief_that_reads_in_the_turn_it_was_told_once_more_for_is_never_said_not_to_have_read() {
    let scene = Scene::bare_new(Door::TypedLine);
    let gate = Gate::new(&scene, "second-turn.gate");
    // Its first turn does not read. Told once more, it reads in the turn that starts, a while
    // after the turn began: a turn of an agent's takes its time.
    scene.start_chief(&["true", &format!("{}; cf4 inbox > /dev/null", gate.step()), "true", "true"]);
    scene.cf4(&["say", "chief", "Are you there?"]);

    the_chiefs_second_turn_is_under_way(&scene, &gate);
    gate.open();
    // It read, and its turn ended: there is nothing it has not read, so nothing to be said of.
    let board = scene.wait_board(20, "the Chief to read and end its turn", |board| {
        board.members.iter().any(|member| {
            member.name == "chief"
                && member.unread == 0
                && member.status.as_ref().is_some_and(|status| status.state == cf_proto::ProgramState::Done)
        })
    });
    assert_eq!(board.unread_for_you, 0, "{board:?}");
    let told = scene.cf4(&["inbox"]);
    assert!(!told.contains("has not read"), "{told}");
    assert!(!told.contains("alert is resolved"), "{told}");
    assert_eq!(told.matches("note from board").count(), 0, "{told}");
    // Told twice, no more: no third line was typed to it.
    let turns = std::fs::read_to_string(scene.root.join("chief.steps.how")).unwrap_or_default();
    assert_eq!(turns.lines().count(), 2, "{turns:?}");
}

#[test]
fn a_chief_whose_turn_it_was_told_once_more_for_ends_unread_is_said_so_then_and_once() {
    let scene = Scene::bare_new(Door::TypedLine);
    let gate = Gate::new(&scene, "second-turn.gate");
    // Neither turn it is told for reads; the second takes a while. Written to again, it reads,
    // a message a turn.
    scene.start_chief(&["true", &gate.step(), "cf4 inbox > /dev/null", "cf4 inbox > /dev/null"]);
    scene.cf4(&["say", "chief", "Are you there?"]);

    // Not while the turn it was told once more for is under way.
    the_chiefs_second_turn_is_under_way(&scene, &gate);
    gate.open();
    // That turn ended, and it did not read: the person is told now, once.
    wait(30, "the person to be told the Chief does not read", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(
        told.contains("The Chief (chief) has not read the last message: notified twice without reading its inbox"),
        "{told}"
    );
    assert_eq!(told.matches("note from board").count(), 1, "{told}");

    // Written to, it reads what it had not: the person is told that, once, and of nothing else.
    scene.cf4(&["say", "chief", "Once more."]);
    wait(30, "the person to be told the Chief has read", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(
        told.contains("The Chief (chief) has now read the pending message. The earlier alert is resolved."),
        "{told}"
    );
    assert!(!told.contains("has not read"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");
    // It reads the second line in a turn of its own, and nothing more is said of it.
    wait(20, "the Chief to be brought the second line", || member_shown(&scene, "chief").unread == 0);
    let board = scene.wait_board(20, "the Chief's last turn to end", |board| {
        board.members.iter().any(|member| {
            member.name == "chief"
                && member.status.as_ref().is_some_and(|status| status.state == cf_proto::ProgramState::Done)
        })
    });
    assert_eq!(board.unread_for_you, 0, "{board:?}");
}

#[test]
fn a_chief_that_did_not_read_is_said_so_though_the_persons_turn_began_at_once() {
    let scene = Scene::bare_new(Door::TypedLine);
    let retry = Gate::new(&scene, "retry.gate");
    let persons = Gate::new(&scene, "persons-turn.gate");
    // The turn its board line was typed once more for does not read. The person's line, typed
    // meanwhile, is its next turn: its harness says that one ended and the next began in one
    // write, before the board looks. The person's turn reads.
    let second = format!(
        r"{} && IFS= read -r line < /dev/tty && printf '\033]7501;state=done:app=standin\007\033]7501;state=working:app=standin\007' > /dev/tty && {} && cf4 inbox > /dev/null",
        retry.step(),
        persons.step()
    );
    scene.start_chief(&["true", &second, "true"]);
    scene.cf4(&["say", "chief", "Are you there?"]);

    the_chiefs_second_turn_is_under_way(&scene, &retry);
    type_into(&scene, "chief", b"Something else.");
    type_into(&scene, "chief", b"\r");
    retry.open();
    the_chiefs_second_turn_at(&scene, &persons).unwrap_or_else(|why| panic!("{why}"));
    // Said while the person's turn is under way, with nothing written to it since.
    wait(20, "the person to be told the Chief does not read", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(
        told.contains("The Chief (chief) has not read the last message: notified twice without reading its inbox"),
        "{told}"
    );
    assert_eq!(told.matches("note from board").count(), 1, "{told}");

    // It reads in the person's turn: said once, and nothing else.
    persons.open();
    wait(20, "the person to be told the Chief has read", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(
        told.contains("The Chief (chief) has now read the pending message. The earlier alert is resolved."),
        "{told}"
    );
    assert!(!told.contains("has not read"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");
    assert_eq!(member_shown(&scene, "chief").unread, 0);
    // Its board line was typed twice, and no more.
    assert_eq!(std::fs::read_to_string(scene.root.join("chief.steps.how")).unwrap_or_default(), "typed\ntyped\n");
    let board = scene.wait_board(20, "the Chief's turn to end", |board| {
        board.members.iter().any(|member| {
            member.name == "chief"
                && member.status.as_ref().is_some_and(|status| status.state == cf_proto::ProgramState::Done)
        })
    });
    assert_eq!(board.unread_for_you, 0, "{board:?}");
}

#[test]
fn a_chief_that_cannot_be_started_for_what_its_worker_asks_is_told_of_to_the_person() {
    let scene = Scene::with_chief(
        Scripted { door: Door::TypedLine, start: Start::Dies, briefed: true, says: Says::Nothing },
        &[],
    );
    scene.cf4(&["say", "chief", "Are you there?"]);
    wait(20, "the person to be told the Chief could not be started", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(
        told.contains(
            "The Chief (chief) has not read the last message: harness exited during startup 2 times in a row"
        ),
        "{told}"
    );
    assert!(told.contains("Start it with: cf4 team start chief"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");
}

#[test]
fn a_worker_whose_terminal_ended_is_started_again_by_the_chiefs_own_line() {
    // What the note says would help, helps: nobody but the Chief does anything here.
    let scene = Scene::bare_new(Door::TypedLine);
    let read = scene.o("chief-read.txt");
    scene.start_chief(&[
        "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null",
        // It reads that the terminal ended, and writes to its worker as the note says.
        &format!("cf4 inbox >> {read}; cf4 say w1 'Go on with T-1.' > /dev/null"),
        &format!("cf4 inbox >> {read}"),
    ]);
    scene.member(
        "w1",
        "worker",
        &[
            // It reads its task, and its harness is gone in the middle of it.
            "cf4 inbox > /dev/null && kill -9 $PPID",
            "cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
        ],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);
    scene.wait_task("T-1", TaskState::Done);
    let read = scene.out("chief-read.txt");
    assert!(read.contains("Send a message to restart it: write to @w1 on the board about T-1"), "{read}");
    assert_eq!(scene.board().unread_for_you, 0, "the person was asked for nothing");
}

#[test]
fn a_line_that_cannot_help_a_stuck_worker_brings_no_second_note() {
    let scene = Scene::bare_new(Door::TypedLine);
    let read = scene.o("chief-read.txt");
    // Told that nothing more is told to its worker until the person has had a hand in its
    // terminal, the Chief writes to it all the same, each time it reads.
    let again = format!("cf4 inbox >> {read}; cf4 say w1 'Are you there?' > /dev/null");
    scene.start_chief(&[
        "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null",
        &again,
        &again,
        &again,
    ]);
    // Its terminal is idle and takes nothing typed to it: no turn begins.
    scene.member("w1", "worker", &["#deaf"]);
    scene.cf4(&["say", "chief", "Get hi written."]);
    wait(40, "the Chief to be told the task did not reach its worker", || {
        notes_from_the_board(&scene.out("chief-read.txt")) >= 1
    });
    let told = scene.out("chief-read.txt");
    assert!(told.contains("T-1 has not reached worker w1: notified, but no turn started"), "{told}");
    assert!(told.contains("Delivery is paused until the user interacts with its terminal"), "{told}");
    assert!(!told.contains("cf4 say w1 "), "{told}");
    // Its line changed nothing, and nothing is said a second time: no note, turn, line,
    // note, at a turn each. (With Enter pressed three times, the note comes late enough for the
    // board's own note that the team changed, as the scene added its members, to come too.)
    std::thread::sleep(Duration::from_secs(4));
    let read = scene.out("chief-read.txt");
    assert_eq!(read.matches("has not reached worker w1").count(), 1, "{read}");
}

#[test]
fn work_given_to_a_worker_the_person_stopped_is_told_of_to_the_chief() {
    let scene = Scene::bare_new(Door::TypedLine);
    let chief_read = a_chief_that_gives_one_task(&scene);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; cf4 task finish done"]);
    scene.cf4(&["team", "stop", "w1"]);
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(20, "the Chief to be told its worker is stopped", || notes_from_the_board(&chief_read()) >= 1);
    let read = chief_read();
    assert!(
        read.contains("T-1 has not reached worker w1: the user stopped it. The board does not start stopped members. Only the user can start it: tell the user what you need."),
        "{read}"
    );
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));

    // The person starts it: it reads, the Chief is told that it has, and it does the work.
    scene.cf4(&["team", "start", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(20, "the Chief to read that its worker has read", || chief_read().contains("has now read"));
    let read = chief_read();
    assert!(read.contains("Worker w1 has now read the pending message for T-1"), "{read}");
    assert_eq!(read.matches("has now read").count(), 1, "{read}");
}

#[test]
fn a_result_or_a_question_reaches_the_chief_with_nothing_added() {
    for (step, expected) in [
        (
            "cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
            "T-1 is done: hello.txt says hi",
        ),
        ("cf4 inbox > /dev/null; cf4 ask 'Which greeting?'", "Which greeting?"),
    ] {
        let scene = Scene::bare_new(Door::TypedLine);
        let chief_read = a_chief_that_gives_one_task(&scene);
        scene.member("w1", "worker", &[step]);
        scene.cf4(&["say", "chief", "Get hi written."]);
        wait(20, "the Chief to read what its worker said", || chief_read().contains(expected));
        std::thread::sleep(Duration::from_millis(2500));
        let read = chief_read();
        assert_eq!(notes_from_the_board(&read), 0, "{read}");
        assert_eq!(read.matches(expected).count(), 1, "{read}");
    }
}

#[test]
fn a_worker_stopped_and_started_by_the_person_is_told_of_to_nobody() {
    // The worker of this scene read its reminder and said nothing: the Chief was told of that.
    let scene = a_worker_resting_in_the_middle_of_its_task();
    wait(10, "the Chief to be told of the silent worker", || !messages_to_chief(&scene).is_empty());
    let before = messages_to_chief(&scene);
    assert_eq!(before.len(), 1, "{before:?}");
    assert!(before[0].body.contains("Worker w1 ended its turn on T-1 without reporting a result"), "{before:?}");

    // Stopped by the person: its terminal did not end by itself, and nobody is told.
    scene.cf4(&["team", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !member_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(messages_to_chief(&scene).len(), 1);
    assert_eq!(scene.cf4(&["team", "start", "w1"]), "w1 is started.\n");
    scene.wait_task("T-1", TaskState::Done);
    let after = messages_to_chief(&scene);
    assert_eq!(after.len(), 2, "the result, and nothing else: {after:?}");
    assert_eq!(after[1].kind, cf_proto::MessageKind::Result);
    assert!(after[1].body.contains("done"), "{after:?}");
}

/// A refusal its harness gets over by itself (it reports the turn's end, then tries again a
/// moment later, as Pi retries): it stands no more, and nothing moves. A refusal stands as long
/// as an error must.
#[test]
fn a_refusal_its_harness_gets_over_by_itself_moves_nothing() {
    let scene = Scene::new(Door::TypedLine);
    let report = |state: &str| format!("printf '\\033]7501;state={state}:app=standin\\007' > /dev/tty");
    let refused = "printf 'refused\\t%s\\t429 Rate limit reached\\n' \"$(perl -MTime::HiRes=time -e 'printf \"%d\", time*1000')\" >> \"$STANDIN_RECORD\"";
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &[&format!(
            "cf4 inbox > /dev/null; {refused}; {}; sleep 1; {}; cf4 task finish 'did it' > /dev/null",
            report("done"),
            report("working")
        )],
    );
    let steps = scene.root.join("w1-backup.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null && cf4 task finish 'by the backup' > /dev/null\n").unwrap();
    scene.cf4(&["team", "backup", "w1", "--harness", "other", "--", &steps.to_string_lossy()]);
    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--tier", "standard", "--role", "worker"]);
    scene.wait_task("T-1", TaskState::Done);
    std::thread::sleep(std::time::Duration::from_secs(3));
    let task = scene.board().tasks.into_iter().find(|t| t.id == "T-1").unwrap();
    assert_eq!((task.assignee.as_deref(), task.state), (Some("w1"), TaskState::Done));
    let yours = scene.cf4(&["messages"]);
    assert!(!yours.contains("moved") && !yours.contains("refused"), "{yours}");
}

/// A harness that names its own session, as Muse Code does, and whose provider refuses its
/// first turn before the agent calls the board at all: the board heard the session when the
/// harness started the board's server, so the refusal is read, and the task moved for it.
#[test]
fn a_first_turn_refused_before_any_call_is_read_where_the_harness_started_the_boards_server() {
    let harness = Scripted { door: Door::TypedLine, start: Start::ServesTheBoard, briefed: true, says: Says::Nothing };
    let scene = Scene::on(|root| Host::apart(root, &harness));
    let refused = "printf 'refused\\t%s\\tUsage limit reached\\n' \"$(perl -MTime::HiRes=time -e 'printf \"%d\", time*1000')\" >> \"$STANDIN_RECORD\"";
    let error = "printf '\\033]7501;state=error:app=standin\\007' > /dev/tty";
    scene.member_tiered("w1", "worker", "standard", &[&format!("{refused}; {error}; sleep 600")]);
    let steps = scene.root.join("w1-backup.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null && cf4 task finish 'by the backup' > /dev/null\n").unwrap();
    scene.cf4(&["team", "backup", "w1", "--harness", "other", "--", &steps.to_string_lossy()]);
    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--tier", "standard", "--role", "worker"]);
    scene.wait_task("T-1", TaskState::Done);
    let task = scene.board().tasks.into_iter().find(|t| t.id == "T-1").unwrap();
    assert_eq!((task.assignee.as_deref(), task.state), (Some("w1-backup"), TaskState::Done));
    // The Chief receives the sanitized move notice (never raw provider text) and the backup's
    // result; the person receives no move notice (`QM-A01`).
    let to_chief = messages_to_chief(&scene);
    assert!(
        to_chief.iter().any(|m| m.from == cf_ledger::Party::Board
            && m.body.contains("T-1 is moved to @w1-backup, @w1's backup. It finishes there.")),
        "{to_chief:?}"
    );
    assert!(to_chief.iter().all(|m| !m.body.contains("quota")), "{to_chief:?}");
    let results: Vec<_> = to_chief.iter().filter(|m| m.kind == cf_proto::MessageKind::Result).collect();
    assert_eq!(results.len(), 1, "{to_chief:?}");
    assert!(results[0].body.contains("by the backup"), "{to_chief:?}");
    assert!(to_chief.iter().all(|m| !m.body.contains("Usage limit reached")), "{to_chief:?}");
    assert!(!scene.cf4(&["inbox"]).contains("is moved to"));
    // The task's history keeps the move, and the refusal it was read for.
    let shown = scene.cf4(&["task", "show", "T-1"]);
    assert!(shown.contains("w1-backup") && shown.contains("(from @w1 · Usage limit reached "), "{shown}");
}

#[test]
fn a_door_that_is_the_harnesss_own_command_is_used_once_the_board_knows_the_session() {
    let scene = Scene::bare_new(Door::Command);
    let finishes = Gate::new(&scene, "w1-finishes");
    let grant = scene.root.join("chief.grant");
    scene.start_chief(&[
        &format!(
            "printf %s \"$CF4_MEMBER\" > '{}' && cf4 inbox && \
             cf4 task new 'Say hi' --brief 'Write hi into hello.txt.' --to w1",
            grant.display()
        ),
        "cf4 inbox && cf4 task accept T-1",
    ]);
    let finish = format!("{} && cf4 task finish 'hello.txt says hi'", finishes.step());
    scene.member("w1", "worker", &[&format!("cf4 inbox && echo hi > hello.txt && {finish}")]);
    scene.cf4(&["say", "chief", "Please add a hello file."]);
    wait(30, "the worker to be about to finish", || finishes.reached());
    wait(30, "the Chief's first turn to end", || {
        member_shown(&scene, "chief").status.is_some_and(|status| status.state == cf_proto::ProgramState::Done)
    });
    // The harness's own hook, as that turn ends, in the Chief's terminal.
    let payload = codex::turn_ended_in(&scene.root.join("home"), &scene.project, "sess-1");
    let hook = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
        .args(["session-role", "--notify", &payload])
        .cwd(&scene.project)
        .env("CF4_SOCKET", &scene.host.socket)
        .env("CF4_MEMBER", std::fs::read_to_string(&grant).unwrap())
        .output()
        .unwrap();
    assert!(hook.success(), "{hook:?}");
    finishes.open();
    scene.wait_task("T-1", TaskState::Finished);
    assert_eq!(std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(), "hi\n");

    // The Chief's first message was typed: the board did not know its session yet. Its calls
    // named it, which proves nothing of it; its hook proved it, a root conversation's, and the
    // second message came in by the harness's own command, with the session and the board's one
    // line filled in.
    let read = |name: &str| std::fs::read_to_string(scene.root.join(name)).unwrap_or_default();
    assert_eq!(read("chief.steps.how"), "typed\ndoor\n");
    assert_eq!(read("chief.steps.line"), "Read your board inbox with cf4 inbox.");
    assert_eq!(read("w1.steps.how"), "typed\n");
    // Each of them once, whole: the line typed, then the line handed in, and nothing more.
    let one_line = "[Read your board inbox with cf4 inbox.]\n";
    assert_eq!(read("chief.steps.lines"), one_line);
    assert_eq!(read("chief.steps.handed"), one_line);
    assert_eq!(read("w1.steps.lines"), one_line);
    assert_eq!(read("w1.steps.handed"), "");
}

#[test]
fn an_agent_that_was_not_handed_its_place_at_launch_reads_it_with_its_first_inbox() {
    let unbriefed = Scene::with_chief(
        Scripted { door: Door::TypedLine, start: Start::Normal, briefed: false, says: Says::Nothing },
        &[],
    );
    unbriefed.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > {}", unbriefed.o("first.txt")),
            // The nudge: the first turn ended with the task unfinished.
            &format!("cf4 inbox > {} && cf4 task finish done", unbriefed.o("second.txt")),
        ],
    );
    unbriefed.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    unbriefed.wait_task("T-1", TaskState::Done);
    let first = unbriefed.out("first.txt");
    assert!(first.starts_with("You are **@w1**, a Worker on this project."), "{first}");
    assert!(first.contains("T-1: Say hi"), "{first}");
    // Once for a pane, not with every read.
    let second = unbriefed.out("second.txt");
    assert!(second.contains("T-1 is not finished"), "{second}");
    assert!(!second.contains("You are a worker"), "{second}");

    // A harness that took the role text into its own instructions is not told it again.
    let briefed = Scene::new_chief(Door::TypedLine, &[]);
    briefed.member("w1", "worker", &[&format!("cf4 inbox > {} && cf4 task finish done", briefed.o("first.txt"))]);
    briefed.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    briefed.wait_task("T-1", TaskState::Done);
    let first = briefed.out("first.txt");
    assert!(first.starts_with("m-1 · task from the user · T-1"), "{first}");
}

#[test]
fn a_member_whose_harness_was_gone_in_the_middle_of_a_task_goes_on_when_it_is_started_again() {
    // The stand-in here also does what Codex does each time it starts: it reports idle,
    // work for a moment, and idle again, with no turn run.
    let scene =
        Scene::bare_with(Scripted { door: Door::TypedLine, start: Start::Blips, briefed: true, says: Says::Nothing });
    scene.start_chief(&[&format!("cf4 inbox > {}", scene.o("chief.txt"))]);
    scene.member(
        "w1",
        "worker",
        &[
            // The worker reads its task, and its harness is then gone in the middle of it.
            "cf4 inbox && kill -9 $PPID",
            &format!("cf4 inbox > {}", scene.o("after.txt")),
            &format!("cf4 inbox && cf4 task show > {} && cf4 task finish done", scene.o("mine.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the worker's harness to be gone", || {
        scene.board().members.iter().any(|member| member.name == "w1" && !member.running)
    });
    // Nothing starts it again by itself: the Chief is told, once, and what it can do.
    wait(10, "the Chief to read that the worker's terminal ended", || !scene.out("chief.txt").is_empty());
    let told = scene.out("chief.txt");
    assert!(told.contains("Worker w1's terminal ended while T-1 was in progress"), "{told}");
    assert!(told.contains("Send a message to restart it: write to @w1 on the board about T-1"), "{told}");
    assert!(!told.contains("Only the user"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");

    // The next message starts its harness again, in the same copy. It is told nothing about
    // a turn that ended: none has, and it has something to read.
    scene.cf4(&["say", "w1", "How is it going?"]);
    wait(20, "the worker to read the message", || !scene.out("after.txt").is_empty());
    let after = scene.out("after.txt");
    assert!(after.contains("How is it going?"), "{after}");
    assert!(!after.contains("is not finished"), "{after}");
    // It is a new session of its harness and remembers nothing: with its first read it is
    // told the task it holds, as it stands.
    assert!(after.contains("You hold T-1: Say hi"), "{after}");
    assert!(after.contains("Write hi."), "{after}");

    // That turn did end with the task open: now it is nudged, once, and finishes. Before it
    // does, it reads its own task again, without having to name it.
    scene.wait_task("T-1", TaskState::Done);
    let mine = scene.out("mine.txt");
    assert!(mine.contains("T-1") && mine.contains("Write hi."), "{mine}");
}

#[test]
fn a_typed_line_whose_enter_was_not_taken_gets_its_enter_again_and_not_the_line() {
    // Muse Code does this now and then as it starts: the line is in its prompt, unsent.
    let scene =
        Scene::with(Scripted { door: Door::TypedLine, start: Start::LosesEnter, briefed: true, says: Says::Nothing });
    scene.member("w1", "worker", &["cf4 inbox && cf4 task finish done"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    // The board's line once, then Enter alone: the line is not typed on top of itself.
    let lines = std::fs::read_to_string(scene.root.join("w1.steps.lines")).unwrap();
    assert_eq!(lines, "[Read your board inbox with cf4 inbox.]\n[]\n");
}

#[test]
fn a_worker_stopped_in_the_middle_of_its_task_goes_on_when_it_is_started_again() {
    let scene = a_worker_resting_in_the_middle_of_its_task();
    scene.cf4(&["team", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !member_shown(&scene, "w1").running);
    assert_eq!(member_shown(&scene, "w1").unread, 0);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));

    // Started again, its new terminal is not left to sit: it is told to read, is told the
    // task as it stands with that, and finishes it.
    let said = scene.cf4(&["team", "start", "w1"]);
    assert_eq!(said, "w1 is started.\n");
    scene.wait_task("T-1", TaskState::Done);
    let after = scene.out("after-start.txt");
    assert!(after.contains("You hold T-1: Say hi"), "{after}");
    assert!(after.contains("Write hi."), "{after}");
    assert!(after.contains("Your terminal restarted"), "{after}");

    // Asked again while it runs, it is written nothing: it was not stopped.
    let said = scene.cf4(&["team", "start", "w1"]);
    assert_eq!(said, "w1 is started.\n");
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(member_shown(&scene, "w1").unread, 0);
}

#[test]
fn a_worker_whose_terminal_is_gone_in_the_middle_of_its_task_says_so_and_goes_on_when_started() {
    let mut scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            // The worker reads its task, and its harness is then gone in the middle of it.
            "cf4 inbox > /dev/null && kill -9 $PPID",
            &format!("cf4 inbox > {} && cf4 task finish done", scene.o("after.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the worker's harness to be gone", || !member_shown(&scene, "w1").running);

    // Nothing waits to be read, so nothing would start it: the board says what it is
    // waiting for, and how to go on.
    let why = "terminal exited while T-1 is in progress; restart with: cf4 team start w1";
    let now = member_shown(&scene, "w1");
    assert_eq!((now.unread, now.held.as_deref()), (0, Some(why)));
    assert!(scene.cf4(&["board"]).contains(why), "{}", scene.cf4(&["board"]));

    // When the host is started again on the same store, the project is paused, and that
    // is what its line says: no terminal of it is there, and none is expected yet.
    scene.host.stop();
    scene.host = Host::start(
        &scene.root,
        Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing },
    );
    std::thread::sleep(Duration::from_millis(1500));
    let now = member_shown(&scene, "w1");
    assert!(!now.running, "{now:?}");
    assert_eq!(now.held.as_deref(), Some("project is paused; resume with: cf4 project resume"));

    // Started by the person, it is told to go on, and finishes.
    assert_eq!(scene.cf4(&["team", "start", "w1"]), "w1 is started.\n");
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.out("after.txt").contains("You hold T-1: Say hi"), "{}", scene.out("after.txt"));
}

#[test]
fn a_member_that_cannot_be_started_says_why_and_the_start_is_a_failure() {
    let scene = a_worker_resting_in_the_middle_of_its_task();
    scene.cf4(&["team", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !member_shown(&scene, "w1").running);
    // The project's folder is not where it was.
    let copy = scene.project.clone();
    let away = scene.root.join("away");
    std::fs::rename(&copy, &away).unwrap();

    let (ok, out, why) = scene.cf4_raw(&["team", "start", "w1"]);
    assert!(!ok, "a start that failed was reported as done: {out}");
    assert!(why.contains("w1 could not be started: "), "{why}");
    let now = member_shown(&scene, "w1");
    assert!(!now.running && !now.stopped, "{now:?}");
    assert!(now.held.is_some(), "the board shows no reason: {now:?}");
    // The reason is one line: the board shows a member on one line.
    assert!(!now.held.as_deref().unwrap_or_default().contains('\n'), "{now:?}");
    assert!(scene.cf4(&["board"]).contains("held: "), "{}", scene.cf4(&["board"]));

    // Put back, it starts, and goes on.
    std::fs::rename(&away, &copy).unwrap();
    assert_eq!(scene.cf4(&["team", "start", "w1"]), "w1 is started.\n");
    scene.wait_task("T-1", TaskState::Done);
}

#[test]
fn a_start_that_failed_is_not_held_against_a_member_whose_task_was_accepted_since() {
    let scene = Scene::bare_new(Door::TypedLine);
    let go = scene.o("accept-now");
    scene.start_chief(&[
        "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null",
        // The Chief reads the result, and accepts when the test says so: nobody but the
        // Chief touches the board from then on.
        &format!(
            "cf4 inbox > /dev/null; while [ ! -e {go} ]; do sleep 0.1; done; \
             cf4 task accept T-1 > /dev/null"
        ),
    ]);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["say", "chief", "Get hi written."]);
    scene.wait_task("T-1", TaskState::Done);

    // The worker is stopped, the project's folder is away for a moment, and a start fails
    // for that.
    scene.cf4(&["team", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !member_shown(&scene, "w1").running);
    let copy = scene.project.clone();
    let away = scene.root.join("away");
    std::fs::rename(&copy, &away).unwrap();
    let (ok, _, why) = scene.cf4_raw(&["team", "start", "w1"]);
    assert!(!ok && why.contains("w1 could not be started"), "{why}");
    assert!(member_shown(&scene, "w1").held.is_some());
    std::fs::rename(&away, &copy).unwrap();

    // The Chief accepts the task. The worker holds nothing now, and nothing is to be
    // started for it: the reason of a start that failed for that task is no longer shown.
    std::fs::write(&go, "").unwrap();
    scene.wait_task("T-1", TaskState::Finished);
    let now = member_shown(&scene, "w1");
    assert_eq!(now.held, None, "{now:?}");
    assert!(!scene.cf4(&["board"]).contains("held: "), "{}", scene.cf4(&["board"]));
}

#[test]
fn a_member_started_again_after_its_task_was_sent_back_is_told_the_task_and_the_note() {
    // The worker reported its task and its harness was then gone. The task is sent back.
    // The new session remembers nothing: a note that says what to change is not the task.
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null && cf4 task finish done && kill -9 $PPID",
            &format!("cf4 inbox > {}", scene.o("after.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(10, "the worker's harness to be gone", || !member_shown(&scene, "w1").running);

    scene.cf4(&["task", "rework", "T-1", "Make it louder."]);
    wait(20, "the worker to read the note", || !scene.out("after.txt").is_empty());
    let after = scene.out("after.txt");
    assert!(after.contains("You hold T-1: Say hi"), "{after}");
    assert!(after.contains("Write hi."), "{after}");
    assert_eq!(after.matches("Make it louder.").count(), 1, "{after}");
}

#[test]
fn a_harness_that_keeps_ending_before_it_reads_is_not_started_for_ever() {
    // It starts well and reports idle; told it has something to read, it runs a turn and is
    // gone, with nothing read. Each start may be a paid turn of a model.
    let scene = Scene::new(Door::TypedLine);
    scene.member("w1", "worker", &["kill -9 $PPID", "kill -9 $PPID", "kill -9 $PPID", "kill -9 $PPID"]);
    let starts = || std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap_or_default().lines().count();
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    wait(15, "the board to stop trying", || {
        member_shown(&scene, "w1").held.is_some_and(|why| why.contains("2 times in a row without reading"))
    });
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(starts(), 2);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));

    // The person does something about it: it is tried again.
    scene.cf4(&["say", "w1", "Try again."]);
    wait(15, "another try", || starts() >= 3);
}

#[test]
fn a_lead_whose_turn_ended_in_an_error_reads_the_reopened_feature_after_the_error_stands() {
    // Reproduces the Devin desktop run: after finishing T-1, the model ends its turn with an
    // empty response, so the harness emits `state=error` and stays there at its prompt until the
    // next message is sent. When the person sends T-1 back (whether after ERROR_STANDS or right
    // away), the lead must still be told of the reopened feature, read it, and finish it again;
    // and a Switch after a standing error must neither hang nor claim the turn was cut off.
    let scene = Scene::new(Door::TypedLine);
    let read_rework = scene.o("lead-rework.txt");
    let read_rework_fast = scene.o("lead-rework-fast.txt");
    let handover = scene.o("handover.txt");
    a_lead_with_steps(
        &scene,
        &[
            "cf4 inbox > /dev/null; cf4 task finish 'Wrote hello.txt'; touch \"$END_IN_ERROR\"",
            &format!("cf4 inbox > {read_rework}; cf4 task finish 'Fixed hello.txt'; touch \"$END_IN_ERROR\""),
            &format!("cf4 inbox > {read_rework_fast}; cf4 task finish 'Fixed again'; touch \"$END_IN_ERROR\""),
            &format!("cf4 inbox > {handover}"),
        ],
    );
    scene.cf4_as_chief(&["task", "new", "Add hello.txt", "--brief", "Write hi.", "--to", "lead1"]);
    scene.wait_task("T-1", TaskState::Finished);
    // Case 1: reopened after ERROR_STANDS has passed.
    std::thread::sleep(Duration::from_secs(3));
    scene.cf4(&["task", "rework", "T-1", "hello.txt holds hi!, must be hi."]);
    wait(15, "lead1 to read the reopened feature after standing error", || {
        scene.out("lead-rework.txt").contains("hello.txt holds hi!, must be hi.")
            && scene.task_state("T-1") == Some(TaskState::Finished)
    });
    // Case 2: reopened immediately while the new error is still within ERROR_STANDS.
    scene.cf4(&["task", "rework", "T-1", "Still needs a newline check."]);
    wait(15, "lead1 to read the second rework once ERROR_STANDS passes", || {
        scene.out("lead-rework-fast.txt").contains("Still needs a newline check.")
            && scene.task_state("T-1") == Some(TaskState::Finished)
    });
    // Case 3: Switch ("after its turn") while sitting in a standing error completes cleanly
    // and does not report the earlier turn as cut off.
    scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2", "--effort", "high"]);
    wait(15, "switched lead to read handover after standing error", || !scene.out("handover.txt").is_empty());
    let handover_text = scene.out("handover.txt");
    assert!(handover_text.contains("from scripted (m-1 · low) to you, other (m-2 · high)"), "{handover_text}");
    assert!(!handover_text.contains("cut off"), "standing error falsely marked as cut off: {handover_text}");
}
