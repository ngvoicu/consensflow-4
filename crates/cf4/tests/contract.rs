//! The contract every harness adapter is held to, run against a scripted stand-in: a real
//! host, real panes, real task copies and the real `cf4` command, with a small program in
//! place of the agent. No model is called.
//!
//! The stand-in reports its status the way all six harnesses do, and each time it is told it
//! has something to read it runs the next line of its steps file. It comes with both doors:
//! a typed line, and a file handed in without a key being typed.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_harness::{DeliveryDoor, Flag, Harness, LaunchFile, LaunchSpec, SeatLaunch, StatusSource};
use cf_host::{BoardConfig, HostClient, HostServer};
use cf_process::Program;
use cf_proto::{BoardReply, BoardView, HostRequest, HostResponse, TaskState};

const STANDIN: &str = r#"#!/bin/sh
# A scripted stand-in for a harness. $1 is its steps file: one command for each turn.
steps="$1"
turn_no=0
report() { printf '\033]7501;state=%s:app=standin\007' "$1"; }
turn() {
  turn_no=$((turn_no + 1))
  report working
  step=$(sed -n "${turn_no}p" "$steps")
  if [ -n "$step" ]; then sh -c "$step"; fi
  report done
}
stty -echo 2>/dev/null
echo started >> "$steps.starts"
if [ -n "$STANDIN_DIES" ]; then
  # A harness that ends as soon as it starts: not installed properly, or not signed in.
  echo 'standin: cannot start'
  exit 1
fi
if [ -n "$STANDIN_SILENT" ]; then
  # A startup screen that reports nothing, like a trust or update chooser.
  printf 'Do you trust this folder? [y/N] '
  sleep 600
  exit 0
fi
report idle
if [ -n "$STANDIN_DOOR" ]; then
  while :; do
    if [ -f "$STANDIN_DOOR" ]; then rm -f "$STANDIN_DOOR"; turn; fi
    sleep 0.05
  done
else
  while IFS= read -r line; do turn; done
fi
"#;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Door {
    TypedLine,
    File,
}

/// How the stand-in behaves when it is started.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Start {
    Normal,
    /// Shows a question and reports nothing.
    Silent,
    /// Ends at once.
    Dies,
}

struct Scripted {
    door: Door,
    start: Start,
}

impl Harness for Scripted {
    fn id(&self) -> &'static str {
        "scripted"
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, seat: &SeatLaunch<'_>) -> LaunchSpec {
        let program = seat.launch_dir.join("standin.sh");
        let door_file = seat.launch_dir.join("door.txt");
        let mut env = seat.agent_env.to_vec();
        match self.start {
            Start::Normal => {}
            Start::Silent => env.push(("STANDIN_SILENT".to_owned(), "1".to_owned())),
            Start::Dies => env.push(("STANDIN_DIES".to_owned(), "1".to_owned())),
        }
        let door = match self.door {
            Door::TypedLine => DeliveryDoor::TypedLine { enter_after_ms: 50 },
            Door::File => {
                env.push((
                    "STANDIN_DOOR".to_owned(),
                    door_file.to_string_lossy().into_owned(),
                ));
                DeliveryDoor::File { path: door_file }
            }
        };
        let mut args = vec![program.to_string_lossy().into_owned()];
        // The person's own arguments for the seat: here, the seat's steps file.
        args.extend(seat.args.iter().cloned());
        LaunchSpec {
            program: "/bin/sh".to_owned(),
            args,
            env,
            files: vec![LaunchFile {
                path: program,
                contents: STANDIN.to_owned(),
            }],
            door,
            status: StatusSource { settle_ms: 100 },
        }
    }
}

struct Host {
    socket: PathBuf,
    shutdown: tokio::sync::watch::Sender<bool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Host {
    fn start(root: &Path, harness: Scripted) -> Self {
        let env = Env::from_pairs([
            ("PATH", "/usr/bin:/bin:/usr/sbin:/sbin".into()),
            ("HOME", root.join("home").into_os_string()),
        ]);
        Self::start_with(root, Arc::new(harness), env)
    }

    fn start_with(root: &Path, harness: Arc<dyn Harness>, env: Env) -> Self {
        let socket = root.join("host.sock");
        let server = HostServer::new(&socket).with_board(BoardConfig {
            ledger_path: root.join("board.sqlite3"),
            copies_root: root.join("copies"),
            launches_root: root.join("launches"),
            cf4: PathBuf::from(env!("CARGO_BIN_EXE_cf4")),
            env,
            harnesses: vec![harness],
        });
        let shutdown = server.shutdown_handle();
        let thread = std::thread::spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    server.run().await.unwrap();
                });
        });
        wait(5, "the host's socket", || socket.exists());
        Self {
            socket,
            shutdown,
            thread: Some(thread),
        }
    }

    fn stop(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop();
    }
}

fn wait(secs: u64, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let done = Program::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args.iter().copied())
        .cwd(dir)
        .output()
        .unwrap();
    assert!(
        done.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8_lossy(&done.stdout).into_owned()
}

/// One project in a temporary folder, with a host running its board.
struct Scene {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
    /// Where the stand-ins leave what they saw, outside every copy.
    out: PathBuf,
    host: Host,
}

impl Scene {
    fn new(door: Door) -> Self {
        Self::with(Scripted {
            door,
            start: Start::Normal,
        })
    }

    fn with(harness: Scripted) -> Self {
        Self::on(|root| Host::start(root, harness))
    }

    fn on(host: impl FnOnce(&Path) -> Host) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let project = root.join("demo");
        let out = root.join("out");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        std::fs::write(project.join("README.md"), "demo\n").unwrap();
        git(&project, &["add", "README.md"]);
        git(&project, &["commit", "-q", "-m", "start"]);
        let host = host(&root);
        let scene = Self {
            _tmp: tmp,
            root,
            project,
            out,
            host,
        };
        scene.cf4(&["project", "add"]);
        scene
    }

    /// Runs the real `cf4` as the person, in the project's folder.
    fn cf4_raw(&self, args: &[&str]) -> (bool, String, String) {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(args.iter().copied())
            .cwd(&self.project)
            .env("CF4_SOCKET", &self.host.socket)
            .output()
            .unwrap();
        (
            done.success(),
            String::from_utf8_lossy(&done.stdout).into_owned(),
            String::from_utf8_lossy(&done.stderr).into_owned(),
        )
    }

    fn cf4(&self, args: &[&str]) -> String {
        let (ok, out, err) = self.cf4_raw(args);
        assert!(ok, "cf4 {args:?} failed: {err}");
        out
    }

    /// Adds a seat whose stand-in runs one of `steps` on each turn.
    fn seat(&self, name: &str, role: &str, steps: &[&str]) {
        let file = self.root.join(format!("{name}.steps"));
        std::fs::write(&file, steps.join("\n") + "\n").unwrap();
        self.cf4(&[
            "seat",
            "add",
            name,
            "--role",
            role,
            "--harness",
            "scripted",
            "--",
            &file.to_string_lossy(),
        ]);
    }

    fn board(&self) -> BoardView {
        let text = self.cf4(&["--json", "board"]);
        match serde_json::from_str::<BoardReply>(&text).unwrap() {
            BoardReply::Board { board } => board,
            other => panic!("{other:?}"),
        }
    }

    fn task_state(&self, id: &str) -> Option<TaskState> {
        self.board()
            .tasks
            .iter()
            .find(|task| task.id == id)
            .map(|task| task.state)
    }

    fn wait_task(&self, id: &str, state: TaskState) {
        self.wait_task_for(30, id, state);
    }

    fn wait_task_for(&self, secs: u64, id: &str, state: TaskState) {
        wait(secs, &format!("{id} to be {state:?}"), || {
            self.task_state(id) == Some(state)
        });
    }

    fn out(&self, name: &str) -> String {
        std::fs::read_to_string(self.out.join(name)).unwrap_or_default()
    }

    fn o(&self, name: &str) -> String {
        self.out.join(name).to_string_lossy().into_owned()
    }
}

/// The whole loop, with nobody at the command line after the first message: the person
/// writes to the Chief, the Chief writes a task and gives it to a worker, the worker does it
/// in its own copy and reports, the Chief accepts, and the work is merged.
fn a_chief_and_a_worker_finish_a_task(door: Door) {
    let scene = Scene::new(door);
    scene.seat(
        "chief",
        "chief",
        &[
            "cf4 inbox && cf4 task new 'Say hi' --brief 'Write hi into hello.txt.' --to w1",
            // Accepts the moment it is told, while the worker's turn is still ending.
            "cf4 inbox && cf4 task accept T-1",
        ],
    );
    let seen = scene.o("worker-inbox.txt");
    scene.seat(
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

    // The worker worked in its own copy, not in the project's folder.
    let copy = scene.root.join("copies").join("demo").join("T-1");
    assert_eq!(scene.out("worker-cwd.txt").trim(), copy.to_string_lossy());

    // The work is merged, and the project's folder holds nothing else that is new.
    assert_eq!(
        std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(),
        "hi\n"
    );
    assert!(git(&scene.project, &["log", "--oneline", "-1"]).contains("Merge cf4/T-1"));
    assert_eq!(git(&scene.project, &["status", "--porcelain"]), "");

    // Cleanup: the copy is gone, the worker's pane is gone, and nothing is left unread.
    wait(5, "the copy to be removed", || !copy.exists());
    let board = scene.board();
    let worker = board.seats.iter().find(|seat| seat.name == "w1").unwrap();
    assert!(worker.status.is_none(), "{worker:?}");
    for seat in &board.seats {
        assert_eq!(seat.unread, 0, "{seat:?}");
    }
    let task = &board.tasks[0];
    assert_eq!(task.result.as_deref(), Some("hello.txt says hi"));
    assert!(task.copy.is_none());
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
    scene.seat(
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
    assert_eq!(
        scene.board().tasks[0].result.as_deref(),
        Some("finished through MCP")
    );

    // With no Chief, the result is the person's to read.
    let mine = scene.cf4(&["inbox"]);
    assert!(mine.contains("T-1 is done: finished through MCP"), "{mine}");
}

#[test]
fn a_question_goes_up_its_answer_comes_back_and_the_person_accepts() {
    let scene = Scene::new(Door::File);
    scene.seat(
        "chief",
        "chief",
        &[
            &format!("cf4 inbox > {} && cf4 answer m-2 'Use hi.'", scene.o("question.txt")),
            "cf4 inbox > /dev/null",
        ],
    );
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null && cf4 ask 'Which greeting?'",
            &format!(
                "cf4 inbox > {} && echo hi > hello.txt && cf4 task finish 'used hi'",
                scene.o("answer.txt")
            ),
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

    // What the task changed, and only that: nothing else was put into the copy.
    let diff = scene.cf4(&["task", "diff", "T-1"]);
    assert!(diff.starts_with("T-1 changed 1 file(s):"), "{diff}");
    assert!(diff.contains("hello.txt"), "{diff}");

    let merged = scene.cf4(&["task", "accept", "T-1"]);
    assert!(merged.contains("T-1 is merged into the project"), "{merged}");
    assert!(merged.contains("Its copy is removed."), "{merged}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
    assert!(scene.project.join("hello.txt").exists());
}

#[test]
fn a_draft_in_the_terminal_holds_the_boards_line_until_it_is_sent() {
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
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
        let seat = board.seats.into_iter().find(|seat| seat.name == "w1").unwrap();
        (seat.pane_id.clone(), seat)
    };
    wait(15, "the seat to be idle with nothing left to read", || {
        scene.out.join("nudge-read").exists()
            && pane().1.status.is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    let (pane_id, _) = pane();
    let pane_id = pane_id.unwrap();

    // The person types half a message into the worker's terminal, and does not send it.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let typed = |text: &[u8]| {
        use base64::Engine as _;
        let request = HostRequest::PaneInput {
            pane_id: pane_id.clone(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(text),
        };
        runtime.block_on(async {
            let (client, _) = HostClient::connect(&scene.host.socket, "the person's window")
                .await
                .unwrap();
            assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
        });
    };
    typed(b"my half typed message");

    // A message for the seat is held, and the board says why.
    scene.cf4(&["say", "w1", "One more thing."]);
    wait(10, "the message to be held", || {
        pane().1.held.as_deref() == Some("you have unsent text in its terminal")
    });
    std::thread::sleep(Duration::from_millis(1200));
    assert!(!scene.out.join("draft-was-sent").exists());
    assert!(!scene.out.join("after-draft.txt").exists());
    let shown = scene.cf4(&["board"]);
    assert!(shown.contains("held: you have unsent text in its terminal"), "{shown}");

    // The person sends the draft. Only then is the seat told, and it reads what was held.
    typed(b"\r");
    wait(15, "the held message to be read", || {
        scene.out("after-draft.txt").contains("One more thing.")
    });
    assert!(scene.out.join("draft-was-sent").exists());
}

#[test]
fn a_harness_that_never_reports_idle_is_never_typed_into_and_the_task_survives_a_new_host() {
    let mut scene = Scene::with(Scripted {
        door: Door::TypedLine,
        start: Start::Silent,
    });
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'after the restart'"],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);

    // The pane is up and shows a question; it has reported nothing, so nothing is typed.
    wait(10, "the seat to be shown as held", || {
        scene.board().seats[0].held.as_deref() == Some("its harness has not reported idle yet")
    });
    let seat = scene.board().seats.remove(0);
    assert!(seat.running && seat.status.is_none(), "{seat:?}");
    // The person is pointed at the terminal, and can read the question there.
    assert!(scene.cf4(&["board"]).contains("reports nothing; see: cf4 screen w1"));
    assert!(scene.cf4(&["screen", "w1"]).contains("Do you trust this folder?"));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
    assert_eq!(scene.board().seats[0].unread, 1);

    // The host goes away and a new one comes up on the same store, with a harness that
    // starts properly. The task is still there, still unread, and is delivered.
    scene.host.stop();
    scene.host = Host::start(
        &scene.root,
        Scripted {
            door: Door::TypedLine,
            start: Start::Normal,
        },
    );
    scene.wait_task("T-1", TaskState::Done);
    assert_eq!(scene.board().tasks[0].result.as_deref(), Some("after the restart"));
}

#[test]
fn a_task_that_conflicts_with_the_project_is_not_merged_and_changes_nothing() {
    let scene = Scene::new(Door::File);
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null && echo from-the-worker > shared.txt && cf4 task finish 'wrote shared.txt'"],
    );
    scene.cf4(&["task", "new", "Write shared.txt", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // Meanwhile the project got its own shared.txt.
    std::fs::write(scene.project.join("shared.txt"), "from-the-project\n").unwrap();
    git(&scene.project, &["add", "shared.txt"]);
    git(&scene.project, &["commit", "-q", "-m", "the project's own shared.txt"]);
    let head = git(&scene.project, &["rev-parse", "HEAD"]);

    let refused = scene.cf4(&["task", "accept", "T-1"]);
    assert!(refused.contains("T-1 was not merged: it conflicts with the project in shared.txt"), "{refused}");
    assert_eq!(git(&scene.project, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&scene.project, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(scene.project.join("shared.txt")).unwrap(),
        "from-the-project\n"
    );
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Done));

    // A task that is not on the board is refused by name.
    let (ok, _, why) = scene.cf4_raw(&["task", "accept", "T-9"]);
    assert!(!ok);
    assert!(why.contains("T-9 is not on this board"), "{why}");
}

/// The same loop on the real Pi adapter: one worker, the person as the lead. It runs real
/// turns on the owner's own Pi login, so it is run by name only:
///
/// ```sh
/// cargo test -p cf4 --test contract -- --ignored --nocapture live_pi
/// ```
///
/// `CF4_LIVE_PI_MODEL` names the model (default `openai/gpt-5.6-luna`). The seat is started
/// with Pi's own `--no-session`, so no session is saved.
#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_pi_a_worker_takes_a_task_through_pis_own_door_and_it_is_merged() {
    let env = Env::from_process();
    let model = env
        .text("CF4_LIVE_PI_MODEL")
        .unwrap_or("openai/gpt-5.6-luna")
        .to_owned();
    let scene = Scene::on(|root| Host::start_with(root, Arc::new(cf_harness::Pi), env));
    scene.cf4(&[
        "seat", "add", "w1", "--harness", "pi", "--model", &model, "--", "--no-session",
        "--thinking", "low",
    ]);
    scene.cf4(&[
        "task",
        "new",
        "Say hi",
        "--brief",
        "Create a file named hello.txt that contains the single word hi. Then finish the task.",
        "--to",
        "w1",
    ]);
    scene.wait_task_for(180, "T-1", TaskState::Done);
    // Its turn ends a moment after it reports.
    wait(60, "the worker's turn to end", || {
        scene.board().seats[0]
            .status
            .as_ref()
            .is_some_and(|status| status.state != cf_proto::ProgramState::Working)
    });
    let diff = scene.cf4(&["task", "diff", "T-1"]);
    assert!(diff.contains("hello.txt"), "{diff}");
    let merged = scene.cf4(&["task", "accept", "T-1"]);
    assert!(merged.contains("T-1 is merged into the project"), "{merged}");
    let written = std::fs::read_to_string(scene.project.join("hello.txt")).unwrap();
    assert_eq!(written.trim(), "hi");
    assert!(!scene.board().seats[0].running);
}

#[test]
fn looking_at_the_board_changes_nothing_and_announces_nothing() {
    let scene = Scene::new(Door::File);
    scene.seat("w1", "worker", &[]);
    scene.cf4(&["task", "new", "Not given to anybody yet"]);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let announced = runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "a window")
            .await
            .unwrap();
        let mut events = client.subscribe();
        // Whatever the setting-up above announced has been sent by now.
        tokio::time::sleep(Duration::from_millis(600)).await;
        while events.try_recv().is_ok() {}
        for call in [
            cf_proto::BoardCall::Show,
            cf_proto::BoardCall::TaskShow {
                task_id: "T-1".to_owned(),
            },
            cf_proto::BoardCall::ProjectList,
        ] {
            let request = HostRequest::Board {
                seat: None,
                project: Some(scene.project.to_string_lossy().into_owned()),
                call,
            };
            assert!(matches!(
                client.request(request).await.unwrap(),
                HostResponse::Board { .. }
            ));
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
        let mut announced = 0;
        while events.try_recv().is_ok() {
            announced += 1;
        }
        announced
    });
    // A window that shows the board again each time it is told of a change would otherwise
    // never stop asking.
    assert_eq!(announced, 0);
}

#[test]
fn a_harness_that_ends_at_start_is_tried_twice_and_again_only_when_the_person_acts() {
    let scene = Scene::with(Scripted {
        door: Door::TypedLine,
        start: Start::Dies,
    });
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null"]);
    let starts = || {
        std::fs::read_to_string(scene.root.join("w1.steps.starts"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    wait(15, "the board to stop trying", || {
        scene.board().seats[0].held.as_deref()
            == Some("its harness ended at start 2 times in a row")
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

    // The person does something about it and writes to the seat: it is tried again, twice.
    scene.cf4(&["say", "w1", "Try again."]);
    wait(15, "the second round of tries", || starts() == 4);
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(starts(), 4);
}
