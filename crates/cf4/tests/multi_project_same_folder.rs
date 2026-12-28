#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `multi-project-same-folder` (`MPSF-A3`, `MPSF-A4`) end to end: the real `cf4` and `cf4 mcp`,
//! each a process of its own, against a real `HostServer` and SQLite ledger. Two projects share
//! one folder: only `--new` adds the second; the folder alone names neither and is refused before
//! anything is done; a short name names each; a project nested inside is found from below it; and
//! members of the same names on the two boards never reach each other's.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cf_base::env::Env;
use cf_process::Program;
use cf_proto::{BoardReply, BoardView, TaskState};
use serde_json::{json, Value};

#[path = "common/mini_host.rs"]
mod mini_host;
use mini_host::MiniHost;

/// What the person keeps in the shared folder, which no project's removal may touch.
const KEPT: &str = "the person's own file\n";

/// A host, and the folder its projects share, as the host resolves it.
struct Shared {
    host: MiniHost,
    dir: PathBuf,
}

impl Shared {
    async fn new() -> Self {
        let host = MiniHost::start().await;
        let dir = cf_base::paths::canonical(&host.project_dir).unwrap();
        std::fs::write(dir.join("kept.txt"), KEPT).unwrap();
        Self { host, dir }
    }

    fn at(&self) -> &str {
        self.dir.to_str().unwrap()
    }

    /// `cf4 <args>` run from `cwd` with `env`, and with nothing of this process's own `CF4_*`, so
    /// that it reaches this host alone: its exit code, what it printed and what it said was wrong.
    async fn cf4_with(&self, cwd: &Path, env: &[(&str, &str)], args: &[&str], input: &str) -> (i32, String, String) {
        let run = Env::from_process()
            .iter()
            .filter(|(key, _)| key.to_string_lossy().starts_with("CF4_"))
            .fold(Program::new(env!("CARGO_BIN_EXE_cf4")), |run, (key, _)| run.without(key))
            .args(args.iter().copied())
            .cwd(cwd)
            .env("HOME", &self.host.home)
            .env("CONSENSFLOW4_HOME", &self.host.home)
            .env("CF4_SOCKET", &self.host.socket);
        let run = env.iter().fold(run, |run, (name, value)| run.env(*name, *value));
        let input = input.to_owned();
        // The host runs on this test's own thread: the process is waited for off it.
        tokio::task::spawn_blocking(move || {
            let mut child = run.spawn_piped_all().unwrap();
            child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
            let done = child.wait_with_output().unwrap();
            let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
            (done.status.code().unwrap_or(-1), text(&done.stdout), text(&done.stderr))
        })
        .await
        .unwrap()
    }

    /// `cf4 <args>` as the person from `cwd`, which is done: what it printed.
    async fn ok(&self, cwd: &Path, args: &[&str]) -> String {
        let (code, out, err) = self.cf4_with(cwd, &[], args, "").await;
        assert_eq!(code, 0, "cf4 {args:?}: {err}");
        out
    }

    /// `cf4 <args>` as the person from `cwd`, which is refused: why.
    async fn refused(&self, cwd: &Path, args: &[&str]) -> String {
        let (code, out, err) = self.cf4_with(cwd, &[], args, "").await;
        assert_ne!(code, 0, "cf4 {args:?} was done: {out}");
        err
    }

    /// The board the person sees from `cwd`, with `args` before `board`.
    async fn board_from(&self, cwd: &Path, args: &[&str]) -> BoardView {
        let out = self.ok(cwd, &[args, &["--json", "board"]].concat()).await;
        match serde_json::from_str(&out).unwrap() {
            BoardReply::Board { board } => board,
            other => panic!("{other:?}"),
        }
    }

    /// The board of the project with the short name `slug`.
    async fn board(&self, slug: &str) -> BoardView {
        self.board_from(&self.dir, &["--project", slug]).await
    }

    /// The one task on `slug`'s board, and its number.
    async fn only_task(&self, slug: &str) -> (cf_proto::TaskView, i64) {
        let tasks = self.board(slug).await.tasks;
        assert_eq!(tasks.len(), 1, "{slug}: {tasks:?}");
        let task = tasks.into_iter().next().unwrap();
        let id = cf_proto::board::parse_label('T', &task.id).unwrap();
        (task, id)
    }

    /// Each of `calls` (tool, arguments) through `cf4 mcp` run from the shared folder with `env`:
    /// the names of the tools it lists, and each call's result, in order.
    async fn mcp(&self, env: &[(&str, &str)], calls: &[(&str, Value)]) -> (Vec<String>, Vec<Value>) {
        let mut lines = vec![
            json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        ];
        for (n, (name, arguments)) in calls.iter().enumerate() {
            let call = json!({"name": name, "arguments": arguments});
            lines.push(json!({"jsonrpc":"2.0","id":n + 2,"method":"tools/call","params":call}));
        }
        let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let (code, out, err) = self.cf4_with(&self.dir, env, &["mcp"], &input).await;
        assert_eq!(code, 0, "cf4 mcp: {err}");
        let answers: Vec<Value> = out.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(answers.len(), calls.len() + 2, "{out}");
        let tools = answers[1]["result"]["tools"].as_array().unwrap();
        let names = tools.iter().map(|tool| tool["name"].as_str().unwrap().to_owned()).collect();
        (names, answers[2..].iter().map(|answer| answer["result"].clone()).collect())
    }
}

/// An MCP tool result's text, and whether it is an error.
fn text_of(result: &Value) -> (&str, bool) {
    (result["content"][0]["text"].as_str().unwrap(), result["isError"].as_bool().unwrap())
}

/// What a call that names a shared folder, and no project in it, is refused with.
fn tie(at: &str, slugs: &str) -> String {
    format!("multiple projects share {at}: {slugs} — name one with --project <slug>")
}

/// `MPSF-A3`/`MPSF-A4` on the command line. Adding a folder again gives its one project back;
/// `--new` adds another beside it; then a plain add, and any call that names the folder alone,
/// from inside it, from below it or written as a path, is refused before anything is done, naming
/// both. The list says how they are told apart, a short name names each, and a project nested
/// inside is found from its folder and below while the shared folder still names neither.
#[tokio::test]
async fn a_second_project_in_a_folder_is_added_only_with_new_and_the_folder_alone_names_neither() {
    let shared = Shared::new().await;
    let (dir, at) = (shared.dir.as_path(), shared.at());
    let outside = dir.parent().unwrap();

    // Empty folder without --harness is refused before any DB write.
    let missing = shared.refused(outside, &["project", "add", at, "--name", "Alpha"]).await;
    assert!(missing.contains("a new project requires a Chief: pass --harness <harness>"), "{missing}");
    assert!(shared.ok(outside, &["project", "list"]).await.contains("No projects yet."));

    // Atomic creation with --harness creates Alpha + Chief and auto-starts Chief.
    assert_eq!(
        shared.ok(outside, &["project", "add", at, "--name", "Alpha", "--harness", "mcp-idle"]).await,
        format!("Project Alpha (alpha) is started at {at}\n")
    );
    // Existing-folder lookup (no --new, no Chief flags) is read-only: returns Alpha without
    // creating a project, modifying staff, or starting a stopped Chief.
    shared.ok(dir, &["team", "stop", "chief"]).await;
    let alpha = format!("Project Alpha (alpha) is at {at}.\n");
    assert_eq!(shared.ok(outside, &["project", "add", at]).await, alpha);
    assert_eq!(shared.ok(dir, &["project", "add"]).await, alpha);
    let alpha_board = shared.board("alpha").await;
    assert_eq!(alpha_board.members.len(), 1);
    assert!(!alpha_board.members[0].running && alpha_board.members[0].stopped, "{alpha_board:?}");

    // Chief creation flags without --new on an existing folder are refused explicitly before any write.
    for args in [
        &["project", "add", at, "--harness", "mcp-idle"][..],
        &["project", "add", at, "--chief-name", "boss"][..],
        &["project", "add", at, "--model", "any"][..],
        &["project", "add", at, "--effort", "low"][..],
        &["project", "add", at, "--rules", "Marketing"][..],
        &["project", "add", at, "--", "--extra"][..],
    ] {
        let why = shared.refused(outside, args).await;
        assert!(
            why.contains(&format!(
                "project already exists in {at}; pass --new to create another project here, or omit the Chief \
                 options and --rules to look it up"
            )),
            "{args:?}: {why}"
        );
    }
    // --new without --harness is refused before any DB write.
    let no_harness = shared.refused(outside, &["project", "add", at, "--new", "--name", "Beta"]).await;
    assert!(no_harness.contains("a new project requires a Chief: pass --harness <harness>"), "{no_harness}");

    let beta = shared.ok(outside, &["project", "add", at, "--new", "--name", "Beta", "--harness", "mcp-idle"]).await;
    assert_eq!(beta, format!("Project Beta (beta) is started at {at}\n"));

    let which = format!(
        "multiple projects already share {at}: alpha, beta — pass --new --harness <harness> to create another \
         project here, or use --project <slug>"
    );
    for (cwd, args) in [
        (outside, &["project", "add", at][..]),
        (dir, &["project", "add"][..]),
        (outside, &["project", "add", at, "--harness", "mcp-idle"][..]),
    ] {
        let why = shared.refused(cwd, args).await;
        assert!(why.contains(&which), "{args:?}: {why}");
    }
    assert_eq!(
        shared.ok(outside, &["project", "list"]).await,
        format!(
            "alpha  Alpha  {at}\nbeta  Beta  {at}\n\
             Projects that share a folder are told apart by short name: pass --project <slug>.\n"
        )
    );

    let docs = dir.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    let tie = tie(at, "alpha, beta");
    for (cwd, args) in [
        (dir, &["board"][..]),
        (docs.as_path(), &["task", "new", "Unmeant", "--brief", "Nobody's."][..]),
        (outside, &["--project", at, "task", "new", "Unmeant", "--brief", "Nobody's."][..]),
        (outside, &["--project", "./proj", "board"][..]),
    ] {
        let why = shared.refused(cwd, args).await;
        assert!(why.contains(&tie), "{args:?}: {why}");
    }
    for slug in ["alpha", "beta"] {
        assert!(shared.board(slug).await.tasks.is_empty(), "{slug}: a refused call did nothing");
    }

    for slug in ["alpha", "beta"] {
        let title = format!("For {slug}");
        shared.ok(dir, &["--project", slug, "task", "new", &title, "--brief", "Its own."]).await;
    }
    for slug in ["alpha", "beta"] {
        let board = shared.board(slug).await;
        assert_eq!(board.project.slug, slug);
        let titles: Vec<String> = board.tasks.into_iter().map(|task| task.title).collect();
        assert_eq!(titles, [format!("For {slug}")], "{slug}");
    }

    let sub = dir.join("sub");
    std::fs::create_dir_all(sub.join("deep")).unwrap();
    let gamma = shared
        .ok(outside, &["project", "add", sub.to_str().unwrap(), "--name", "Gamma", "--harness", "mcp-idle"])
        .await;
    assert_eq!(gamma, format!("Project Gamma (gamma) is started at {}\n", sub.display()));
    for cwd in [sub.clone(), sub.join("deep")] {
        assert_eq!(shared.board_from(&cwd, &[]).await.project.slug, "gamma", "{}", cwd.display());
    }
    assert!(shared.refused(dir, &["board"]).await.contains(&tie));
}

/// `MPSF-A2`/`MPSF-A4`: two projects in one folder, each with a Chief and a `w1`. Each Chief,
/// from that folder, on the command line or over `cf4 mcp`, and even naming the other project,
/// works on its own board alone, and is offered no tool to add or remove a project and may add
/// none; each `w1` reads and finishes its own board's task alone. The person's `cf4 mcp` there
/// names neither. Removing alpha ends alpha's grants and launches, and leaves beta, its team and
/// the folder as they were: the folder then names beta.
#[tokio::test]
async fn two_projects_in_one_folder_with_the_same_team_never_reach_each_other() {
    let shared = Shared::new().await;
    let (dir, at) = (shared.dir.as_path(), shared.at());
    shared.ok(dir, &["project", "add", "--name", "Alpha", "--harness", "mcp-idle"]).await;
    shared.ok(dir, &["project", "add", "--new", "--name", "Beta", "--harness", "mcp-idle"]).await;
    let mut chiefs = Vec::new();
    for slug in ["alpha", "beta"] {
        shared.ok(dir, &["--project", slug, "team", "add", "w1", "--harness", "cli-idle"]).await;
        chiefs.push(shared.host.live_grant(slug, "chief", None).await);
    }
    assert_ne!(chiefs[0], chiefs[1]);
    let alpha_chief = [("CF4_MEMBER", chiefs[0].as_str()), ("CF4_ROLE", "chief")];
    let beta_chief = [("CF4_MEMBER", chiefs[1].as_str()), ("CF4_ROLE", "chief")];

    // Alpha's Chief on the command line, from the shared folder, even naming beta: what it writes
    // lands on alpha (beta's one task is its own Chief's, below), and the board it reads is alpha's.
    let new = ["--project", "beta", "task", "new", "Alpha work", "--brief", "Alpha only.", "--tier", "standard"];
    let (code, _, err) = shared.cf4_with(dir, &alpha_chief, &new, "").await;
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = shared.cf4_with(dir, &alpha_chief, &["--json", "board"], "").await;
    assert_eq!(code, 0, "{err}");
    let BoardReply::Board { board } = serde_json::from_str(&out).unwrap() else { panic!("{out}") };
    assert_eq!(board.project.slug, "alpha");
    let sneaky = ["project", "add", "--new", "--name", "Sneaky", "--harness", "mcp-idle"];
    let (code, _, why) = shared.cf4_with(dir, &alpha_chief, &sneaky, "").await;
    assert!(code == 1 && why.contains("only the person may start a project"), "{code}: {why}");
    assert_eq!(shared.ok(dir, &["project", "list"]).await.lines().filter(|line| line.contains(at)).count(), 2);

    // Beta's Chief over MCP, from the same folder.
    let (tools, results) = shared
        .mcp(
            &beta_chief,
            &[
                ("task_new", json!({"title": "Beta work", "brief": "Beta only.", "tier": "standard"})),
                ("board_show", json!({})),
            ],
        )
        .await;
    assert!(tools.contains(&"task_new".to_owned()), "{tools:?}");
    assert!(!tools.iter().any(|tool| tool.starts_with("project")), "{tools:?}");
    assert!(!text_of(&results[0]).1, "{}", results[0]);
    let (board, failed) = text_of(&results[1]);
    assert!(!failed && board.contains("Beta work") && !board.contains("Alpha work"), "{board}");

    let (alpha_task, alpha_id) = shared.only_task("alpha").await;
    let (beta_task, beta_id) = shared.only_task("beta").await;
    assert_eq!((alpha_task.title.as_str(), beta_task.title.as_str()), ("Alpha work", "Beta work"));
    assert_eq!((alpha_task.assignee.as_deref(), beta_task.assignee.as_deref()), (Some("w1"), Some("w1")));

    // Each `w1` in a terminal of its own project's, for its own board's task.
    let alpha_w1 = shared.host.live_grant("alpha", "w1", Some(alpha_id)).await;
    let beta_w1 = shared.host.live_grant("beta", "w1", Some(beta_id)).await;
    let (_, results) = shared
        .mcp(
            &[("CF4_MEMBER", alpha_w1.as_str()), ("CF4_ROLE", "worker")],
            &[("inbox_read", json!({})), ("task_finish", json!({"result": "Alpha done."}))],
        )
        .await;
    let (inbox, failed) = text_of(&results[0]);
    assert!(!failed && inbox.contains("Alpha only.") && !inbox.contains("Beta only."), "{inbox}");
    assert!(!text_of(&results[1]).1, "{}", results[1]);
    let beta_w1 = [("CF4_MEMBER", beta_w1.as_str()), ("CF4_ROLE", "worker")];
    let (code, inbox, err) = shared.cf4_with(dir, &beta_w1, &["inbox"], "").await;
    assert!(code == 0 && inbox.contains("Beta only.") && !inbox.contains("Alpha only."), "{err}{inbox}");
    let (code, _, err) = shared.cf4_with(dir, &beta_w1, &["task", "finish", "Beta done."], "").await;
    assert_eq!(code, 0, "{err}");
    for (slug, task, result) in [("alpha", &alpha_task, "Alpha done."), ("beta", &beta_task, "Beta done.")] {
        // `--json board` leaves results out: `task show` reads one.
        let shown = shared.ok(dir, &["--project", slug, "--json", "task", "show", &task.id]).await;
        let BoardReply::Task { task } = serde_json::from_str(&shown).unwrap() else { panic!("{shown}") };
        assert_eq!((task.state, task.result.as_deref()), (TaskState::Done, Some(result)), "{slug}");
    }

    // The person's own `cf4 mcp` in the shared folder names neither.
    let (_, results) = shared.mcp(&[("CF4_ROLE", "chief")], &[("board_show", json!({}))]).await;
    let (why, failed) = text_of(&results[0]);
    assert!(failed && why.contains(&tie(at, "alpha, beta")), "{why}");

    shared.ok(dir, &["--project", "alpha", "project", "remove"]).await;
    let (code, out, _) = shared.cf4_with(dir, &alpha_chief, &["board"], "").await;
    assert_ne!(code, 0, "alpha's Chief reaches nothing once alpha is gone: {out}");
    let alpha_launches = shared.host.home.join("launches").join("alpha");
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    while alpha_launches.exists() {
        assert!(tokio::time::Instant::now() < until, "{} is left", alpha_launches.display());
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(std::fs::read_to_string(dir.join("kept.txt")).unwrap(), KEPT);
    let board = shared.board_from(dir, &[]).await;
    assert_eq!(board.project.slug, "beta");
    let names: Vec<&str> = board.members.iter().map(|member| member.name.as_str()).collect();
    assert_eq!(names, ["chief", "w1"]);
    assert!(board.members.iter().any(|member| member.name == "chief" && member.running), "{board:?}");
    let (_, results) = shared.mcp(&beta_chief, &[("board_show", json!({}))]).await;
    let (board, failed) = text_of(&results[0]);
    assert!(!failed && board.contains("Beta work"), "{board}");
}

/// A thread is started from the folder of its project alone, forked with what is asked, and listed under
/// that project. From then on the folder names neither of the two.
#[tokio::test]
async fn a_thread_is_started_from_its_projects_folder_and_listed_under_the_project() {
    let shared = Shared::new().await;
    let (dir, at) = (shared.dir.as_path(), shared.at());
    shared.ok(dir, &["project", "add", "--name", "Site", "--harness", "mcp-idle"]).await;
    assert_eq!(
        shared.ok(dir, &["project", "thread", "Billing", "--fork", "--description", "Invoices first"]).await,
        format!("Project Site / Billing (site-billing) is started at {at}\n")
    );
    assert_eq!(
        shared.ok(dir, &["project", "list"]).await,
        format!(
            "site  Site  {at}\nsite-billing  Site / Billing  {at}  Invoices first  [forked from site]\n\
             Projects that share a folder are told apart by short name: pass --project <slug>.\n"
        )
    );
    let thread = shared.board("site-billing").await;
    assert_eq!(
        thread.members.iter().map(|one| (one.name.as_str(), one.running)).collect::<Vec<_>>(),
        [("chief", true)]
    );
    let why = shared.refused(dir, &["project", "thread", "Search"]).await;
    assert!(why.contains(&tie(at, "site, site-billing")), "{why}");
}
