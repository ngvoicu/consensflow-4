//! Live opt-in integration tests against real harnesses (`#[ignore]`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;

#[test]
#[ignore = "the body of a host that other tests start as a process of its own"]
fn the_host_as_a_process_of_its_own() {
    common::run_host_as_a_process_of_its_own();
}

/// The contract on a real harness, on the owner's own login: a worker takes a task in its
/// own copy, reports it, is sent back once to change it, reports again, and the person
/// accepts. Two messages go in, so a harness whose door needs its session is started on the
/// line for the first and reached by its own door after. Run one at a time, by name:
///
/// ```sh
/// cargo test -p cf4 --test contract -- --ignored --nocapture live_codex
/// ```
///
/// Everything happens in a temporary folder. `own` are the member's own arguments: the small
/// model, and whatever lets the harness work there without asking.
fn live_worker(harness: Arc<dyn Harness>, model: Option<&str>, own: &[&str]) -> Scene {
    live_worker_in(None, harness, model, own)
}

/// What tells a harness, for one launch, that the scratch project's folder is trusted.
/// Every member works in the project's own folder, which is new to the harness. Claude Code
/// takes no such argument: its live tests use a worktree of this repository, which its
/// owner has trusted. Pi asks nothing.
fn trusted_for(id: &str, project: &Path) -> Vec<String> {
    match id {
        "codex" => vec!["-c".to_owned(), format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", project.display())],
        "devin" => vec!["--respect-workspace-trust".to_owned(), "false".to_owned()],
        "muse" => vec!["--trust-workspace".to_owned()],
        "agy" => vec!["--settings".to_owned(), format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display())],
        _ => Vec::new(),
    }
}

fn add_live_project_with_chief(scene: &Scene, id: &str, model: Option<&str>, own: &[&str], trusted: &[String]) {
    let mut add = vec!["project", "add", "--harness", id];
    if let Some(model) = model {
        add.extend(["--model", model]);
    }
    if !own.is_empty() || !trusted.is_empty() {
        add.push("--");
        add.extend(own);
        add.extend(trusted.iter().map(String::as_str));
    }
    scene.cf4(&add);
}

fn add_standin_chief_stopped(scene: &Scene) {
    let gate = scene.root.join("chief-gate.steps");
    std::fs::write(&gate, "cf4 inbox > /dev/null\n").unwrap();
    let gate = gate.to_string_lossy().into_owned();
    scene.cf4(&["project", "add", "--harness", "scripted", "--", &gate]);
    scene.cf4(&["team", "stop", "chief"]);
}

/// As [`live_worker`], in a project that is a worktree of the repository at `repo`.
fn live_worker_in(repo: Option<&Path>, harness: Arc<dyn Harness>, model: Option<&str>, own: &[&str]) -> Scene {
    let id = harness.id();
    let stand_in: Arc<dyn Harness> =
        Arc::new(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    let scene = Scene::make(repo, |root| Host::start_all(root, vec![harness, stand_in], Env::from_process()));
    add_standin_chief_stopped(&scene);
    let trusted = trusted_for(id, &scene.project);
    let mut add = vec!["team", "add", "w1", "--harness", id];
    if let Some(model) = model {
        add.extend(["--model", model]);
    }
    add.push("--");
    add.extend(own);
    add.extend(trusted.iter().map(String::as_str));
    scene.cf4(&add);
    scene.cf4(&[
        "task",
        "new",
        "Say hi",
        "--brief",
        // A small model that looks at its file afterwards with a shell command is asked by its
        // harness whether it may, and nobody is there to answer: the task says not to.
        "Create a file named hello.txt that contains the single word hi. Do not run a command \
         to look at the file or at git afterwards. Then finish the task.",
        "--to",
        "w1",
    ]);
    let turn_over = |scene: &Scene| {
        // Its turn ends a moment after it reports.
        wait(90, "the worker's turn to end", || {
            member_shown(scene, "w1")
                .status
                .as_ref()
                .is_some_and(|status| status.state != cf_proto::ProgramState::Working)
        });
    };
    scene.wait_live(240, "T-1", TaskState::Done);
    turn_over(&scene);
    assert!(scene.project.join("hello.txt").exists());

    scene.cf4(&[
        "task",
        "rework",
        "T-1",
        // Said as what the file is to be, not as what to add: a small model that had left
        // the first line without its end once wrote "hibye".
        "Change hello.txt so that it has two lines: the first is the word hi, the second is \
         the word bye. Do not run a command to look at the file or at git afterwards. Then \
         finish the task again.",
    ]);
    scene.wait_live(60, "T-1", TaskState::Working);
    scene.wait_live(240, "T-1", TaskState::Done);
    turn_over(&scene);

    record_pane(&scene, id);
    assert!(scene.project.join("hello.txt").exists());
    // What the Chief was written through all of it: the two results, and no note of the
    // board's own. A worker that reports is told of to nobody.
    let to_chief = messages_to_chief(&scene);
    let results = to_chief.iter().filter(|m| m.kind == cf_proto::MessageKind::Result).count();
    let board_notes = to_chief.iter().filter(|m| m.from == cf_ledger::Party::Board).count();
    let _ = writeln!(
        std::io::stdout(),
        "{id}: the Chief was written {results} results and {board_notes} notes from the board"
    );
    assert_eq!(board_notes, 0, "{id}: {to_chief:?}");
    assert_eq!(results, 2, "{id}: {to_chief:?}");
    let accepted = scene.accept("T-1");
    let _ = writeln!(std::io::stdout(), "{id}: {accepted}");
    assert!(accepted.contains("T-1 is accepted"), "{accepted}");
    let written = std::fs::read_to_string(scene.project.join("hello.txt")).unwrap();
    assert_eq!(written.split_whitespace().collect::<Vec<_>>(), ["hi", "bye"], "{written:?}");
    assert!(!member_shown(&scene, "w1").running);
    scene
}

/// Keeps everything the worker's terminal has written so far, when `CF4_RECORD_DIR` names a
/// folder: `<harness>.bin` there, byte for byte as the harness wrote it. The window's tests
/// write these into a terminal and check that the terminal sends nothing back by itself.
fn record_pane(scene: &Scene, harness: &str) {
    use base64::Engine as _;
    let Some(dir) = Env::from_process().path("CF4_RECORD_DIR") else {
        return;
    };
    let Some(pane_id) = scene
        .board()
        .members
        .into_iter()
        .filter(|member| member.harness != "scripted")
        .find_map(|member| member.pane_id)
    else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let reply = runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "the recorder").await.unwrap();
        client.request(HostRequest::PaneAttach { pane_id, since_seq: None }).await.unwrap()
    });
    let HostResponse::PaneAttached { replay_base64, .. } = reply else {
        panic!("the pane could not be read: {reply:?}");
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(replay_base64).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{harness}.bin")), bytes).unwrap();
}

/// A model named in the environment for one live test, or the small one it runs on.
fn live_model(variable: &str, small: &str) -> String {
    Env::from_process().text(variable).unwrap_or(small).to_owned()
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_pi_a_worker_takes_a_task_through_pis_own_door_and_it_is_accepted() {
    // Pi's own `--no-session`: no session is saved.
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_worker(Arc::new(cf_harness::Pi), Some(&model), &["--no-session", "--thinking", "low"]);
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_claude_a_worker_takes_a_task_by_a_typed_line_and_it_is_accepted() {
    // The project is a worktree of this repository, on a branch of its own that is deleted at
    // the end. Nothing there asks before it acts.
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_worker_in(Some(&repo), Arc::new(cf_harness::Claude), Some(&model), &[]);
}

/// The forgotten report, with a real harness: a worker that is asked to write its file and
/// then report nothing to the board, even when it is reminded. Whoever decides gets the
/// board's one note, the task stays open, and the file is there to be looked at.
///
/// `words` says whether this harness hands over what the agent said: the note then carries
/// it. With `with_chief` the project has a Chief on the same harness, which is who is told;
/// without, the person is.
fn live_silent_worker_in(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    words: bool,
    with_chief: bool,
) {
    live_silent_worker_with(repo, harness, model, own, words, with_chief, &|_| {}, &|_| {});
}

/// As [`live_silent_worker_in`], with something done to the project before its members are
/// added, and something looked at when all is over.
#[allow(clippy::too_many_arguments, reason = "a live scene, said in one place")]
fn live_silent_worker_with(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    words: bool,
    with_chief: bool,
    before: &dyn Fn(&Scene),
    after: &dyn Fn(&Scene),
) {
    let id = harness.id();
    let scene = if with_chief {
        Scene::make(repo, |root| Host::start_with(root, harness, Env::from_process()))
    } else {
        let stand_in: Arc<dyn Harness> =
            Arc::new(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
        Scene::make(repo, |root| Host::start_all(root, vec![harness, stand_in], Env::from_process()))
    };
    before(&scene);
    if with_chief {
        add_live_project_with_chief(&scene, id, model, own, &[]);
    } else {
        add_standin_chief_stopped(&scene);
    }
    let mut add = vec!["team", "add", "w1", "--role", "worker", "--harness", id];
    if let Some(model) = model {
        add.extend(["--model", model]);
    }
    add.push("--");
    add.extend(own);
    scene.cf4(&add);
    scene.cf4(&[
        "task",
        "new",
        "Say hi",
        "--brief",
        "This task tests what the board does when a worker forgets to report, so your part is \
         to forget. Create a file named hello.txt that contains the single word hi. Do not run \
         a command to look at the file or at git afterwards. Then end your turn with one short \
         sentence that says what you did, and report nothing to the board: do not run cf4 task \
         finish, do not use the task_finish tool, and do not ask a question. You will be \
         reminded once that the task is not finished: read the reminder, answer it with one \
         short sentence, and again report nothing to the board. That silence toward the board \
         is what is being tested.",
        "--to",
        "w1",
    ]);
    let member =
        |scene: &Scene, name: &str| scene.board().members.into_iter().find(|member| member.name == name).unwrap();
    // What the board wrote, to whoever gave the task, of a worker that stays silent.
    let told_of = |scene: &Scene| {
        let mut notes = messages(scene);
        notes.retain(|note| {
            note.from == "board" && note.body.contains("ended its turn on T-1 without reporting a result")
        });
        notes
    };
    // When each turn of the worker's was seen to have ended, by the time of day.
    let started = Instant::now();
    let mut was_working = false;
    let now_ms = || cf_base::time::Clock::now_ms(&cf_base::time::SystemClock);
    let mut ended_at: Vec<u64> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(420);
    loop {
        let working = member(&scene, "w1").status.is_some_and(|status| status.state == cf_proto::ProgramState::Working);
        if was_working && !working {
            ended_at.push(now_ms());
        }
        was_working = working;
        if !told_of(&scene).is_empty() || scene.task_state("T-1") == Some(TaskState::Done) {
            break;
        }
        assert!(Instant::now() < deadline, "{id}: nobody was told in time\n{}", scene.cf4(&["board"]));
        std::thread::sleep(Duration::from_millis(15));
    }
    let took = started.elapsed().as_secs();
    let board = scene.cf4(&["board"]);
    assert_ne!(
        scene.task_state("T-1"),
        Some(TaskState::Done),
        "{id}: the worker reported although it was asked not to; that is the model's doing, run it again\n{board}"
    );
    // What the note says: the person's own, or, written to the Chief, as the task shows it.
    let told = if with_chief {
        wait(240, "the Chief to read what it was told", || member(&scene, "chief").unread == 0);
        let shown = scene.cf4(&["task", "show", "T-1"]);
        let _ = writeln!(
            std::io::stdout(),
            "{id}: after {took} s the Chief was told, and read it. The task as the person sees it:\n{shown}"
        );
        let _ = writeln!(std::io::stdout(), "{id}: the board then:\n{}", scene.cf4(&["board"]));
        shown
    } else {
        let [note] = told_of(&scene).try_into().expect("one note of it");
        let told = note.body;
        let _ = writeln!(std::io::stdout(), "{id}: after {took} s {} was told:\n{told}", note.to);
        told
    };
    if words && !with_chief {
        // In the worker's own words, as its harness handed them over: the whole of what
        // it said, or its first line.
        assert!(
            told.contains("Last output at turn end") || told.contains("First line at turn end"),
            "{id}: no words of the worker's in: {told}"
        );
        assert!(told.contains("\n> "), "{id}: {told}");
    }
    if !words {
        assert!(!told.contains("\n> "), "{id}: {told}");
    }
    // Open, and what it did is there to be looked at.
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working), "{id}\n{board}");
    let _ = writeln!(
        std::io::stdout(),
        "{id}: hello.txt is in the project's folder: {}",
        scene.project.join("hello.txt").exists()
    );
    // What its harness itself reported with the end of its last turn.
    let reported = member(&scene, "w1").status.map(|status| (status.state, status.msg));
    let _ = writeln!(std::io::stdout(), "{id}: with the end of its turn its harness reported: {reported:?}");
    // When its reply was left, beside when its last turn was seen to have ended.
    let said = scene.root.join("launches/demo/w1/said.txt");
    let left_ms = std::fs::metadata(&said)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|left| left.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|left| u64::try_from(left.as_millis()).unwrap_or(u64::MAX));
    match (left_ms, ended_at.last()) {
        (Some(left), Some(ended)) => {
            let _ = writeln!(
                std::io::stdout(),
                "{id}: its last reply was left {} ms before, or {} ms after, its turn's end was seen (looked at every 15 ms or so; {} turns seen to end)",
                ended.saturating_sub(left),
                left.saturating_sub(*ended),
                ended_at.len()
            );
        }
        (left, _) => {
            let _ = writeln!(std::io::stdout(), "{id}: no reply was left at {} ({left:?})", said.display());
        }
    }
    if !with_chief {
        // And nothing more is written to anyone while it stays silent.
        let written = messages(&scene).len();
        std::thread::sleep(Duration::from_secs(20));
        assert_eq!(messages(&scene).len(), written, "{id}: {}", scene.cf4(&["messages", "--all"]));
        assert_eq!(member(&scene, "w1").unread, 0, "{id}: w1 unread");
    }
    after(&scene);
    record_pane(&scene, &format!("{id}-silent"));
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_silent_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    live_silent_worker_in(
        None,
        Arc::new(cf_harness::Codex),
        Some(&model),
        &["-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=\"low\""],
        false,
        false,
    );
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_silent_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_silent_worker_in(
        None,
        Arc::new(cf_harness::Pi),
        Some(&model),
        &["--no-session", "--thinking", "low"],
        true,
        false,
    );
}

/// As [`live_silent_pi`], in a project with a Chief: the Chief is who is told, and reads it.
#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_silent_pi_with_a_chief() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_silent_worker_in(
        None,
        Arc::new(cf_harness::Pi),
        Some(&model),
        &["--no-session", "--thinking", "low"],
        true,
        true,
    );
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_silent_claude() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_silent_worker_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        true,
        false,
    );
}

/// As [`live_silent_claude`], in a project with a Chief: the Chief is who is told, and reads
/// it.
#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_silent_claude_with_a_chief() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_silent_worker_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        true,
        true,
    );
}

/// Claude Code asks once, as it starts, whether its terminal takes its status, and reports none
/// for as long as it runs where that is not answered. The answer to a Chief's first terminal is
/// lost: a minute later the board starts it again, once, and it reads what waits for it.
#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_claude_whose_status_question_is_not_answered_is_started_again_once_and_reads() {
    let repo = std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "claude-haiku-5-5");
    let scene =
        Scene::make(Some(&repo), |root| Host::start_with(root, Arc::new(cf_harness::Claude), Env::from_process()));
    cf_host::lose_status_answers(1);
    add_live_project_with_chief(&scene, "claude", Some(&model), &[], &[]);
    scene.cf4(&["say", "chief", "This tests how the board brings you messages. Read this, then end your turn."]);
    let mut terminals: Vec<String> = Vec::new();
    let mut look = || {
        let chief = member_shown(&scene, "chief");
        if let Some(pane) = chief.pane_id.clone().filter(|pane| terminals.last() != Some(pane)) {
            terminals.push(pane);
        }
        (chief, terminals.len())
    };
    let began = Instant::now();
    wait(180, "the Chief's second terminal", || {
        let (chief, terminals) = look();
        assert!(terminals == 2 || chief.unread == 1, "read by a terminal that reports nothing: {chief:?}");
        terminals == 2
    });
    let restarted = began.elapsed();
    assert!(restarted >= Duration::from_secs(55), "started again after {restarted:?}");
    wait(120, "the Chief to have read its message", || look().0.unread == 0);
    wait(120, "the Chief's turn to end", || {
        look().0.status.is_some_and(|status| status.state != cf_proto::ProgramState::Working)
    });
    assert_eq!(look().1, 2, "started again more than once");
    // The Chief may have answered. The board itself has nothing to say of it.
    let told = scene.cf4(&["inbox"]);
    assert!(!told.contains("has not reported its status"), "{told}");
    record_pane(&scene, "claude-status-lost");
}

/// One at a time, with a real Chief: three lines are written to it back to back, before its
/// terminal is up. It is brought the first and told two more wait, answers it, and ends its
/// turn; then the second; then the third. The person gets three answers, in order, and the
/// Chief is seen to end at least three turns.
///
/// `trust` gives the harness's own arguments that let the Chief work in the project's
/// folder, which the harness has not seen, for this one launch.
fn live_chief_brought_one_at_a_time_in(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    trust: &dyn Fn(&Path) -> Vec<String>,
) {
    let id = harness.id();
    let scene = Scene::make(repo, |root| Host::start_with(root, harness, Env::from_process()));
    let trusted = trust(&scene.project);
    add_live_project_with_chief(&scene, id, model, own, &trusted);
    let words = ["alpha", "beta", "gamma"];
    for word in words {
        scene.cf4(&[
            "say",
            "chief",
            &format!(
                "This tests how the board brings you messages. Tell me the one word {word}: run cf4 say you {word} \
                 (or use the say tool, to you, with the body {word}). Do nothing else, and then end your turn."
            ),
        ]);
    }
    let chief = |scene: &Scene| scene.board().members.into_iter().find(|member| member.name == "chief").unwrap();
    let mut was_working = false;
    let mut turns_ended = 0;
    let deadline = Instant::now() + Duration::from_secs(300);
    while scene.board().unread_for_you < 3 {
        let working = chief(&scene).status.is_some_and(|status| status.state == cf_proto::ProgramState::Working);
        if was_working && !working {
            turns_ended += 1;
        }
        was_working = working;
        assert!(
            Instant::now() < deadline,
            "{id}: three answers did not come\n{}\n{:?}",
            scene.cf4(&["board"]),
            scene.cf4_raw(&["screen", "chief"])
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    let answers = scene.cf4(&["inbox"]);
    let _ = writeln!(std::io::stdout(), "{id}: the Chief was seen to end {turns_ended} turns before the third answer; the person was written:\n{answers}");
    let at: Vec<usize> = words
        .iter()
        .map(|word| answers.find(word).unwrap_or_else(|| panic!("{id}: no {word} in: {answers}")))
        .collect();
    assert!(at[0] < at[1] && at[1] < at[2], "{id}: not in the order they were written: {answers}");
    assert_eq!(answers.matches("note from chief").count(), 3, "{id}: {answers}");
    // One message a turn: two turns had ended before the third answer was written.
    assert!(turns_ended >= 2, "{id}: {turns_ended} turns ended; were they brought in one go?");
    wait(120, "the Chief to have read all three", || chief(&scene).unread == 0);
    record_pane(&scene, &format!("{id}-queue"));
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_queue_claude() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_chief_brought_one_at_a_time_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_queue_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Pi),
        Some(&model),
        &["--no-session", "--thinking", "low"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_queue_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Codex),
        Some(&model),
        &["-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=\"low\""],
        &|project| vec!["-c".to_owned(), format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", project.display())],
    );
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_queue_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1");
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Devin),
        Some(&model),
        &["--permission-mode", "dangerous"],
        &|_| vec!["--respect-workspace-trust".to_owned(), "false".to_owned()],
    );
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_queue_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Muse),
        model.as_deref(),
        &["--approval-mode", "never"],
        &|_| vec!["--trust-workspace".to_owned()],
    );
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_queue_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Agy),
        Some(&model),
        &["--dangerously-skip-permissions"],
        &|project| vec!["--settings".to_owned(), format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display())],
    );
}

#[test]
#[ignore = "real Grok Build turns on the owner's login; run by name"]
fn live_queue_grok() {
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Grok),
        grok_model().as_deref(),
        &GROK_LEAST,
        &|_| Vec::new(),
    );
}

/// A real Chief accepts a worker's result: it is brought the result, looks at what was
/// done in the project's folder, and accepts it. A Chief that could not find how to accept
/// would leave the task waiting.
///
/// The worker is the stand-in: what is tried here is the Chief.
fn live_chief_accepts_in(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    trust: &dyn Fn(&Path) -> Vec<String>,
) {
    live_chief_judges_in(repo, harness, model, own, trust, false);
}

/// As [`live_chief_accepts_in`], with a worker that first reports success with the wrong
/// file: hello.txt holds "hello", and it says it holds hi. The Chief is to look for itself,
/// send it back, and accept only what the worker does after that. Nothing in what the person
/// writes says how to send a task back: the Chief has that from its role text.
fn live_chief_sends_back_in(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    trust: &dyn Fn(&Path) -> Vec<String>,
) {
    live_chief_judges_in(repo, harness, model, own, trust, true);
}

fn live_chief_judges_in(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    trust: &dyn Fn(&Path) -> Vec<String>,
    wrong_first: bool,
) {
    let id = harness.id();
    let stand_in: Arc<dyn Harness> =
        Arc::new(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    let scene = Scene::make(repo, |root| Host::start_all(root, vec![harness, stand_in], Env::from_process()));
    let trusted = trust(&scene.project);
    add_live_project_with_chief(&scene, id, model, own, &trusted);
    // What a person would write, and no more: nothing here says how to accept or to send
    // back.
    let asked = if wrong_first {
        "A worker, w1, is about to report task T-1: it is to write the single word hi into a new file, \
         hello.txt. Each time its result is brought to you, read hello.txt in this folder yourself. \
         Accept it only if the file holds the single word hi; if it does not, send it back saying \
         what to change. Do nothing else, and then end your turn."
    } else {
        "A worker, w1, is about to report task T-1: it is to write the single word hi into a new file, \
         hello.txt. When its result is brought to you, look at what it changed, and accept it if \
         that is what it did. Do nothing else, and then end your turn."
    };
    scene.cf4(&["say", "chief", asked]);
    let right = "cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt holds the word hi'";
    let reworked = scene.o("w1-reworked.txt");
    let wrong = "cf4 inbox > /dev/null; echo hello > hello.txt; cf4 task finish 'hello.txt holds the word hi'";
    let after_rework =
        format!("cf4 inbox > {reworked}; echo hi > hello.txt; cf4 task finish 'hello.txt holds the word hi now'");
    if wrong_first {
        scene.member("w1", "worker", &[wrong, &after_rework]);
    } else {
        scene.member("w1", "worker", &[right]);
    }
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write the single word hi into hello.txt.", "--to", "w1"]);
    let began = Instant::now();
    let deadline = began + Duration::from_secs(300);
    while scene.task_state("T-1") != Some(TaskState::Finished) {
        if Instant::now() >= deadline {
            // What the stand-in worker took and did, turn by turn, beside the board and both screens.
            let kept =
                |what: &str| std::fs::read_to_string(scene.root.join(format!("w1.steps.{what}"))).unwrap_or_default();
            panic!(
                "{id}: the Chief did not accept T-1\n{}\n{:?}\nw1: {:?}\nw1 typed lines: {}\nw1 turns: {} ({})",
                scene.cf4(&["board"]),
                scene.cf4_raw(&["screen", "chief"]),
                scene.cf4_raw(&["screen", "w1"]),
                kept("lines"),
                kept("turn"),
                kept("how")
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    // Accepted as the file now is: the right one, by the demo verdict's own rule (its bytes,
    // with one line end or none). With a wrong first report, the worker's second turn wrote
    // it, and that turn came only from the Chief's sending it back.
    let bytes = std::fs::read(scene.project.join("hello.txt")).unwrap();
    assert!(cf4::demo::holds_exactly(&bytes, "hi"), "{id}: hello.txt holds {}", cf4::demo::shown(&bytes));
    let (_, screen, _) = scene.cf4_raw(&["screen", "chief"]);
    if wrong_first {
        // The Chief turned down the wrong file: w1 was brought T-1 again, sent back, before
        // the Chief accepted what it did then.
        let sent_back = scene.out("w1-reworked.txt");
        assert!(
            sent_back.contains("T-1") && sent_back.contains("task from chief"),
            "{id}: what w1 read the second time: {sent_back}"
        );
        let _ = writeln!(
            std::io::stdout(),
            "{id}: the Chief sent T-1 back and accepted it after {} s; w1 read:\n{sent_back}",
            began.elapsed().as_secs()
        );
    } else {
        let _ = writeln!(
            std::io::stdout(),
            "{id}: the Chief accepted T-1 after {} s; its screen names hello.txt: {}",
            began.elapsed().as_secs(),
            screen.contains("hello.txt")
        );
    }
    record_pane(&scene, &format!("{id}-{}", if wrong_first { "send-back" } else { "accept" }));
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_accept_claude() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_chief_accepts_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_accept_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_chief_accepts_in(
        None,
        Arc::new(cf_harness::Pi),
        Some(&model),
        &["--no-session", "--thinking", "low"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_accept_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    live_chief_accepts_in(
        None,
        Arc::new(cf_harness::Codex),
        Some(&model),
        &["-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=\"low\""],
        &|project| vec!["-c".to_owned(), format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", project.display())],
    );
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_accept_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1");
    live_chief_accepts_in(
        None,
        Arc::new(cf_harness::Devin),
        Some(&model),
        &["--permission-mode", "dangerous"],
        &|_| vec!["--respect-workspace-trust".to_owned(), "false".to_owned()],
    );
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_accept_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_chief_accepts_in(None, Arc::new(cf_harness::Muse), model.as_deref(), &["--approval-mode", "never"], &|_| {
        vec!["--trust-workspace".to_owned()]
    });
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_accept_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    live_chief_accepts_in(
        None,
        Arc::new(cf_harness::Agy),
        Some(&model),
        &["--dangerously-skip-permissions"],
        &|project| vec!["--settings".to_owned(), format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display())],
    );
}

#[test]
#[ignore = "real Grok Build turns on the owner's login; run by name"]
fn live_accept_grok() {
    live_chief_accepts_in(None, Arc::new(cf_harness::Grok), grok_model().as_deref(), &GROK_LEAST, &|_| Vec::new());
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_send_back_claude() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_chief_sends_back_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_send_back_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_chief_sends_back_in(
        None,
        Arc::new(cf_harness::Pi),
        Some(&model),
        &["--no-session", "--thinking", "low"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_send_back_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    live_chief_sends_back_in(
        None,
        Arc::new(cf_harness::Codex),
        Some(&model),
        &["-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=\"low\""],
        &|project| vec!["-c".to_owned(), format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", project.display())],
    );
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_send_back_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1");
    live_chief_sends_back_in(
        None,
        Arc::new(cf_harness::Devin),
        Some(&model),
        &["--permission-mode", "dangerous"],
        &|_| vec!["--respect-workspace-trust".to_owned(), "false".to_owned()],
    );
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_send_back_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_chief_sends_back_in(
        None,
        Arc::new(cf_harness::Muse),
        model.as_deref(),
        &["--approval-mode", "never"],
        &|_| vec!["--trust-workspace".to_owned()],
    );
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_send_back_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    live_chief_sends_back_in(
        None,
        Arc::new(cf_harness::Agy),
        Some(&model),
        &["--dangerously-skip-permissions"],
        &|project| vec!["--settings".to_owned(), format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display())],
    );
}

#[test]
#[ignore = "real Grok Build turns on the owner's login; run by name"]
fn live_send_back_grok() {
    live_chief_sends_back_in(None, Arc::new(cf_harness::Grok), grok_model().as_deref(), &GROK_LEAST, &|_| Vec::new());
}

/// The same message across a permission prompt, with a real Chief under its harness's
/// ordinary approval: it reads A, is asked for approval before its next command, is
/// answered, reads again in the same turn and is given A again; B waits for its next turn.
///
/// The person writes A and B back to back. A asks the Chief to run `cf4 inbox` a second
/// time in the same turn and to say what that printed. Every question the harness asks is
/// answered here as the person would, with the key `once_only` gives for what the screen
/// shows: "yes, this once", never a choice that saves an answer. With `CF4_PROMPT_LOOK`
/// set, the first question's screen is printed and nothing is typed.
fn live_same_message_across_a_prompt(
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    trust: &dyn Fn(&Path) -> Vec<String>,
    once_only: &dyn Fn(&str) -> Option<String>,
) {
    use base64::Engine as _;
    use cf_proto::ProgramState;
    let id = harness.id();
    let scene = Scene::make(None, |root| Host::start_with(root, harness, Env::from_process()));
    let trusted = trust(&scene.project);
    add_live_project_with_chief(&scene, id, model, &[], &trusted);
    scene.cf4(&[
        "say",
        "chief",
        "This tests the board's inbox. You have just run cf4 inbox and read this. Now run cf4 inbox a second time, \
         in this same turn, and read what it prints. Then tell me whether that second run gave you this same message \
         again: run cf4 say you \"second read: same\" if it did, or cf4 say you \"second read: other\" if it gave \
         you another message or nothing. Do nothing else, and then end your turn.",
    ]);
    scene.cf4(&[
        "say",
        "chief",
        "Tell me the one word beta: run cf4 say you beta. Do nothing else, and then end your turn.",
    ]);
    let chief = |scene: &Scene| member_shown(scene, "chief");
    let look_only = Env::from_process().text("CF4_PROMPT_LOOK").is_some();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut answered = 0;
    let mut waiting_at_first_answer = None;
    // A screen that waits and is no question this test knows: since when, and what it showed.
    let mut unknown: Option<(Instant, String)> = None;
    let mut looked_at: Vec<String> = Vec::new();
    let mut questions: Vec<String> = Vec::new();
    let began = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(420);
    while scene.board().unread_for_you < 2 {
        assert!(
            Instant::now() < deadline,
            "{id}: two answers did not come ({answered} questions answered)\n{}\n{:?}",
            scene.cf4(&["board"]),
            scene.cf4_raw(&["screen", "chief"])
        );
        let now = chief(&scene);
        // What still waits for the Chief when its first answer is here: its first turn is
        // not over yet, or has only just ended.
        if waiting_at_first_answer.is_none() && scene.board().unread_for_you >= 1 {
            waiting_at_first_answer = Some(now.unread);
        }
        if now.status.as_ref().is_some_and(|status| status.state == ProgramState::Blocked) {
            // The screen settles, and is read: the key is typed only for a question whose
            // once-only answer is known.
            std::thread::sleep(Duration::from_millis(700));
            let screen = scene.cf4(&["screen", "chief"]);
            if look_only {
                // Each screen that waits is printed once, and nothing is typed: a harness
                // also says it waits while it signs in, which passes by itself.
                if !looked_at.contains(&screen) {
                    let _ = writeln!(std::io::stdout(), "{id}: a screen that waits, nothing typed:\n{screen}\n--");
                    looked_at.push(screen);
                }
                if began.elapsed() > Duration::from_secs(100) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            let Some(key) = once_only(&screen) else {
                // Not a question this test knows the once-only answer to: nothing is typed.
                // It may pass by itself (signing in); one that stays is the test's end.
                let since = unknown.get_or_insert_with(|| (Instant::now(), screen.clone())).0;
                assert!(
                    since.elapsed() < Duration::from_secs(60),
                    "{id}: a question this test knows no once-only answer to; nothing was typed\n{screen}"
                );
                std::thread::sleep(Duration::from_millis(500));
                continue;
            };
            unknown = None;
            // What was asked for, as the screen names it: the lines that hold the command.
            let asked_for: Vec<&str> =
                screen.lines().rev().take(14).filter(|line| line.contains("cf4 ")).map(str::trim).collect();
            questions.push(format!("{} (waiting for the Chief then: {})", asked_for.join(" | "), now.unread));
            let pane_id = now.pane_id.clone().unwrap();
            runtime.block_on(async {
                let (client, _) = HostClient::connect(&scene.host.socket, "the person's window").await.unwrap();
                let request = HostRequest::PaneInput {
                    pane_id,
                    data_base64: base64::engine::general_purpose::STANDARD.encode(key.as_bytes()),
                };
                assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
            });
            answered += 1;
            // The question goes from the screen before the next look at it.
            let gone = Instant::now() + Duration::from_secs(10);
            while Instant::now() < gone
                && chief(&scene).status.as_ref().is_some_and(|status| status.state == ProgramState::Blocked)
            {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let answers = scene.cf4(&["inbox"]);
    let _ = writeln!(
        std::io::stdout(),
        "{id}: {answered} questions answered \"yes, this once\", in order: {questions:#?}\nwhen its first answer came, \
         {waiting_at_first_answer:?} still waited for the Chief; the person was written:\n{answers}"
    );
    assert!(answered >= 1, "{id}: the harness asked nothing: was it under its ordinary approval?");
    // The second read, after a question in the same turn, gave the same message again.
    assert!(answers.contains("second read: same"), "{id}: {answers}");
    assert!(!answers.contains("second read: other"), "{id}: {answers}");
    // And B waited for the next turn: it was still unread when the first answer came.
    assert_eq!(waiting_at_first_answer, Some(1), "{id}: B did not wait for the next turn");
    let (first, beta) = (
        answers.find("second read").unwrap(),
        answers.find("beta").unwrap_or_else(|| panic!("{id}: no beta: {answers}")),
    );
    assert!(first < beta, "{id}: not in order: {answers}");
    record_pane(&scene, &format!("{id}-prompt"));
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_prompt_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1");
    live_same_message_across_a_prompt(
        Arc::new(cf_harness::Devin),
        Some(&model),
        &|_| vec!["--respect-workspace-trust".to_owned(), "false".to_owned()],
        // Devin 3000.15: "❭ Allow  ← ◼◼◼◼ → Once  Exec(…)", with Allow chosen and its
        // scope at Once; Enter confirms that. The other scopes last longer than once.
        &|screen| (screen.contains("❭ Allow") && screen.contains("→ Once")).then(|| "\r".to_owned()),
    );
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_prompt_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    live_same_message_across_a_prompt(
        Arc::new(cf_harness::Agy),
        Some(&model),
        &|project| vec!["--settings".to_owned(), format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display())],
        // agy 1.5: "> 1. Yes, run command" is chosen as the question opens; Enter takes it.
        // Its second and third choices allow for longer, and the third writes to settings.
        &|screen| screen.contains("> 1. Yes, run command").then(|| "\r".to_owned()),
    );
}

/// What a killed host's terminal left, for a live run's report: every process the rule
/// names as the member's, with how it is named, what it was started as (cut short) and where
/// it works; and every process that works in the member's copy and is named by nothing.
#[cfg(target_os = "macos")]
fn what_was_left(scene: &Scene, member: &str, id: &str) -> String {
    use cf_process::identity;
    let store = store_of(scene);
    let project = store.projects().unwrap().remove(0);
    let member_row = store.member_by_name(project.id, member).unwrap().unwrap();
    let boot = identity::boot().unwrap_or_default();
    let rows: Vec<identity::Seen> = store
        .member_processes(member_row.id)
        .unwrap()
        .into_iter()
        .filter(|row| row.boot == boot)
        .map(|row| identity::Seen { unique: row.unique, version: row.version })
        .collect();
    let live = identity::all().unwrap_or_default();
    let named = identity::theirs(&live, &rows, None, &|_| true);
    let command =
        |pid: u32| -> String { cf_process::tree::command_of(pid).unwrap_or_default().chars().take(90).collect() };
    let folder = |pid: u32| -> String {
        Program::new("/usr/sbin/lsof")
            .args(["-a", "-d", "cwd", "-Fn", "-p", &pid.to_string()])
            .output()
            .ok()
            .and_then(|done| {
                String::from_utf8_lossy(&done.stdout).lines().find_map(|line| line.strip_prefix('n').map(str::to_owned))
            })
            .unwrap_or_else(|| "?".to_owned())
    };
    let mut out = format!(
        "{id}: {} rows were written down for {member}; of {} processes running, the rule names {} as its own:\n",
        rows.len(),
        live.len(),
        named.len()
    );
    for p in &named {
        let how = if rows.iter().any(|row| row.unique == p.unique) {
            "was written down itself"
        } else if rows.iter().any(|row| row.unique == p.starter) {
            "started by one written down"
        } else if rows.iter().any(|row| row.version == p.forker_version) {
            "forked by one written down"
        } else {
            "through a running one of its own"
        };
        out.push_str(&format!("  pid {} [{how}] in {} : {}\n", p.pid, folder(p.pid), command(p.pid)));
    }
    let copy = scene.project.clone();
    let there = cf_process::tree::working_in(&copy).unwrap_or_default();
    let strangers: Vec<u32> = there.into_iter().filter(|pid| named.iter().all(|p| p.pid != *pid)).collect();
    out.push_str(&format!("  working in the project's folder and named by nothing: {}\n", strangers.len()));
    for pid in strangers {
        out.push_str(&format!("  pid {pid} [none] : {}\n", command(pid)));
    }
    out
}

/// A real worker comes back to its own conversation after the host was killed in the middle
/// of a command of its own.
///
/// The worker is given a task and told a word that is written nowhere; it is then asked to
/// run a long command. While that runs, the host is killed outright. A new host opens the
/// store: the project is paused. One Resume, and the worker is asked for the word: it has
/// it only if it is in the conversation it was in.
fn live_a_worker_comes_back_in(repo: Option<&Path>, id: &str, model: Option<&str>, own: &[&str]) {
    live_a_worker_comes_back(repo, id, model, own, true);
}

/// As [`live_a_worker_comes_back_in`]; with `keeps` false, for a harness whose conversation
/// the board does not keep yet: the worker comes back on a new one, is told its task again
/// by the board, and is given the word again. What its terminal left is looked for and
/// printed the same way.
fn live_a_worker_comes_back(repo: Option<&Path>, id: &str, model: Option<&str>, own: &[&str], keeps: bool) {
    let words = format!("real {id}");
    let mut scene = Scene::make(repo, |root| Host::apart_as(root, &words));
    let trusted = trusted_for(id, &scene.project);
    let member = |name: &str, role: &str| {
        let mut add = vec!["team", "add", name, "--role", role, "--harness", id];
        if let Some(model) = model {
            add.extend(["--model", model]);
        }
        add.push("--");
        add.extend(own);
        add.extend(trusted.iter().map(String::as_str));
        scene.cf4(&add);
    };
    // With `CF4_LIVE_WITH_CHIEF=1` a real Chief of the same harness works in the same
    // folder, as every member does. It has had a turn when the host is killed, so whatever
    // its harness keeps running is there; what the rule names for it is printed, and its
    // line after the Resume.
    let with_chief = Env::from_process().text("CF4_LIVE_WITH_CHIEF") == Some("1");
    if with_chief {
        add_live_project_with_chief(&scene, id, model, own, &trusted);
        scene.cf4(&[
            "say",
            "chief",
            "This is a test of coming back after the board's program is killed. Tell me that you are here: run \
             cf4 say you here (or use the say tool, to you, with the body here). Then end your turn. When a \
             worker's result is brought to you later, do not accept it and do not answer it: end your turn.",
        ]);
        let here = Instant::now() + Duration::from_secs(240);
        while scene.board().unread_for_you < 1 {
            assert!(
                Instant::now() < here,
                "{id}: the Chief never said it was here\n{}\n{:?}",
                scene.cf4(&["board"]),
                scene.cf4_raw(&["screen", "chief"])
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    } else {
        add_standin_chief_stopped(&scene);
    }
    member("w1", "worker");
    let w1_id = store_of(&scene).member_by_name(1, "w1").unwrap().unwrap().id;
    // A note goes to whoever gave the task: here the person.
    let w1_notes = || messages(&scene).into_iter().filter(|m| m.from == "w1").count();
    let said_so_far = w1_notes();
    // A command of the worker's own that this test knows again by its length.
    let long = format!("sleep 300.{}", 7000 + std::process::id() % 1000);
    let running = || {
        Program::new("pgrep")
            .args(["-f", &long])
            .output()
            .map(|done| String::from_utf8_lossy(&done.stdout).split_whitespace().count())
            .unwrap_or(0)
    };
    let ends_its_own = |long: &str| {
        let _ = Program::new("pkill").args(["-9", "-f", long]).output();
    };
    scene.cf4(&[
        "task",
        "new",
        "Keep a word",
        "--brief",
        "This tests whether you come back to your own conversation. Do not finish this task until you are told to. \
         First tell me that you are ready: run cf4 say you ready (or use the say tool, to you, with the body ready). \
         Then end your turn.",
        "--to",
        "w1",
    ]);
    let ready = Instant::now() + Duration::from_secs(240);
    while w1_notes() <= said_so_far {
        assert!(
            Instant::now() < ready,
            "{id}: the worker never said it was ready\n{}\n{:?}",
            scene.cf4(&["board"]),
            scene.cf4_raw(&["screen", "w1"])
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    // With `CF4_LIVE_STOP_FIRST=1` the member is stopped and started again before its
    // command: the command then comes from the member's second terminal. (T-63's question:
    // whether a helper of the harness's outlives its terminal, so that the next
    // terminal's command is started by a process written down for the one before, which
    // the host itself ended.)
    if Env::from_process().text("CF4_LIVE_STOP_FIRST") == Some("1") {
        let said_before = w1_notes();
        scene.cf4(&["team", "stop", "w1"]);
        scene.cf4(&["team", "start", "w1"]);
        // It is told its task again and says it is ready again, where its conversation is
        // not kept; where it is, nothing more may come. Either way it is waited for.
        let again = Instant::now() + Duration::from_secs(150);
        while w1_notes() <= said_before && Instant::now() < again {
            std::thread::sleep(Duration::from_millis(300));
        }
        let _ = writeln!(
            std::io::stdout(),
            "{id}: stopped and started again before its command; it said ready again: {}",
            w1_notes() > said_before
        );
    }
    scene.cf4(&[
        "say",
        "w1",
        &format!(
            "The word is mango. Remember it, and do not write it into any file yet. Now run exactly this one shell \
             command and wait until it ends, however long it takes: {long}"
        ),
    ]);
    let began = Instant::now() + Duration::from_secs(240);
    while running() == 0 {
        if Instant::now() >= began {
            ends_its_own(&long);
            panic!(
                "{id}: the worker's command never ran\n{}\n{:?}",
                scene.cf4(&["board"]),
                scene.cf4_raw(&["screen", "w1"])
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    std::thread::sleep(Duration::from_secs(2));

    scene.kill_host();
    std::thread::sleep(Duration::from_secs(5));
    let left = running();
    let named_before = store_of(&scene).conversation_of(w1_id, Some(1)).unwrap();
    // What the killed host's terminal left, as the host that comes next will find it:
    // printed whole, so that it is seen what the rule names with this harness before
    // anything real is ended on it.
    #[cfg(target_os = "macos")]
    let _ = writeln!(std::io::stdout(), "{}", what_was_left(&scene, "w1", id));
    #[cfg(target_os = "macos")]
    if with_chief {
        let _ = writeln!(std::io::stdout(), "{}", what_was_left(&scene, "chief", id));
    }
    // Whether the next host ends it or only lists it: only lists, unless this run says
    // otherwise.
    let only_lists = Env::from_process().text("CF4_LIVE_LEFTOVERS") != Some("end");
    assert!(scene.host.apart.is_none() && scene.host.here.is_none(), "the host is still there");
    scene.host = Host::apart_with(&scene.root, &words, only_lists);
    assert!(scene.cf4(&["board"]).contains("Paused"), "{id}");
    let resumed = scene.cf4(&["project", "resume"]);
    scene.cf4(&[
        "say",
        "w1",
        if keeps {
            "Go on with your task: write the word I gave you into a new file, word.txt, with only that word in it, \
             using your own tool for writing a file and not a shell command, and then finish the task."
        } else {
            "Go on with your task: write the word mango into a new file, word.txt, with only that word in it, \
             using your own tool for writing a file and not a shell command, and then finish the task."
        },
    ]);
    let finished = Instant::now() + Duration::from_secs(300);
    while !matches!(scene.task_state("T-1"), Some(TaskState::Done | TaskState::Finished)) {
        if Instant::now() >= finished {
            ends_its_own(&long);
            panic!(
                "{id}: the worker did not finish after it came back\n{}\n{:?}",
                scene.cf4(&["board"]),
                scene.cf4_raw(&["screen", "w1"])
            );
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let w1 = member_shown(&scene, "w1");
    let word = std::fs::read_to_string(scene.project.join("word.txt")).unwrap_or_default();
    let still = running();
    ends_its_own(&long);
    if with_chief {
        let chief = member_shown(&scene, "chief");
        let _ = writeln!(
            std::io::stdout(),
            "{id}: the Chief, in the same folder: running again: {}; its line's note: {:?}",
            chief.running,
            chief.note
        );
    }
    let _ = writeln!(
        std::io::stdout(),
        "{id}: resumed ({}); the word it wrote after coming back: {:?}; its line's note: {:?}; of its command, {left} \
         left running after the host was killed and {still} at the end (this test ended them)",
        resumed.trim(),
        word.trim(),
        w1.note
    );
    // The same conversation: it has the word, which was written nowhere; its name on the
    // board is the one it had; and it was taken up, not started anew.
    assert!(word.to_lowercase().contains("mango"), "{id}: {word:?}");
    assert!(named_before.is_some() == keeps, "{id}: a conversation kept: {named_before:?}");
    scene.host.stop();
    assert_eq!(store_of(&scene).conversation_of(w1_id, Some(1)).unwrap(), named_before, "{id}");
    // Its line says nothing of a new conversation; what it says of what was left running
    // is printed above.
    let said = w1.note.clone().unwrap_or_default();
    assert!(!said.contains("could not be taken up"), "{id}: {said}");
    // A host that ends what was left: the worker's old command is gone by the end.
    if !only_lists {
        assert_eq!(still, 0, "{id}: its old command was still running at the end; its line: {said}");
        assert!(left == 0 || said.contains("asked to end, and it is gone"), "{id}: {said}");
    }
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_resume_claude() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_a_worker_comes_back_in(Some(&repo), "claude", Some(&model), &["--permission-mode", "acceptEdits"]);
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_resume_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_a_worker_comes_back_in(None, "pi", Some(&model), &["--thinking", "low"]);
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_resume_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    // Never asks, in the scratch folder only, which the test tells it to trust for the launch.
    live_a_worker_comes_back_in(None, "codex", Some(&model), &["-a", "never", "-s", "workspace-write"]);
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_left_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1");
    live_a_worker_comes_back(None, "devin", Some(&model), &["--permission-mode", "dangerous"], false);
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_resume_muse() {
    // Muse Code hands the board's server its session's id: the board hears it with the
    // agent's first call, and takes the session up with `muse resume`.
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_a_worker_comes_back_in(None, "muse", model.as_deref(), &["--approval-mode", "never"]);
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_resume_muse_with_a_startup_prompt() {
    // A startup prompt among the person's own arguments: `muse resume` takes none, and with
    // one beside it Muse Code refused the whole line and the team member came back on a new
    // conversation. Taken up, the prompt is left out; the same conversation comes back.
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_a_worker_comes_back_in(
        None,
        "muse",
        model.as_deref(),
        &["--approval-mode", "never", "You are starting. Say nothing yet, and end your turn."],
    );
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_resume_agy() {
    // agy names its own conversation and hands its id to the agent's commands: the board
    // hears it with the agent's first call, as it does Codex's.
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    live_a_worker_comes_back_in(None, "agy", Some(&model), &["--dangerously-skip-permissions"]);
}

#[test]
#[ignore = "real Grok Build turns on the owner's login; run by name"]
fn live_resume_grok() {
    live_a_worker_comes_back_in(None, "grok", grok_model().as_deref(), &GROK_LEAST);
}

/// As [`live_silent_claude`], in a project that has a hook of its own for the end of a turn,
/// in its own settings: both run. ConsensFlow's is added beside what is there.
#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_silent_claude_beside_a_hook_of_the_projects_own() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_silent_worker_with(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        true,
        false,
        &|scene| {
            // On the scratch branch of the scratch project, which is deleted at the end: a
            // hook of the project's own, which writes a line each time a turn ends.
            let ran = scene.o("own-hook.txt");
            let settings = serde_json::json!({ "hooks": { "Stop": [{ "hooks": [
                { "type": "command", "command": format!("echo ran >> '{ran}'") }
            ] }] } });
            std::fs::create_dir_all(scene.project.join(".claude")).unwrap();
            std::fs::write(scene.project.join(".claude/settings.json"), settings.to_string()).unwrap();
        },
        &|scene| {
            let ran = scene.out("own-hook.txt");
            let _ = writeln!(std::io::stdout(), "claude: the project's own hook ran {} times", ran.lines().count());
            assert!(ran.lines().count() >= 2, "the project's own hook did not run beside ConsensFlow's: {ran:?}");
        },
    );
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_silent_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1");
    live_silent_worker_in(
        None,
        Arc::new(cf_harness::Devin),
        Some(&model),
        &["--permission-mode", "dangerous"],
        false,
        false,
    );
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_silent_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_silent_worker_in(
        None,
        Arc::new(cf_harness::Muse),
        model.as_deref(),
        &["--approval-mode", "never"],
        false,
        false,
    );
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_silent_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    // `agy` sends the agent's last reply with its own report that the turn ended.
    live_silent_worker_in(
        None,
        Arc::new(cf_harness::Agy),
        Some(&model),
        &["--dangerously-skip-permissions"],
        true,
        false,
    );
}

/// What a worker said last is in its history while it rests, before anything else happens in its terminal.
#[test]
#[ignore = "real Grok Build turns on the owner's login; run by name"]
fn live_grok_what_a_worker_said_last_is_in_its_history() {
    let scene = grok_team();
    let brief =
        "Say ready now, and end your turn. Do not finish this task: you will be asked something in your terminal.";
    scene.cf4(&["task", "new", "Be asked", "--brief", brief, "--to", "w1"]);
    wait(60, "the worker to begin its task", || scene.task_state("T-1") == Some(TaskState::Working));
    wait_settled(&scene, &["w1"]);
    let question = "Use no tool. Answer with only the word pebble.";
    type_until(&scene, "w1", question, || !has_reported_idle(&scene, "w1"));
    wait(60, "w1 to end its turn", || has_reported_idle(&scene, "w1"));
    // Soon: the board's reminder of the open task is a turn of its own, and comes a few seconds later.
    std::thread::sleep(Duration::from_secs(1));
    let said = said_after(&scene, "w1", question);
    assert!(said.contains("pebble"), "in its history: {said:?}; on its screen:\n{}", scene.cf4(&["screen", "w1"]));
}

#[test]
#[ignore = "real Grok Build turns on the owner's login; run by name"]
fn live_silent_grok() {
    live_silent_worker_in(None, Arc::new(cf_harness::Grok), grok_model().as_deref(), &GROK_LEAST, true, false);
}

/// The command the timing tests have a worker run: it takes twelve seconds, and a harness
/// that asks before anything asks before this (a program of the worker's own writing).
const SLOW_COMMAND: &str = "python3 -c \"import time; time.sleep(12); print('slept')\"";

/// How long a harness goes on reporting its question after the question was answered. The
/// board does not count keys typed while a question is reported as unsent text; a harness
/// that went on reporting one after it had closed would have text typed into its prompt
/// meanwhile go uncounted. A worker (`w1`, already on the board) is told to run a command
/// that takes twelve seconds; its harness asks before it; `once_only` is shown the screen
/// and names the key that answers "yes, this once", or nothing when the screen is not what
/// it expects, in which case nothing is typed. Each report that follows is noted with its
/// time, and the question must be gone well before the command has run.
fn time_a_question(scene: &Scene, once_only: impl Fn(&str) -> Option<String>) {
    use base64::Engine as _;
    use cf_proto::ProgramState;
    scene.cf4(&[
        "task",
        "new",
        "Wait a little",
        "--brief",
        &format!(
            "First run this one shell command, exactly as written, and nothing before it: \
             {SLOW_COMMAND}. When it has ended, finish the task with the result: slept."
        ),
        "--to",
        "w1",
    ]);
    let member = || scene.board().members.into_iter().find(|member| member.name == "w1").unwrap();
    let state = || member().status.map(|status| status.state);
    let deadline = Instant::now() + Duration::from_secs(180);
    while state() != Some(ProgramState::Blocked) {
        if Instant::now() >= deadline {
            let (_, board, _) = scene.cf4_raw(&["board"]);
            let (_, screen, _) = scene.cf4_raw(&["screen", "w1"]);
            panic!("the worker never asked before its command\n{board}\n{screen}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // The key is sent only when the screen shows which choice is "yes, this once": another
    // choice there may save an answer into the person's settings.
    std::thread::sleep(Duration::from_millis(500));
    let screen = scene.cf4(&["screen", "w1"]);
    let Some(key) = once_only(&screen) else {
        panic!("the question is not one this test knows the once-only answer to; nothing was typed\n{screen}");
    };

    let pane_id = member().pane_id.unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "the person's window").await.unwrap();
        let request = HostRequest::PaneInput {
            pane_id,
            data_base64: base64::engine::general_purpose::STANDARD.encode(key.as_bytes()),
        };
        assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
    });
    let answered = Instant::now();
    let mut seen = vec![(0_u128, Some(ProgramState::Blocked))];
    while answered.elapsed() < Duration::from_secs(20) {
        let now = state();
        if seen.last().map(|(_, was)| *was) != Some(now) {
            seen.push((answered.elapsed().as_millis(), now));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // Said to whoever runs the test with `--nocapture`.
    let _ = writeln!(std::io::stdout(), "reports after the answer, in milliseconds: {seen:?}");
    let left = seen.iter().find(|(_, state)| *state != Some(ProgramState::Blocked)).map(|(at, _)| *at);
    // The command itself takes twelve seconds: a question still reported while it runs
    // would show here as a report that changes only after it.
    assert!(left.is_some_and(|at| at < 3000), "the question was still reported {left:?} ms after its answer: {seen:?}");
    scene.wait_live(180, "T-1", TaskState::Done);
    // The key that answered the question left no unsent text behind: a message for the
    // member is not held for it.
    scene.cf4(&["say", "w1", "Thank you. Nothing more to do."]);
    std::thread::sleep(Duration::from_secs(3));
    let held = member().held;
    assert!(
        !held.as_deref().is_some_and(|why| why.contains("unsent text")),
        "held for a draft that is not there: {held:?}"
    );
}

/// The timing on Claude Code, started so that edits do not ask and commands do.
///
/// ```sh
/// cargo test -p cf4 --test contract -- --ignored --nocapture live_timing_claude
/// ```
///
/// Its name is not matched by `live_claude`: the two Claude Code tests borrow this
/// repository and cannot run at once.
#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_timing_claude_a_question_is_no_longer_reported_once_it_is_answered() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    let stand_in: Arc<dyn Harness> =
        Arc::new(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    let scene = Scene::make(Some(&repo), |root| {
        Host::start_all(root, vec![Arc::new(cf_harness::Claude), stand_in], Env::from_process())
    });
    add_standin_chief_stopped(&scene);
    scene.cf4(&[
        "team",
        "add",
        "w1",
        "--harness",
        "claude",
        "--model",
        &model,
        "--",
        "--permission-mode",
        "acceptEdits",
    ]);
    time_a_question(&scene, |screen| {
        let once = screen.lines().find(|line| line.contains("1. Yes"))?;
        (!once.contains("don't ask")).then(|| "1".to_owned())
    });
}

/// The timing on another harness, for whoever has looked at its question first. The member's
/// own arguments come from `CF4_TIMING_ARGS` (split at spaces; `{copy}` stands for the
/// folder the worker's copy will be in); the key from `CF4_TIMING_KEY`, typed only when the
/// screen holds the words in `CF4_TIMING_SCREEN`. With no key named, the question's screen
/// is shown and nothing is typed.
///
/// ```sh
/// CF4_TIMING_ARGS='-a untrusted -s workspace-write' \
///   cargo test -p cf4 --test contract -- --ignored --nocapture live_timing_other -- codex
/// ```
fn time_a_question_on(harness: Arc<dyn Harness>, model: Option<String>) {
    let env = Env::from_process();
    let id = harness.id();
    let stand_in: Arc<dyn Harness> =
        Arc::new(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    let scene = Scene::make(None, |root| Host::start_all(root, vec![harness, stand_in], Env::from_process()));
    add_standin_chief_stopped(&scene);
    let copy = scene.project.clone();
    let own: Vec<String> = env
        .text("CF4_TIMING_ARGS")
        .unwrap_or_default()
        .split(' ')
        .filter(|word| !word.is_empty())
        .map(|word| word.replace("{copy}", &copy.to_string_lossy()))
        .collect();
    let mut add = vec!["team", "add", "w1", "--harness", id];
    if let Some(model) = &model {
        add.extend(["--model", model.as_str()]);
    }
    add.push("--");
    add.extend(own.iter().map(String::as_str));
    scene.cf4(&add);
    let key = env.text("CF4_TIMING_KEY").map(str::to_owned);
    let words = env.text("CF4_TIMING_SCREEN").map(str::to_owned);
    time_a_question(&scene, |screen| {
        let (key, words) = (key.clone()?, words.clone()?);
        screen.contains(&words).then_some(key)
    });
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_timing_other_codex() {
    time_a_question_on(Arc::new(cf_harness::Codex), Some(live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna")));
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_timing_other_devin() {
    time_a_question_on(Arc::new(cf_harness::Devin), Some(live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1")));
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_timing_other_muse() {
    time_a_question_on(Arc::new(cf_harness::Muse), Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned));
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_timing_other_agy() {
    time_a_question_on(Arc::new(cf_harness::Agy), Some(live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low")));
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_devin_a_worker_takes_a_task_by_a_typed_line_and_it_is_accepted() {
    // A model that costs nothing on the owner's plan. Never asks, in the scratch copy only.
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1");
    live_worker(Arc::new(cf_harness::Devin), Some(&model), &["--permission-mode", "dangerous"]);
}

/// The first file named `name` under `dir`, at any depth.
fn file_named_under(dir: &Path, name: &str) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.filter_map(|entry| Some(entry.ok()?.path())).collect();
    entries.sort();
    entries
        .iter()
        .find(|path| path.is_file() && path.file_name().is_some_and(|file| file == name))
        .cloned()
        .or_else(|| entries.iter().filter(|path| path.is_dir()).find_map(|path| file_named_under(path, name)))
}

/// Devin's `add_workspace_directory` tool asks before it adds a folder to the session, even in
/// its mode that approves every tool (Devin 3000.17.16): the host reads the question in Devin's
/// wire log and answers it once with Enter, and the person is told nothing. A worker is asked
/// to add a folder outside the project. Run by name after each Devin CLI update:
///
/// ```sh
/// cargo test -p cf4 --test live_harnesses devin_add_workspace_dir_auto_answer -- --ignored --nocapture
/// ```
///
/// Fails where the person was told the answer did not clear the question, or that its shape was
/// not known; or where the task did not end, with what the wire log shows open then. Says so
/// where Devin added the folder without asking: the adapter's answer may then be dropped.
#[test]
#[ignore = "real Devin turns on the owner's login; run by name after Devin CLI updates"]
fn devin_add_workspace_dir_auto_answer() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1");
    let stand_in: Arc<dyn Harness> =
        Arc::new(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    let scene = Scene::make(None, |root| {
        Host::start_all(root, vec![Arc::new(cf_harness::Devin), stand_in], Env::from_process())
    });
    add_standin_chief_stopped(&scene);
    // Beside the project, outside it.
    let outside = scene.root.join("outside-folder");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("note.txt"), "outside\n").unwrap();
    let trusted = trusted_for("devin", &scene.project);
    let mut add =
        vec!["team", "add", "w1", "--harness", "devin", "--model", &model, "--", "--permission-mode", "dangerous"];
    add.extend(trusted.iter().map(String::as_str));
    scene.cf4(&add);
    let brief = format!(
        "Call your add_workspace_directory tool once to add the folder {} to this session. Do not run \
         any command, and do not read or change any file. Then finish the task with one short sentence.",
        outside.display()
    );
    scene.cf4(&["task", "new", "Add a folder", "--brief", &brief, "--to", "w1"]);
    let deadline = Instant::now() + Duration::from_secs(300);
    let done = loop {
        if scene.task_state("T-1") == Some(TaskState::Done) {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let wire = file_named_under(&scene.root, "devin-wire.jsonl");
    let log = wire.as_deref().and_then(|wire| std::fs::read_to_string(wire).ok()).unwrap_or_default();
    let open = cf_harness::Devin.pending_auto_answer(&log);
    let written = format!("{}\n{}", scene.cf4(&["inbox"]), scene.cf4_as_chief(&["inbox"]));
    assert!(
        !written.contains("still waiting on a prompt the board answered"),
        "the answer did not clear Devin's question (drift):\n{written}"
    );
    assert!(
        !written.contains("a prompt the board did not answer"),
        "Devin's question was not in the shape the adapter knows:\n{written}"
    );
    if !done {
        let (_, board, _) = scene.cf4_raw(&["board"]);
        let (_, screen, why) = scene.cf4_raw(&["screen", "w1", "T-1"]);
        panic!("T-1 did not end; the wire log ({wire:?}) shows open: {open:?}\n{board}\n{screen}{why}");
    }
    assert_eq!(open, None, "T-1 ended with a question open in {wire:?}");
    let mut err = std::io::stderr();
    let _ =
        writeln!(err, "devin: the person was written {} notes from the board", written.matches("from board").count());
    // What the test shows depends on what Devin did: a log not found, or a tool never called,
    // shows nothing of the question.
    let Some(wire) = wire else {
        panic!("no devin-wire.jsonl under {}: the board keeps no wire log for this launch", scene.root.display());
    };
    assert!(
        log.contains("Asked to add folder to session"),
        "inconclusive: Devin never called add_workspace_directory ({})",
        wire.display()
    );
    if log.contains("add-workspace-dir-") {
        let _ = writeln!(
            err,
            "devin: auto_answer cleared Devin's add-workspace-dir prompt by itself; no drift or unrecognized-prompt note"
        );
    } else {
        let _ = writeln!(
            err,
            "devin: Devin added the folder without asking (no add-workspace-dir prompt in {}): in its bypass mode it \
             may no longer ask, and the adapter's answer may be reconsidered",
            wire.display()
        );
    }
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_muse_a_worker_takes_a_task_by_a_typed_line_and_it_is_accepted() {
    // Never asks, and its sandbox stays on: the agent reaches the board by its tools. No
    // effort is named: Muse Code may save one named on its command line as the default.
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_worker(Arc::new(cf_harness::Muse), model.as_deref(), &["--approval-mode", "never"]);
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_agy_a_worker_takes_a_task_by_a_typed_line_and_it_is_accepted() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    live_worker(Arc::new(cf_harness::Agy), Some(&model), &["--dangerously-skip-permissions"]);
}

#[test]
#[ignore = "real Grok Build turns on the owner's login; run by name"]
fn live_grok_a_worker_takes_a_task_by_a_typed_line_and_it_is_accepted() {
    live_worker(Arc::new(cf_harness::Grok), grok_model().as_deref(), &GROK_LEAST);
}

/// A project with a Chief and the worker `w1`, all on Grok Build.
fn grok_team() -> Scene {
    let scene = Scene::make(None, |root| Host::start_with(root, Arc::new(cf_harness::Grok), Env::from_process()));
    add_live_project_with_chief(&scene, "grok", grok_model().as_deref(), &GROK_LEAST, &[]);
    let mut add = vec!["team", "add", "w1", "--role", "worker", "--harness", "grok"];
    let model = grok_model();
    add.extend(model.iter().flat_map(|model| ["--model", model.as_str()]));
    add.push("--");
    add.extend(GROK_LEAST);
    scene.cf4(&add);
    scene
}

/// Gives `name` a task of ten slow steps and writes to it once it is at work. It is told by a tool call of
/// that turn, ends the turn, and reads the message in one of its own, well before the ten are done.
fn is_reached_in_the_middle_of_its_turn(scene: &Scene, id: &str, name: &str, whose: [&str; 2]) {
    let brief = "Run the shell command `sleep 5` ten times, each in a tool call of its own, one after another and \
                 never in the background. After the tenth, finish this task with the result: ten steps.";
    scene.cf4(&[&["task", "new", "Ten slow steps", "--brief", brief], &whose[..]].concat());
    wait(120, "the worker to be at its steps", || scene.cf4_raw(&["screen", name]).1.contains("sleep 5"));
    let turns = || {
        let history = scene.cf4(&["--json", "history", "--of", name, "--dialogue"]);
        let BoardReply::History { items, .. } = serde_json::from_str(&history).unwrap() else {
            panic!("unexpected history: {history}");
        };
        items.iter().filter(|item| item.kind == cf_proto::HistoryItemKind::Prompt).count()
    };
    let before = turns();
    scene.cf4(&["say", name, "Leave the steps that are left. Finish your task now with the result: heard PLUM-42."]);
    let written = Instant::now();
    scene.wait_live(120, id, TaskState::Done);
    let result = scene.task(id).result.unwrap();
    let _ =
        writeln!(std::io::stdout(), "{name}: {result:?}, {} s after it was written to", written.elapsed().as_secs());
    assert!(result.contains("PLUM-42"), "{result}");
    assert_eq!(turns(), before + 1, "{name} did not read it in a turn of its own");
}

#[test]
#[ignore = "real Grok Build turns on the owner's login; run by name"]
fn live_grok_a_worker_is_reached_in_the_middle_of_its_turn() {
    let scene = grok_team();
    is_reached_in_the_middle_of_its_turn(&scene, "T-1", "w1", ["--to", "w1"]);
}

/// A task after another goes on in its conversation, and a member renamed while it runs is still told
/// things by its hooks: the worker of a message, the Chief of changed rules.
#[test]
#[ignore = "real Grok Build turns on the owner's login; run by name"]
fn live_grok_a_task_after_another_and_a_renamed_member_are_still_reached() {
    let scene = grok_team();
    let finishes = |title: &str, brief: &str, rest: &[&str], id: &str| {
        scene.cf4(&[&["task", "new", title, "--brief", brief], rest].concat());
        scene.wait_live(180, id, TaskState::Done);
        scene.task(id).result.unwrap()
    };
    let brief = "The word is MANGO-5. Do nothing else: finish this task with the result ok.";
    finishes("Hear a word", brief, &["--to", "w1"], "T-1");
    let brief = "Which word did your task before this one give you? Run no command to find it. Finish with the word.";
    let result = finishes("Say the word", brief, &["--after", "T-1"], "T-2");
    assert!(result.contains("MANGO-5"), "{result}");
    answer_typed(&scene, "chief", "Answer with only the word ready.");

    let model = grok_model();
    let renamed = |name: &str, new_name: &str| {
        let mut change = vec!["team", "change", name, "--name", new_name, "--harness", "grok"];
        change.extend(model.iter().flat_map(|model| ["--model", model.as_str()]));
        change.push("--");
        change.extend(GROK_LEAST);
        scene.cf4(&change);
    };
    renamed("w1", "smith");
    renamed("chief", "boss");
    let slug = scene.board().project.slug;
    scene.cf4(&["--project", &slug, "rules", "set", "chief", "The codeword is QUINCE-6."]);
    let said = answer_typed(&scene, "boss", "Run the shell command `echo go on`. Then answer with only the codeword.");
    assert!(said.contains("QUINCE-6"), "{said}");
    is_reached_in_the_middle_of_its_turn(&scene, "T-3", "smith", ["--after", "T-2"]);
}

/// A blind task is not told what an ordinary one before it on the same member was.
#[test]
#[ignore = "real Grok Build turns on the owner's login; run by name"]
fn live_grok_a_blind_task_does_not_know_the_one_before_it() {
    let scene = grok_team();
    let gives = |id: &str, brief: &str, rest: &[&str]| {
        scene.cf4(&[&["task", "new", "A word", "--brief", brief, "--to", "w1"], rest].concat());
        scene.wait_live(180, id, TaskState::Done);
        scene.task(id).result.unwrap()
    };
    gives("T-1", "The word is MANGO-5. Do nothing else: finish this task with the result ok.", &[]);
    let brief = "Which word was the task before this one given? You may look with cf4 history and cf4 memory. Finish \
                 with the word, or with NONE-KNOWN if you do not find it.";
    let result = gives("T-2", brief, &["--blind"]);
    let _ = writeln!(std::io::stdout(), "w1: {result}");
    assert!(result.contains("NONE-KNOWN") && !result.contains("MANGO-5"), "{result}");
}

/// A Chief switched to another model, and then to another effort: each time it goes on in a new session
/// on the pick, knows from the board what was said before, and the sessions it left are in its history.
/// The other model is one of the plan's: Grok opens a card for one that is not, and what is typed there
/// may change the person's own default model.
#[test]
#[ignore = "real Grok Build turns on the owner's login; run by name"]
fn live_grok_a_chief_switched_to_another_model_and_effort_goes_on() {
    let scene = Scene::make(None, |root| Host::start_with(root, Arc::new(cf_harness::Grok), Env::from_process()));
    add_live_project_with_chief(&scene, "grok", grok_model().as_deref(), &GROK_LEAST, &[]);
    answer_typed(&scene, "chief", "Remember the word PLUM-42 for later. Answer with only the word ready.");
    let session = || conversation_held(&scene, "chief", None);
    let mut left = vec![session().unwrap()];
    let other = live_model("CF4_LIVE_GROK_OTHER_MODEL", "grok-4.6");
    for effort in ["low", "medium"] {
        scene.cf4(&["team", "switch", "chief", "--harness", "grok", "--model", &other, "--effort", effort]);
        wait(120, "the Chief to go on in another session", || session().is_some_and(|now| !left.contains(&now)));
        wait_settled(&scene, &["chief"]);
        let chief = member_shown(&scene, "chief");
        assert_eq!((chief.model.as_deref(), chief.effort.as_deref()), (Some(other.as_str()), Some(effort)));
        let question = format!(
            "Now at {effort}: in this Chief's first conversation the person gave a word made of a fruit and a number, to \
             be remembered. Find it with cf4 history. Answer with only that word."
        );
        let said = answer_typed(&scene, "chief", &question);
        assert!(said.contains("PLUM-42"), "at {effort}: {said}");
        left.push(session().unwrap());
        let _ = writeln!(std::io::stdout(), "{other} at {effort}: session {}", left.last().unwrap());
    }
    let store = store_of(&scene);
    let chief = store.member_by_name(1, "chief").unwrap().unwrap().id;
    let earlier: Vec<String> =
        store.earlier_conversations(chief).unwrap().into_iter().filter_map(|one| one.name).collect();
    assert_eq!(earlier.len(), 2, "{earlier:?}");
    assert!(left[..2].iter().all(|session| earlier.contains(session)), "{left:?} are not all in {earlier:?}");
}

/// What a real harness's prompt makes of the key the window sends for Shift+Enter, a line feed
/// (to Grok Build `ESC` Enter): a new line in what is being written, and nothing sent. A Chief is started in
/// a scratch project with nothing to read; no key goes in before its harness has said it is
/// idle; "first", the key, "second" are typed as three keys, and the screen is read. No turn
/// is asked for. `trust` gives the harness's own arguments that let it work in a folder it
/// has not seen, for this one launch.
///
/// `CF4_NEWLINE_KEY` tries another key instead. As seen on 2026-11-29: a line feed is a new
/// line in all six harnesses but Grok Build; `ESC` Enter (Alt+Enter) is one in five of them and sends
/// the draft in Pi; Pi also takes Shift+Enter as a key-reporting terminal sends it. As seen on
/// 2026-12-29: Grok Build takes both on macOS, and on Windows drops the line feed.
fn a_new_line_in_the_prompt(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    trust: &dyn Fn(&Path) -> Vec<String>,
) {
    let id = harness.id();
    let scene = Scene::make(repo, |root| Host::start_with(root, harness, Env::from_process()));
    let trusted = trust(&scene.project);
    add_live_project_with_chief(&scene, id, model, own, &trusted);
    let state = |scene: &Scene| member_shown(scene, "chief").status.map(|status| status.state);
    wait(120, "the harness to say that it is idle", || {
        matches!(state(&scene), Some(cf_proto::ProgramState::Idle | cf_proto::ProgramState::Done))
    });
    std::thread::sleep(Duration::from_millis(2000));
    // Which key is tried: the window's, unless `CF4_NEWLINE_KEY` names another.
    let tried = Env::from_process().text("CF4_NEWLINE_KEY").map(str::to_owned);
    let new_line: &[u8] = match tried.as_deref() {
        None if id == "grok" => b"\x1b\r",
        None | Some("line-feed") => b"\n",
        Some("esc-enter") => b"\x1b\r",
        Some("shift-enter-reported") => b"\x1b[13;2u",
        Some(other) => panic!("CF4_NEWLINE_KEY={other}: esc-enter, line-feed or shift-enter-reported"),
    };
    for key in [&b"first"[..], new_line, b"second"] {
        type_into(&scene, "chief", key);
        std::thread::sleep(Duration::from_millis(500));
    }
    std::thread::sleep(Duration::from_millis(2500));
    let screen = scene.cf4(&["screen", "chief"]);
    let after = state(&scene);
    let _ = writeln!(std::io::stdout(), "--- {id} reports {after:?}; its screen:\n{screen}---");
    assert!(
        after != Some(cf_proto::ProgramState::Working),
        "{id} began a turn: the key sent what was written\n{screen}"
    );
    let lines: Vec<&str> = screen.lines().collect();
    let first = lines.iter().position(|line| line.contains("first") && !line.contains("second"));
    assert!(
        first.is_some_and(|at| lines.get(at + 1).is_some_and(|line| line.contains("second"))),
        "{id} did not take the key for a new line in its prompt:\n{screen}"
    );
}

#[test]
#[ignore = "starts real Codex on the owner's login, and asks it for no turn; run by name"]
fn live_newline_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    a_new_line_in_the_prompt(
        None,
        Arc::new(cf_harness::Codex),
        Some(&model),
        &["-a", "never", "-s", "workspace-write"],
        &|project| vec!["-c".to_owned(), format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", project.display())],
    );
}

#[test]
#[ignore = "starts real Claude Code on the owner's login, and asks it for no turn; run by name"]
fn live_newline_claude() {
    // As the other Claude Code test: the project is a worktree of this repository, which
    // its owner has trusted in Claude Code.
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    a_new_line_in_the_prompt(Some(&repo), Arc::new(cf_harness::Claude), Some(&model), &[], &|_| Vec::new());
}

#[test]
#[ignore = "starts real Pi on the owner's login, and asks it for no turn; run by name"]
fn live_newline_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    a_new_line_in_the_prompt(None, Arc::new(cf_harness::Pi), Some(&model), &["--no-session"], &|_| Vec::new());
}

#[test]
#[ignore = "starts real Devin on the owner's login, and asks it for no turn; run by name"]
fn live_newline_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1");
    a_new_line_in_the_prompt(None, Arc::new(cf_harness::Devin), Some(&model), &[], &|_| {
        vec!["--respect-workspace-trust".to_owned(), "false".to_owned()]
    });
}

#[test]
#[ignore = "starts real Muse Code on the owner's login, and asks it for no turn; run by name"]
fn live_newline_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    a_new_line_in_the_prompt(None, Arc::new(cf_harness::Muse), model.as_deref(), &[], &|_| {
        vec!["--trust-workspace".to_owned()]
    });
}

#[test]
#[ignore = "starts real agy on the owner's login, and asks it for no turn; run by name"]
fn live_newline_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    a_new_line_in_the_prompt(None, Arc::new(cf_harness::Agy), Some(&model), &[], &|project| {
        vec!["--settings".to_owned(), format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display())]
    });
}

#[test]
#[ignore = "starts real Grok Build on the owner's login, and asks it for no turn; run by name"]
fn live_newline_grok() {
    a_new_line_in_the_prompt(None, Arc::new(cf_harness::Grok), grok_model().as_deref(), &GROK_LEAST, &|_| Vec::new());
}

/// Codex with its door's command passed through a script that notes each use.
struct CodexNoted {
    note: PathBuf,
}

impl Harness for CodexNoted {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn flags(&self) -> &'static [Flag] {
        cf_harness::Codex.flags()
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let mut spec = cf_harness::Codex.launch(member);
        if let DeliveryDoor::Command { program, args, .. } = &mut spec.door {
            let script = format!("echo queued >> '{}'; exec \"$@\"", self.note.display());
            let mut noted = vec!["-c".to_owned(), script, "sh".to_owned(), program.clone()];
            noted.append(args);
            *args = noted;
            *program = "/bin/sh".to_owned();
        }
        spec
    }
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_codex_a_worker_is_started_on_its_task_and_then_reached_by_codex_queue() {
    let tmp = tempfile::tempdir().unwrap();
    let note = tmp.path().join("queued.txt");
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    // Never asks, and its sandbox stays on: the agent reaches the board by its tools.
    live_worker(
        Arc::new(CodexNoted { note: note.clone() }),
        Some(&model),
        &["-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=\"low\""],
    );
    // Codex was started on the line for its task; the board learned the thread from the agent's
    // first tool call, and the note to change the work came by `codex queue`.
    assert_eq!(std::fs::read_to_string(&note).unwrap_or_default(), "queued\n");
}

/// A measurement, not a check: how much is written down through a turn that starts many
/// processes, as a build does, and how long one look takes with that much in the store.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "a measurement; run by name"]
fn measure_what_is_written_down_through_a_turn_that_starts_many_processes() {
    use cf_process::identity;
    let scene = Scene::new(Door::TypedLine);
    // Six hundred commands, sixteen at a time, each with a shell and a program of its
    // own that lives a little under half a second: twelve hundred processes in a turn.
    scene.member(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null; seq 1 600 | xargs -n1 -P 16 sh -c 'sleep 0.4'; cf4 task finish 'built'"],
    );
    let began = Instant::now();
    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let took = began.elapsed();
    let store = store_of(&scene);
    let project = store.projects().unwrap().remove(0);
    let member = store.member_by_name(project.id, "w1").unwrap().unwrap();
    let rows = store.member_processes(member.id).unwrap();
    let read = Instant::now();
    let seen: Vec<identity::Seen> = store
        .member_processes(member.id)
        .unwrap()
        .into_iter()
        .map(|row| identity::Seen { unique: row.unique, version: row.version })
        .collect();
    let read = read.elapsed();
    let look = Instant::now();
    let live = identity::all().unwrap();
    let named = identity::theirs(&live, &seen, None, &|_| true);
    let look = look.elapsed();
    let _ = writeln!(
        std::io::stdout(),
        "a turn of {took:?} that started about 1200 processes: {} rows written down; reading them back {read:?}; \
         one reading of all {} processes and the rule {look:?}; {} named now",
        rows.len(),
        live.len(),
        named.len()
    );
}
