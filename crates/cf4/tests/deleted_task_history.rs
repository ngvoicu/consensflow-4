#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `m-3480`: a task deleted, alone (`cf4 task delete`) or with every finished one (`cf4 task
//! delete-finished`), keeps its log, through the real `cf4` and `cf4 mcp` against a real
//! `HostServer` and SQLite store: the log by the task (`cf4 messages --all --task`,
//! `messages_log`), a message at a time (`--before`/`--limit`), and one message by its id
//! (`cf4 history --message`, `history`) read as they did before, the Chief's approval among them,
//! its text naming no task. Nothing about the task is brought again, and another project's log
//! by the same id, and a sibling Counsel's message, stay out of it.

use cf_host::HostClient;
use cf_proto::{BoardCall, MemberRole, Tier};
use serde_json::{json, Value};

#[path = "common/mini_host.rs"]
mod mini_host;
use mini_host::{board_call, start_project, MiniHost};

const APPROVAL: &str = "Approved. Proceed with the change.";

/// A project on its own host with a Chief, a worker and two Counsel, each standing member
/// started; and a second project, in a folder of its own, with a task of its own.
struct Team {
    host: MiniHost,
    slug: String,
    other: String,
    chief: String,
    counsel: String,
}

impl Team {
    async fn new() -> Self {
        let host = MiniHost::start().await;
        let (client, _) = HostClient::connect(&host.socket, "person").await.unwrap();
        let other_dir = host.project_dir.with_file_name("other");
        std::fs::create_dir_all(&other_dir).unwrap();
        let members = [
            ("chief", MemberRole::Chief, None, "mcp-idle"),
            ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-idle"),
            ("c1", MemberRole::Counsel, None, "mcp-idle"),
            ("c2", MemberRole::Counsel, None, "cli-idle"),
        ];
        let slug = start_project(&client, &host.project_dir, "History", &members).await;
        let other = start_project(&client, &other_dir, "Other", &members[..1]).await;
        let mut grants = Vec::new();
        for (name, role, ..) in members {
            if !role.takes_tasks() {
                board_call(&client, None, Some(&slug), BoardCall::MemberStart { name: name.to_owned() }).await;
                grants.push(host.live_grant(&slug, name, None).await);
            }
        }
        let [chief, counsel, _] = <[String; 3]>::try_from(grants).unwrap();
        Self { host, slug, other, chief, counsel }
    }

    /// `cf4 <args>` in this project, as the person (`as_` none) or as a member's terminal (its
    /// grant and role): it must succeed, and this is what it printed.
    async fn ok(&self, as_: Option<(&str, &str)>, args: &[&str]) -> String {
        let (code, out, err) = self.cli(as_, args).await;
        assert_eq!(code, 0, "cf4 {args:?}: {err}");
        out
    }

    async fn cli(&self, as_: Option<(&str, &str)>, args: &[&str]) -> (u8, String, String) {
        let env: Vec<(&str, &str)> =
            as_.map(|(grant, role)| vec![("CF4_MEMBER", grant), ("CF4_ROLE", role)]).unwrap_or_default();
        let args: Vec<&str> = ["--project", self.slug.as_str()].into_iter().chain(args.iter().copied()).collect();
        self.host.run_cf4(&args, &env, "").await
    }

    /// Each of `calls` (tool, arguments) through `cf4 mcp` as the first Counsel's terminal: the
    /// text of each result, in order.
    async fn counsel_mcp(&self, calls: &[(&str, Value)]) -> Vec<String> {
        let mut lines =
            vec![json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})];
        for (n, (name, arguments)) in calls.iter().enumerate() {
            lines.push(
                json!({"jsonrpc":"2.0","id":n + 1,"method":"tools/call","params":{"name":name,"arguments":arguments}}),
            );
        }
        let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let env = [("CF4_MEMBER", self.counsel.as_str()), ("CF4_ROLE", "counsel")];
        let (code, out, err) = self.host.run_cf4(&["mcp"], &env, &input).await;
        assert_eq!(code, 0, "cf4 mcp: {err}");
        let replies: Vec<Value> = out.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(replies.len(), calls.len() + 1, "{out}");
        replies[1..]
            .iter()
            .map(|reply| {
                assert_eq!(reply["result"]["isError"], json!(false), "{reply}");
                reply["result"]["content"][0]["text"].as_str().unwrap().to_owned()
            })
            .collect()
    }
}

/// The `m-<n>` of the first message `text` heads with `kind` (`cf4`'s `m-<n> · <kind> from …`).
fn id_of(text: &str, kind: &str) -> String {
    let heading = format!(" · {kind} from ");
    let line = text.lines().find(|line| line.contains(&heading)).unwrap_or_else(|| panic!("no {kind} in {text}"));
    line.split(" · ").next().unwrap().to_owned()
}

/// What each reader is shown of T-1, the same before and after it is deleted: by the person and
/// by Counsel on the command line, by Counsel through MCP; whole, a message at a time, and the
/// approval read by its id.
async fn the_log_of_t1(team: &Team, approval: &str, result: &str) -> Vec<String> {
    let counsel = Some((team.counsel.as_str(), "counsel"));
    let mut shown = Vec::new();
    for as_ in [None, counsel] {
        shown.push(team.ok(as_, &["messages", "--all", "--task", "T-1"]).await);
        shown.push(team.ok(as_, &["messages", "--all", "--task", "T-1", "--limit", "1"]).await);
        shown.push(team.ok(as_, &["messages", "--all", "--task", "T-1", "--before", result, "--limit", "1"]).await);
    }
    shown.push(team.ok(None, &["history", "--message", approval]).await);
    shown.push(team.ok(counsel, &["history", "--message", approval, "--of", "chief"]).await);
    shown.extend(
        team.counsel_mcp(&[
            ("messages_log", json!({"task_id": "T-1"})),
            ("messages_log", json!({"task_id": "T-1", "limit": 1})),
            ("messages_log", json!({"task_id": "T-1", "before_id": result, "limit": 1})),
            ("history", json!({"message_id": approval, "of": "chief"})),
        ])
        .await,
    );
    shown
}

async fn a_deleted_task_keeps_its_log(with_every_finished: bool) {
    let team = Team::new().await;
    let chief = Some((team.chief.as_str(), "chief"));
    let given =
        team.ok(chief, &["task", "new", "Review", "--brief", "Ask before proceeding", "--tier", "standard"]).await;
    assert!(given.contains("T-1"), "{given}");
    let w1 = team.host.live_grant(&team.slug, "w1", Some(1)).await;
    let w1 = Some((w1.as_str(), "worker"));
    team.ok(w1, &["inbox"]).await;
    // Its terminal reads once a turn, and the stand-in's turn never ends: it asks, and finishes
    // before the Chief's approval comes, which the Chief gives before it accepts.
    team.ok(w1, &["ask", "May I proceed?"]).await;
    team.ok(w1, &["task", "finish", "Review complete"]).await;
    let asked = team.ok(chief, &["inbox"]).await;
    let question = id_of(&asked, "question");
    team.ok(chief, &["answer", &question, APPROVAL]).await;
    team.ok(chief, &["task", "accept", "T-1"]).await;
    // The other project's own T-2, and a message to the second Counsel the first never reads.
    let elsewhere = ["--project", &team.other, "task", "new", "Elsewhere", "--brief", "x"];
    assert_eq!(team.host.run_cf4(&elsewhere, &[], "").await.0, 0);
    team.ok(None, &["say", "c2", "Sibling only"]).await;

    let log = team.ok(None, &["messages", "--all", "--task", "T-1"]).await;
    let approval = id_of(&log, "answer");
    let result = id_of(&log, "result");
    assert!(log.contains(&format!("{approval} · answer from chief to w1 · T-1 · read\n{APPROVAL}")), "{log}");
    assert!(log.contains(&format!("{question} · question from w1 to chief · T-1")), "{log}");
    assert!(log.contains("Review complete"), "{log}");
    let was = the_log_of_t1(&team, &approval, &result).await;
    for shown in &was {
        assert!(!shown.contains("Sibling only") && shown.contains("T-1"), "{shown}");
    }
    assert!(was[8].contains(APPROVAL) && was[8].contains(&approval), "MCP's log by T-1: {}", was[8]);
    let whole = team.ok(None, &["messages", "--all"]).await;
    assert!(whole.contains("Sibling only"), "the person reads every message: {whole}");

    if with_every_finished {
        team.ok(None, &["task", "delete-finished"]).await;
    } else {
        team.ok(None, &["task", "delete", "T-1"]).await;
    }

    let board = team.ok(None, &["board"]).await;
    assert!(!board.contains("Review"), "deleted tasks stay off the board: {board}");
    // Deleting T-1 marks its remaining unread result (`m-3`) read so it is never delivered again,
    // while preserving every message's ID, headers, order, and body verbatim.
    let unread_result = format!("{result} · result from w1 to chief · T-1 · unread");
    let read_result = format!("{result} · result from w1 to chief · T-1 · read");
    assert!(whole.contains(&unread_result), "result should be unread before delete:\n{whole}");
    let expected_after: Vec<String> = was.iter().map(|s| s.replace(&unread_result, &read_result)).collect();
    assert_eq!(the_log_of_t1(&team, &approval, &result).await, expected_after);
    assert_eq!(team.ok(None, &["messages", "--all"]).await, whole.replace(&unread_result, &read_result));
    let elsewhere = team.host.run_cf4(&["--project", &team.other, "messages", "--all", "--task", "T-1"], &[], "").await;
    assert_eq!((elsewhere.0, elsewhere.1.as_str()), (0, "No messages matched task T-1.\n"), "{}", elsewhere.2);
    // Not on the board: the person is pointed at its log.
    let (code, _, err) = team.cli(None, &["task", "show", "T-1"]).await;
    assert!(code != 0 && err.contains("in the project's message log: read it by task T-1"), "{err}");
    // Nothing about it is brought again, nor answered; the worker's pass for it went with it.
    let (code, _, err) = team.cli(w1, &["inbox"]).await;
    assert!(code != 0 && err.contains("no team member holds this pass"), "{err}");
    let store = cf_ledger::Ledger::open_beside_its_host(&team.host.ledger_path).unwrap();
    let project = store.project_by_slug(&team.slug).unwrap().unwrap();
    for member in store.members(project.id).unwrap() {
        let unread = store.unread_for_member(member.id).unwrap();
        let about_t1 = |id| store.history_message(id).unwrap().unwrap().task_id == Some(1);
        assert!(!unread.iter().any(|m| about_t1(m.id)), "{}: {unread:?}", member.name);
    }
    assert!(!team.ok(chief, &["inbox"]).await.contains("T-1"));
    let (code, _, err) = team.cli(chief, &["answer", &question, "Late reply"]).await;
    assert!(code != 0, "{err}");
    team.host.stop().await;
}

#[tokio::test]
async fn a_task_deleted_alone_keeps_its_log() {
    a_deleted_task_keeps_its_log(false).await;
}

#[tokio::test]
async fn a_task_deleted_with_every_finished_one_keeps_its_log() {
    a_deleted_task_keeps_its_log(true).await;
}
