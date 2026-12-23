#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `board-commands-and-coordination` (`BCC-02`–`BCC-04`) through the real `cf4` and `cf4 mcp`,
//! against a real `HostServer` and SQLite ledger: the cancelled-prerequisite notice and the
//! `task_cancel` help, correcting a task's brief and needs before dispatch, and task detail that
//! explains a cancelled need with the next step its reader may take.

#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::time::Duration;

use cf_host::HostClient;
use cf_ledger::{Ledger, Party};
use cf_proto::{BoardCall, MemberRole, MessageKind, TaskState, Tier};
use serde_json::{json, Value};

#[path = "common/mini_host.rs"]
mod mini_host;
use mini_host::{board_call, start_project, Hire, MiniHost};

/// A project on its own host with a live terminal grant per standing seat.
struct Team {
    host: MiniHost,
    slug: String,
    grants: Vec<(String, String)>,
}

impl Team {
    async fn new(members: &[Hire<'_>]) -> Self {
        Self::on(MiniHost::start().await, members).await
    }

    /// As [`Self::new`], on `host`.
    async fn on(host: MiniHost, members: &[Hire<'_>]) -> Self {
        let (client, _) = HostClient::connect(&host.socket, "person").await.unwrap();
        let slug = start_project(&client, &host.project_dir, "BCC", members).await;
        let mut grants = Vec::new();
        for &(name, role, ..) in members {
            if !role.takes_tasks() {
                board_call(&client, None, Some(&slug), BoardCall::MemberStart { name: name.to_owned() }).await;
                grants.push((name.to_owned(), host.live_grant(&slug, name, None).await));
            }
        }
        Self { host, slug, grants }
    }

    fn grant(&self, name: &str) -> &str {
        &self.grants.iter().find(|(member, _)| member == name).unwrap().1
    }

    /// The grant of `name`'s terminal for task `task_id`, once it is up.
    async fn task_grant(&self, name: &str, task_id: i64) -> String {
        self.host.live_grant(&self.slug, name, Some(task_id)).await
    }

    fn ledger(&self) -> Ledger {
        Ledger::open_beside_its_host(&self.host.ledger_path).unwrap()
    }

    /// `cf4 <args>` as the person (`as_` none) or as a member's terminal (its grant and role).
    async fn cli(&self, as_: Option<(&str, &str)>, args: &[&str], stdin: &str) -> (u8, String, String) {
        let env: Vec<(&str, &str)> =
            as_.map(|(grant, role)| vec![("CF4_MEMBER", grant), ("CF4_ROLE", role)]).unwrap_or_default();
        self.host.run_cf4(args, &env, stdin).await
    }

    /// `cf4 <args>` that must succeed: its output.
    async fn ok(&self, as_: Option<(&str, &str)>, args: &[&str], stdin: &str) -> String {
        let (code, out, err) = self.cli(as_, args, stdin).await;
        assert_eq!(code, 0, "cf4 {args:?}: {err}");
        out
    }

    /// Each of `calls` (tool, arguments) through `cf4 mcp` as `grant`'s terminal of `role`: the
    /// result of each, in order.
    async fn mcp(&self, grant: &str, role: &str, calls: &[(&str, Value)]) -> Vec<Value> {
        let mut lines =
            vec![json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})];
        for (n, (name, arguments)) in calls.iter().enumerate() {
            lines.push(
                json!({"jsonrpc":"2.0","id":n + 1,"method":"tools/call","params":{"name":name,"arguments":arguments}}),
            );
        }
        let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let (code, out, err) = self.host.run_cf4(&["mcp"], &[("CF4_MEMBER", grant), ("CF4_ROLE", role)], &input).await;
        assert_eq!(code, 0, "cf4 mcp: {err}");
        let replies: Vec<Value> = out.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(replies.len(), calls.len() + 1, "{out}");
        replies.into_iter().skip(1).map(|reply| reply["result"].clone()).collect()
    }

    async fn mcp_tools(&self, grant: &str, role: &str) -> Vec<Value> {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
        let out = self.ok(Some((grant, role)), &["mcp"], &format!("{request}\n")).await;
        let mut reply: Value = serde_json::from_str(&out).unwrap();
        serde_json::from_value(reply["result"]["tools"].take()).unwrap()
    }

    /// How many times `member` was given task `task_id`.
    fn deliveries(&self, member: &str, task_id: i64) -> usize {
        let ledger = self.ledger();
        let project = ledger.project_by_slug(&self.slug).unwrap().unwrap();
        let to = ledger.member_by_name(project.id, member).unwrap().unwrap();
        ledger
            .messages_of(project.id)
            .unwrap()
            .iter()
            .filter(|m| m.to == Party::Member(to.id) && m.kind == MessageKind::Task && m.task_id == Some(task_id))
            .count()
    }

    fn task(&self, task_id: i64) -> (TaskState, String, Vec<i64>, Option<i64>) {
        let ledger = self.ledger();
        let task = ledger.task(task_id).unwrap().unwrap();
        (task.state, task.brief, ledger.task_dependencies_of(task_id).unwrap(), task.continue_from_task_id)
    }
}

/// The text of an MCP tool result, and whether it is an error.
fn text_of(result: &Value) -> (&str, bool) {
    (result["content"][0]["text"].as_str().unwrap(), result["isError"].as_bool().unwrap())
}

const STILL_NEEDED: &str = "T-1 was cancelled, but T-2 still needs it and will wait until cancelled or its \
                            dependencies are edited.";

/// `BCC-A2` and `BCC-A3` on the command line: the owner is told truthfully that T-2 still needs
/// the cancelled T-1; reassigning T-2 does not release it. Its brief and needs are corrected
/// (inline, `-` and `--file`), T-1 replaced with T-3: T-2 is given to w2 not while T-3 is
/// unfinished or done, but once T-3 is accepted, exactly once. `--needs none` lets a task go at once.
#[tokio::test]
async fn bcc_cli_corrects_a_task_blocked_on_a_cancelled_need_and_it_goes_once() {
    let team = Team::new(&[
        ("chief", MemberRole::Chief, None, "mcp-idle"),
        ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-idle"),
        ("w2", MemberRole::Worker, Some(Tier::Complex), "cli-idle"),
        ("w3", MemberRole::Worker, Some(Tier::Light), "cli-idle"),
    ])
    .await;
    let chief = Some((team.grant("chief"), "chief"));
    team.ok(chief, &["task", "new", "Needed", "--brief", "First.", "--tier", "standard"], "").await;
    let out =
        team.ok(chief, &["task", "new", "Depends", "--brief", "Old.", "--tier", "light", "--needs", "T-1"], "").await;
    assert!(out.contains("T-2  in line  the light workers"), "{out}");
    team.ok(chief, &["task", "cancel", "T-1"], "").await;
    let inbox = team.ok(chief, &["inbox"], "").await;
    assert!(inbox.contains(STILL_NEEDED) && !inbox.contains("reassigned"), "{inbox}");
    // The Chief owns T-2: shown how to go on, on both channels.
    let reason = "\nT-1 was cancelled, and T-2 cannot start while it still needs it.\n";
    let shown = team.ok(chief, &["task", "show", "T-2"], "").await;
    assert!(shown.contains(&format!("{reason}To go on without it: cf4 task edit T-2 --needs none")), "{shown}");
    let shown = team.mcp(team.grant("chief"), "chief", &[("task_show", json!({"task_id": "T-2"}))]).await;
    let (text, _) = text_of(&shown[0]);
    assert!(
        text.contains(&format!(
            "{reason}To go on without it: call `task_edit` with `task_id: \"T-2\"` and `needs: []`"
        )),
        "{text}"
    );
    // Reassigned to w2, free: it moves, and is still held by T-1.
    let out = team.ok(None, &["task", "assign", "T-2", "--tier", "complex"], "").await;
    assert!(
        out.contains("T-2  in line  the complex workers") && out.contains("T-1 was cancelled, and T-2 cannot start"),
        "{out}"
    );
    assert_eq!((team.task(2).0, team.deliveries("w2", 2)), (TaskState::Lined, 0));
    team.ok(chief, &["task", "new", "Replacement", "--brief", "Instead.", "--tier", "standard"], "").await;

    let out = team.ok(chief, &["task", "edit", "T-2", "--brief", "New.", "--needs", "T-3"], "").await;
    assert_eq!(out, "T-2  in line  the complex workers  Depends  (needs T-3)\nNeeds: T-3\nIt waits on T-3, then goes to the complex worker slot.\n");
    assert_eq!(team.task(2), (TaskState::Lined, "New.".to_owned(), vec![3], None));
    // The person, by `-` and by `--file`; a brief alone leaves the needs as they are.
    team.ok(None, &["task", "edit", "T-2", "--brief", "-"], "Piped brief.\n").await;
    assert_eq!(team.task(2).1, "Piped brief.");
    std::fs::write(team.host.project_dir.join("brief.md"), "From a file.\n").unwrap();
    team.ok(None, &["task", "edit", "T-2", "--file", "brief.md"], "").await;
    assert_eq!(team.task(2), (TaskState::Lined, "From a file.".to_owned(), vec![3], None));
    // Nothing to edit, a cancelled need: refused, nothing changed.
    let (code, _, err) = team.cli(chief, &["task", "edit", "T-2"], "").await;
    assert!(code != 0 && err.contains("say what to edit"), "{err}");
    let (code, _, err) = team.cli(chief, &["task", "edit", "T-2", "--needs", "T-1"], "").await;
    assert!(code != 0 && err.contains("T-1 is cancelled and cannot be a prerequisite for T-2"), "{err}");
    assert_eq!(team.task(2), (TaskState::Lined, "From a file.".to_owned(), vec![3], None));

    // T-3 unfinished, then done: T-2 is given nothing. Accepted: T-2 goes, once.
    let w1 = team.task_grant("w1", 3).await;
    team.ok(Some((&w1, "worker")), &["inbox"], "").await;
    team.ok(Some((&w1, "worker")), &["task", "finish", "Replaced."], "").await;
    assert_eq!((team.task(3).0, team.task(2).0, team.deliveries("w2", 2)), (TaskState::Done, TaskState::Lined, 0));
    team.ok(chief, &["task", "accept", "T-3"], "").await;
    assert_eq!((team.task(2).0, team.deliveries("w2", 2)), (TaskState::Queued, 1));
    let w2 = team.task_grant("w2", 2).await;
    let brief = team.ok(Some((&w2, "worker")), &["inbox"], "").await;
    assert!(brief.contains("From a file."), "{brief}");

    // `--needs none`: T-5, waiting in w1's line on a cancelled T-4, goes at once, once.
    team.ok(chief, &["task", "new", "Needed too", "--brief", "x"], "").await;
    team.ok(chief, &["task", "new", "Depends too", "--brief", "y", "--tier", "standard", "--needs", "T-4"], "").await;
    team.ok(chief, &["task", "cancel", "T-4"], "").await;
    team.ok(chief, &["task", "edit", "T-5", "--needs", "none"], "").await;
    assert_eq!((team.task(5).0, team.task(5).2, team.deliveries("w1", 5)), (TaskState::Queued, vec![], 1));
    // Its terminal comes up: the host was woken by the edit.
    let w1_t5 = team.task_grant("w1", 5).await;
    assert!(team.ok(Some((&w1_t5, "worker")), &["inbox"], "").await.contains("Depends too"));
    team.host.stop().await;
}

/// The Chief can edit dependencies via MCP. Counsel cannot change them on either channel.
#[tokio::test]
async fn bcc_mcp_corrects_a_task_as_the_cli_does_and_refuses_alike() {
    let team = Team::new(&[
        ("chief", MemberRole::Chief, None, "mcp-idle"),
        ("c1", MemberRole::Counsel, None, "cli-idle"),
        ("w1", MemberRole::Worker, Some(Tier::Standard), "mcp-idle"),
        ("w2", MemberRole::Worker, Some(Tier::Complex), "mcp-idle"),
    ])
    .await;
    let chief = team.grant("chief").to_owned();
    let results = team
        .mcp(
            &chief,
            "chief",
            &[
                ("task_new", json!({"title": "Needed", "brief": "x"})),
                ("task_new", json!({"title": "Depends", "brief": "Old.", "tier": "complex", "needs": ["T-1"]})),
                ("task_cancel", json!({"task_id": "T-1"})),
                ("task_new", json!({"title": "Replacement", "brief": "Instead.", "tier": "standard"})),
                ("task_show", json!({"task_id": "T-2"})),
                ("task_edit", json!({"task_id": "T-2", "brief": "New.", "needs": ["T-3"]})),
                ("task_edit", json!({"task_id": "T-2", "brief": "Brief alone."})),
                ("task_edit", json!({"task_id": "T-2"})),
            ],
        )
        .await;
    for (n, result) in results.iter().enumerate().take(7) {
        assert!(!text_of(result).1, "call {n}: {result}");
    }
    let (shown, _) = text_of(&results[4]);
    assert!(
        shown.contains("T-1 was cancelled, and T-2 cannot start while it still needs it.\nTo go on without it: call `task_edit` with `task_id: \"T-2\"` and `needs: []`"),
        "{shown}"
    );
    assert_eq!(
        text_of(&results[5]).0,
        "T-2  in line  the complex workers  Depends  (needs T-3)\nNeeds: T-3\nIt waits on T-3, then goes to the complex worker slot.\n"
    );
    assert_eq!(results[7]["isError"], true);
    assert_eq!(results[7]["_meta"]["errorCode"], "MISSING_ARGUMENT", "{}", results[7]);
    assert_eq!(team.task(2), (TaskState::Lined, "Brief alone.".to_owned(), vec![3], None));
    assert_eq!(team.deliveries("w2", 2), 0);

    let counsel = team.grant("c1");
    let (code, _, err) = team.cli(Some((counsel, "counsel")), &["task", "edit", "T-2", "--needs", "none"], "").await;
    assert_ne!(code, 0, "{err}");
    let refused = team.mcp(counsel, "counsel", &[("task_edit", json!({"task_id":"T-2","needs":[]}))]).await;
    assert_eq!(refused[0]["_meta"]["errorCode"], "UNKNOWN_TOOL", "{}", refused[0]);
    assert_eq!(team.task(2), (TaskState::Lined, "Brief alone.".to_owned(), vec![3], None));

    // `needs: []`: T-2 goes to w2 at once, once; the warning about T-1 is retired.
    let cleared = team.mcp(&chief, "chief", &[("task_edit", json!({"task_id": "T-2", "needs": []}))]).await;
    assert!(!text_of(&cleared[0]).1, "{}", cleared[0]);
    assert_eq!((team.task(2).0, team.task(2).2, team.deliveries("w2", 2)), (TaskState::Queued, vec![], 1));
    let inbox = team.ok(Some((&chief, "chief")), &["inbox"], "").await;
    assert!(!inbox.contains("still needs it"), "{inbox}");
    team.host.stop().await;
}

/// The user and Chief can resolve blocked needs. Other readers get no edit instructions.
#[tokio::test]
async fn bcc_task_show_explains_a_cancelled_need_for_each_reader_on_both_channels() {
    let team = Team::new(&[
        ("chief", MemberRole::Chief, None, "mcp-idle"),
        ("counsel", MemberRole::Counsel, None, "mcp-idle"),
        ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-idle"),
        ("w2", MemberRole::Worker, Some(Tier::Complex), "cli-idle"),
    ])
    .await;
    let chief = Some((team.grant("chief"), "chief"));
    team.ok(chief, &["task", "new", "Needed", "--brief", "x"], "").await;
    team.ok(chief, &["task", "new", "Depends", "--brief", "The brief.", "--tier", "complex", "--needs", "T-1"], "")
        .await;
    team.ok(chief, &["task", "new", "Busy", "--brief", "z", "--tier", "standard"], "").await;
    team.ok(chief, &["task", "cancel", "T-1"], "").await;
    // Its owner is told, in the new words.
    let inbox = team.ok(chief, &["inbox"], "").await;
    assert!(inbox.contains(STILL_NEEDED), "{inbox}");
    // A draft of Counsel's about T-2, waiting for the person: never shown by `task show`.
    let counsel = Some((team.grant("counsel"), "counsel"));
    team.ok(counsel, &["say", "chief", "COUNSEL DRAFT about T-2"], "").await;
    let w1 = team.task_grant("w1", 3).await;

    let reason = "\nT-1 was cancelled, and T-2 cannot start while it still needs it.\n";
    let show = ["task", "show", "T-2"];
    let shown = team.ok(None, &show, "").await;
    assert!(
        shown.contains(&format!(
            "{reason}To go on without it: cf4 task edit T-2 --needs none (name a replacement in --needs too, if one \
             is needed). Or cancel T-2: cf4 task cancel T-2.\n"
        )),
        "person: {shown}"
    );
    let shown = team.ok(chief, &show, "").await;
    assert!(shown.contains(&format!("{reason}To go on without it: cf4 task edit T-2 --needs none")), "chief: {shown}");
    let not_theirs = format!("{reason}The Chief or the user may edit its needs or cancel it.\n");
    let others = [(team.grant("counsel"), "counsel"), (w1.as_str(), "worker")];
    for (grant, role) in others {
        let shown = team.ok(Some((grant, role)), &show, "").await;
        assert!(shown.contains(&not_theirs), "{role}: {shown}");
        assert!(!shown.contains("task edit") && !shown.contains("task cancel"), "{role}: {shown}");
    }

    // The same through `cf4 mcp`, in its words.
    let ask = [("task_show", json!({"task_id": "T-2"}))];
    let shown = team.mcp(team.grant("chief"), "chief", &ask).await[0].clone();
    assert!(text_of(&shown).0.contains("To go on without it: call `task_edit` with `task_id: \"T-2\"`"), "{shown}");
    for (grant, role) in others {
        let shown = team.mcp(grant, role, &ask).await[0].clone();
        let (text, is_error) = text_of(&shown);
        assert!(!is_error && text.contains(&not_theirs), "{role}: {text}");
        assert!(!text.contains("task_edit") && !text.contains("task_cancel"), "{role}: {text}");
    }

    // No draft anywhere it is shown; the board says nothing of the cancelled need, and its JSON
    // names no owner.
    for (grant, role) in [(team.grant("chief"), "chief"), (team.grant("counsel"), "counsel")] {
        assert!(!team.ok(Some((grant, role)), &show, "").await.contains("COUNSEL DRAFT"), "{role}");
    }
    assert!(!team.ok(None, &show, "").await.contains("COUNSEL DRAFT"));
    let board = team.ok(None, &["board"], "").await;
    assert!(!board.contains("was cancelled") && !board.contains("task edit"), "{board}");
    let json_board = team.ok(None, &["--json", "board"], "").await;
    assert!(!json_board.contains("\"owner\"") && !json_board.contains("callerOwns"), "{json_board}");

    // `task_cancel` help, alike on the command line and on MCP.
    let usage = team.ok(None, &["help"], "").await.split_whitespace().collect::<Vec<_>>().join(" ");
    let tools = team.mcp_tools(team.grant("chief"), "chief").await;
    let cancel = tools.iter().find(|t| t["name"] == "task_cancel").unwrap();
    for text in [usage.as_str(), cancel["description"].as_str().unwrap()] {
        assert!(text.contains("reassigning that task does not release it"), "{text}");
    }
    team.host.stop().await;
}

/// Stand-in harness whose binary does not exist so `START_TRIES` exhausts immediately.
#[cfg(unix)]
struct FailingHarness(&'static str);

#[cfg(unix)]
impl cf_harness::Harness for FailingHarness {
    fn id(&self) -> &'static str {
        self.0
    }

    fn meta(&self) -> cf_harness::HarnessMeta {
        mini_host::sh_meta(self.0, false)
    }

    fn flags(&self) -> &'static [cf_harness::Flag] {
        &[]
    }

    fn launch(&self, _launch: &cf_harness::MemberLaunch<'_>) -> cf_harness::LaunchSpec {
        cf_harness::LaunchSpec {
            program: "cf4-test-not-installed".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
            files: Vec::new(),
            door: cf_harness::DeliveryDoor::TypedLine { enter_after_ms: 50 },
            status: cf_harness::StatusSource { settle_ms: 50, first_turn_within_ms: 0, passive_permission_block: None },
            briefed: true,
            conversation: cf_harness::Named::NotKept,
        }
    }
}

/// Stand-in harness with a live terminal that reports `idle` and uses a `File` delivery door
/// that never unlinks the file, so real `Telling` reaches `Hold::DoorNotTaken` (`GaveUp::Stuck`).
#[cfg(unix)]
struct StuckDoorHarness(&'static str);

#[cfg(unix)]
impl cf_harness::Harness for StuckDoorHarness {
    fn id(&self) -> &'static str {
        self.0
    }

    fn meta(&self) -> cf_harness::HarnessMeta {
        mini_host::sh_meta(self.0, false)
    }

    fn flags(&self) -> &'static [cf_harness::Flag] {
        &[]
    }

    fn launch(&self, launch: &cf_harness::MemberLaunch<'_>) -> cf_harness::LaunchSpec {
        let grant_file = launch.launch_dir.join("grant.txt");
        let door_file = launch.launch_dir.join("door.txt");
        let grant =
            launch.agent_env.iter().find(|(k, _)| k == "CF4_MEMBER").map(|(_, v)| v.clone()).unwrap_or_default();
        let mut env = launch.agent_env.to_vec();
        env.push(("TERM".to_owned(), "xterm-256color".to_owned()));
        cf_harness::LaunchSpec {
            program: "sh".to_owned(),
            args: vec![
                "-c".to_owned(),
                "printf '\\033]7501;state=idle\\007'; while IFS= read -r _; do :; done".to_owned(),
            ],
            env,
            files: vec![cf_harness::LaunchFile { path: grant_file, contents: grant }],
            door: cf_harness::DeliveryDoor::File { path: door_file },
            status: cf_harness::StatusSource { settle_ms: 50, first_turn_within_ms: 0, passive_permission_block: None },
            briefed: true,
            conversation: cf_harness::Named::NotKept,
        }
    }
}

/// Waits until `task_id` has been marked `told = true` with an unreached `Task` message in SQLite.
#[cfg(unix)]
async fn wait_exhausted(ledger_path: &Path, task_id: i64, timeout_secs: u64) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        let ledger = Ledger::open_beside_its_host(ledger_path).unwrap();
        let task = ledger.task(task_id).unwrap().unwrap();
        let unreached =
            ledger.task_instructions(task_id).unwrap().into_iter().any(|m| m.read_at_ms.is_none() && m.said_unreached);
        if task.told && unreached {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for T-{task_id} to exhaust");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Members cannot move a task, even with a valid terminal grant. Only the person
/// can turn this backlog item into a named assignment.
#[tokio::test]
async fn only_the_person_can_assign_tasks_on_a_board_with_every_role() {
    let members: Vec<Hire<'_>> = MemberRole::ALL
        .into_iter()
        .map(|role| (role.word(), role, role.takes_tasks().then_some(Tier::Standard), "mcp-idle"))
        .collect();
    let team = Team::new(&members).await;
    team.ok(None, &["task", "new", "Unassigned", "--brief", "Move me."], "").await;
    let (client, _) = HostClient::connect(&team.host.socket, "person").await.unwrap();
    let mut next = 2;
    for role in MemberRole::ALL {
        let name = role.word();
        let grant = if role.takes_tasks() {
            team.ok(
                None,
                &["task", "new", &format!("Start {name}"), "--brief", "Read.", "--role", name, "--tier", "standard"],
                "",
            )
            .await;
            let grant = team.task_grant(name, next).await;
            next += 1;
            grant
        } else {
            team.grant(name).to_owned()
        };
        let member = Some((grant.as_str(), name));
        let help = team.ok(member, &["help"], "").await;
        assert!(!help.contains("cf4 task assign"), "{name}: {help}");
        for args in [
            &["task", "assign", "T-1"][..],
            &["task", "assign", "T-1", "designer"],
            &["task", "assign", "T-1", "--role", "worker", "--tier", "standard"],
        ] {
            let (code, _, err) = team.cli(member, args, "").await;
            assert!(code != 0 && err.contains("only the user may assign or move a task"), "{name}: {err}");
        }
        let tools = team.mcp_tools(&grant, name).await;
        assert!(tools.iter().any(|t| t["name"] == "role_read"));
        assert!(!tools.iter().any(|t| t["name"] == "task_assign"), "{name}");
        let refused = team.mcp(&grant, name, &[("task_assign", json!({"task_id":"T-1","tier":"standard"}))]).await;
        assert!(text_of(&refused[0]).1, "{name}: {refused:?}");
        assert_eq!(refused[0]["_meta"]["errorCode"], "UNKNOWN_TOOL", "{name}: {refused:?}");
        // A forged RPC cannot bypass the command and tool restrictions.
        let call = BoardCall::TaskAssign {
            task_id: "T-1".to_owned(),
            member: None,
            role: Some(MemberRole::Designer),
            tier: Some(Tier::Standard),
        };
        let response = board_call(&client, Some(&grant), Some(&team.slug), call).await;
        let cf_proto::HostResponse::Error { code, message, .. } = response else {
            panic!("{name} could reassign work: {response:?}");
        };
        assert_eq!(code, "not-allowed", "{name}: {message}");
        assert!(message.contains("only the person may reassign tasks"), "{name}: {message}");
        assert_eq!(team.task(1).0, TaskState::Backlog);
    }
    team.ok(None, &["task", "assign", "T-1", "designer"], "").await;
    assert_eq!(team.task(1).0, TaskState::Lined);
    let ledger = team.ledger();
    let task = ledger.task(1).unwrap().unwrap();
    let designer = ledger.member_by_name(task.project_id, "designer").unwrap().unwrap();
    assert_eq!(task.assignee, Some(designer.id));
    team.host.stop().await;
}

/// The person can move both kinds of exhausted dispatch. Ordinary queued work stays put.
#[cfg(unix)]
#[tokio::test]
async fn person_reassigns_exhausted_unread_work_and_is_refused_for_ordinary_queued_work() {
    use std::sync::Arc;

    let harnesses: Vec<Arc<dyn cf_harness::Harness>> = vec![
        mini_host::IdleHarness::boxed("mcp-idle", true),
        mini_host::IdleHarness::boxed("cli-idle", false),
        Arc::new(FailingHarness("fail-start")),
        Arc::new(StuckDoorHarness("stuck-door")),
    ];
    let host = MiniHost::start_with_lines(tempfile::tempdir().unwrap(), harnesses).await;
    let members = [
        ("chief", MemberRole::Chief, None, "mcp-idle"),
        ("w-ok", MemberRole::Worker, Some(Tier::Standard), "cli-idle"),
        ("w-stuck", MemberRole::Worker, Some(Tier::Light), "stuck-door"),
        ("w-fail", MemberRole::Worker, Some(Tier::Critical), "fail-start"),
        ("w2", MemberRole::Worker, Some(Tier::Complex), "cli-idle"),
    ];
    let team = Team::on(host, &members).await;
    let chief = Some((team.grant("chief"), "chief"));

    // 1. Ordinary Queued task on healthy `w-ok`: wait until `w-ok` has settled and received its
    // first delivery pointer (`typed.log` non-empty, `Telling` in `Entered` — NOT exhausted),
    // then verify no deliveries reach w2.
    team.ok(chief, &["task", "new", "Ordinary", "--brief", "Wait.", "--tier", "standard"], "").await;
    let _w_ok = team.task_grant("w-ok", 1).await;
    let typed_log = team.host.home.join("launches").join(&team.slug).join("w-ok.T-1").join("typed.log");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while std::fs::read_to_string(&typed_log).map_or(true, |s| s.trim().is_empty()) {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for w-ok first pointer");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let (code, _, cli_err) = team.cli(None, &["task", "assign", "T-1", "--tier", "complex"], "").await;
    assert!(code != 0 && cli_err.contains("not exhausted"), "CLI ordinary queued: {cli_err}");
    assert_eq!(team.deliveries("w2", 1), 0);

    // 2. Real CLI reassignment of a live stuck terminal (`StuckDoorHarness` -> `GaveUp::Stuck`).
    team.ok(chief, &["task", "new", "Stuck work", "--brief", "Deliver cleanly.", "--tier", "light"], "").await;
    let stuck_grant = team.task_grant("w-stuck", 2).await;
    wait_exhausted(&team.host.ledger_path, 2, 25).await;

    let out = team.ok(None, &["task", "assign", "T-2", "--tier", "complex"], "").await;
    assert!(out.contains("T-2") && out.contains("w2"), "{out}");
    // Old live grant was revoked atomically; calling `cf4 inbox` with it must fail!
    let (code, _, err) = team.cli(Some((&stuck_grant, "worker")), &["inbox"], "").await;
    assert!(code != 0, "revoked stuck grant must fail inbox: {err}");
    // Old task message is Withheld::Replaced with read_at_ms == None; w2 got exactly 1 delivery!
    assert_eq!(team.deliveries("w2", 2), 1);
    let ledger = team.ledger();
    let w_stuck_msgs: Vec<_> = ledger
        .messages_of(ledger.project_by_slug(&team.slug).unwrap().unwrap().id)
        .unwrap()
        .into_iter()
        .filter(|m| m.task_id == Some(2) && m.kind == MessageKind::Task && m.withheld.is_some())
        .collect();
    assert_eq!(w_stuck_msgs.len(), 1);
    assert_eq!(w_stuck_msgs[0].withheld, Some(cf_proto::Withheld::Replaced));
    assert_eq!(w_stuck_msgs[0].read_at_ms, None);

    // w2 reads T-2 cleanly (NOT QM-05's "began this task"), finishes it, and chief accepts it.
    let w2_t2 = team.task_grant("w2", 2).await;
    let inbox = team.ok(Some((&w2_t2, "worker")), &["inbox"], "").await;
    assert!(inbox.contains("Deliver cleanly.") && !inbox.contains("began this task"), "{inbox}");
    team.ok(Some((&w2_t2, "worker")), &["task", "finish", "Done by w2."], "").await;
    team.ok(chief, &["task", "accept", "T-2"], "").await;

    // Person moves the failed start by name.
    team.ok(chief, &["task", "new", "Failed start", "--brief", "Move by name.", "--tier", "critical"], "").await;
    wait_exhausted(&team.host.ledger_path, 3, 15).await;
    let text = team.ok(None, &["task", "assign", "T-3", "w2"], "").await;
    assert!(text.contains("T-3") && text.contains("w2"), "{text}");
    assert_eq!(team.deliveries("w2", 3), 1);
    let w2_t3 = team.task_grant("w2", 3).await;
    let inbox = team.ok(Some((&w2_t3, "worker")), &["inbox"], "").await;
    assert!(inbox.contains("Move by name.") && !inbox.contains("began this task"), "{inbox}");

    let usage = team.ok(None, &["help"], "").await.split_whitespace().collect::<Vec<_>>().join(" ");

    for says in [
        "reassign an unread queued task once automatic delivery is exhausted",
        "only once its run's end is proven",
        "stopped, in-progress, waiting, or protected-input tasks are refused",
    ] {
        assert!(usage.contains(says), "{says:?} not in {usage}");
    }

    team.host.stop().await;
}

/// Stand-in of a harness that names its own conversation (`Named::FromTheAgent`), as Codex does,
/// over [`mini_host::IdleHarness`]'s idle terminal that writes down what is typed in it: started
/// again, it takes that conversation up.
#[cfg(unix)]
struct KeptIdleHarness(std::sync::Arc<dyn cf_harness::Harness>);

#[cfg(unix)]
impl cf_harness::Harness for KeptIdleHarness {
    fn id(&self) -> &'static str {
        self.0.id()
    }

    fn meta(&self) -> cf_harness::HarnessMeta {
        self.0.meta()
    }

    fn flags(&self) -> &'static [cf_harness::Flag] {
        &[]
    }

    fn launch(&self, launch: &cf_harness::MemberLaunch<'_>) -> cf_harness::LaunchSpec {
        cf_harness::LaunchSpec { conversation: cf_harness::Named::FromTheAgent, ..self.0.launch(launch) }
    }
}

/// Waits until `name`'s terminal is up again with a grant other than `old`.
#[cfg(unix)]
async fn wait_new_grant(team: &Team, name: &str, old: &str) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let grant = team.host.live_grant(&team.slug, name, None).await;
        if grant != old {
            return grant;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {name}'s new grant");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// The built `cf4` program, run as `grant`'s terminal runs it in the project's folder, against
/// `team`'s host, handed `input`: its exit code, what it printed, and its error output.
#[cfg(unix)]
async fn cf4_program(team: &Team, grant: &str, args: &[&str], input: &str) -> (Option<i32>, String, String) {
    let handed = team.host.home.join("handed.json");
    std::fs::write(&handed, input).unwrap();
    // None of this test's own `CF4_` settings: only those given here.
    let program = cf_base::env::Env::from_process()
        .iter()
        .filter(|(key, _)| key.to_string_lossy().starts_with("CF4_"))
        .fold(cf_process::Program::new("/bin/sh"), |program, (key, _)| program.without(key))
        .args(["-c", "\"$0\" \"$@\" < \"$HANDED\"", env!("CARGO_BIN_EXE_cf4")])
        .args(args.iter().copied())
        .cwd(&team.host.project_dir)
        .env("HANDED", &handed)
        .env("HOME", &team.host.home)
        .env("CONSENSFLOW4_HOME", &team.host.home)
        .env("CF4_SOCKET", &team.host.socket)
        .env("CF4_MEMBER", grant);
    let done = tokio::task::spawn_blocking(move || program.output().unwrap()).await.unwrap();
    (done.code, String::from_utf8(done.stdout).unwrap(), String::from_utf8(done.stderr).unwrap())
}

/// What `cf4 session-role --turn`, handed `event` as a turn starts in `grant`'s terminal, printed:
/// the news, in exactly the answer the harness that handed it reads (agy's `PreInvocation` reads
/// its injected steps strictly: any other key would lose them). It ran as a hook must: exit 0,
/// nothing on stderr.
#[cfg(unix)]
async fn turn_news(team: &Team, grant: &str, event: &str) -> Option<String> {
    let (code, out, err) = cf4_program(team, grant, &["session-role", "--turn"], event).await;
    assert_eq!((code, err.as_str()), (Some(0), ""), "{event}");
    if out.is_empty() {
        return None;
    }
    let said: Value = serde_json::from_str(&out).unwrap();
    let pre_invocation = event.contains("PreInvocation");
    let news = if pre_invocation {
        &said["injectSteps"][0]["systemMessage"]["systemMessage"]
    } else {
        &said["hookSpecificOutput"]["additionalContext"]
    };
    let news = news.as_str().unwrap_or_else(|| panic!("no news in {out}")).to_owned();
    let answer = if pre_invocation {
        json!({ "injectSteps": [{ "systemMessage": { "systemMessage": news } }] })
    } else {
        json!({ "hookSpecificOutput": { "hookEventName": "UserPromptSubmit", "additionalContext": news } })
    };
    assert_eq!(said, answer, "{out}");
    Some(news)
}

/// A direct input hook delivers additions and removals once, without waking an idle Chief.
#[cfg(unix)]
#[tokio::test]
async fn bcc05_standing_seats_direct_input_hook_end_to_end() {
    use cf_proto::HostResponse;

    let claude = r#"{"hook_event_name":"UserPromptSubmit","session_id":"s-1","prompt":"hi"}"#;
    let agy = r#"{"hookEventName":"PreInvocation","conversationId":"s-1","invocationNum":0}"#;
    for event in [claude, agy] {
        let harnesses: Vec<std::sync::Arc<dyn cf_harness::Harness>> = vec![
            mini_host::IdleHarness::boxed("mcp-idle", true),
            mini_host::IdleHarness::boxed("cli-idle", false),
            std::sync::Arc::new(KeptIdleHarness(mini_host::IdleHarness::boxed("kept-idle", false))),
        ];
        let host = MiniHost::start_with_lines(tempfile::tempdir().unwrap(), harnesses).await;
        let team = Team::on(
            host,
            &[("chief", MemberRole::Chief, None, "kept-idle"), ("c1", MemberRole::Counsel, None, "mcp-idle")],
        )
        .await;
        let (client, _) = HostClient::connect(&team.host.socket, "person").await.unwrap();
        let person = |call: BoardCall| board_call(&client, None, Some(&team.slug), call);
        let answered = |response: HostResponse| assert!(matches!(response, HostResponse::Board { .. }), "{response:?}");
        let ledger = team.ledger();
        let project = ledger.project_by_slug(&team.slug).unwrap().unwrap();
        let chief = ledger.member_by_name(project.id, "chief").unwrap().unwrap();
        let unread = || -> Vec<i64> { ledger.unread_for_member(chief.id).unwrap().into_iter().map(|m| m.id).collect() };
        let messages = || ledger.messages_of(project.id).unwrap().len();
        let typed_log = team.host.home.join("launches").join(&team.slug).join("chief").join("typed.log");
        let typed = || std::fs::read_to_string(&typed_log).unwrap_or_default();
        let told_the_team = |text: &str| text.contains("Your team as it stands") || text.contains("The team changed");

        // Its first turn: the team whole, @c1 in it; the conversation it names written down.
        let grant = team.grant("chief").to_owned();
        let whole = turn_news(&team, &grant, event).await.unwrap();
        assert!(whole.starts_with("Your team as it stands:\n") && whole.contains("\n@c1: counsel"), "{whole}");
        assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), Some(("kept-idle".to_owned(), "s-1".to_owned())));

        // Idle: @c1 moved to another model, @c2 hired. Nothing is typed to it, written for
        // it or left unread, over a while the board would have typed in.
        let before = (typed(), messages());
        let c1_on = |model: Option<&str>| BoardCall::MemberChange {
            name: "c1".to_owned(),
            new_name: None,
            harness: "mcp-idle".to_owned(),
            model: model.map(str::to_owned),
            effort: None,
            read: None,
            args: Vec::new(),
        };
        answered(person(c1_on(Some("m2"))).await);
        let hire = BoardCall::MemberAdd {
            session_id: None,
            name: "c2".to_owned(),
            role: MemberRole::Counsel,
            tier: None,
            harness: "mcp-idle".to_owned(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            is_consensus_coordinator: false,
            in_consensus: false,
        };
        answered(person(hire).await);
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        assert_eq!((typed(), messages()), before, "an idle Chief is neither typed to nor written for");
        assert_eq!(unread(), Vec::<i64>::new());

        // The person types: the turn's hook alone, no read.
        let news = turn_news(&team, &grant, event).await.expect("@c2, as the turn starts");
        assert_eq!(news, "The team changed since you last saw it:\n+ @c2: counsel");
        assert_eq!(turn_news(&team, &grant, event).await, None, "never twice");

        // What waits for it: typed to it as ever (the log catches typing), left unread in its
        // order by a turn's hook, and brought by `cf4 inbox` with no team news again.
        answered(person(BoardCall::Say { to: "chief".to_owned(), body: "First.".to_owned(), task_id: None }).await);
        answered(person(BoardCall::Say { to: "chief".to_owned(), body: "Second.".to_owned(), task_id: None }).await);
        let waiting = unread();
        assert_eq!(waiting.len(), 2);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while typed() == before.0 {
            assert!(tokio::time::Instant::now() < deadline, "the board never typed what waits");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert_eq!(turn_news(&team, &grant, event).await, None);
        assert_eq!(unread(), waiting, "a turn's hook leaves what waits unread, in its order");
        let (code, inbox, err) = cf4_program(&team, &grant, &["inbox"], "").await;
        assert_eq!((code, err.as_str()), (Some(0), ""));
        assert!(inbox.contains("First.") && !inbox.contains("Second."), "{inbox}");
        assert!(!told_the_team(&inbox), "told once: {inbox}");

        // @c2 removed while it is idle: its next turn's news, once.
        let remove = BoardCall::MemberRemove { name: "c2".to_owned() };
        answered(person(remove).await);
        assert_eq!(
            turn_news(&team, &grant, event).await.as_deref(),
            Some("The team changed since you last saw it:\n- @c2: counsel")
        );
        assert_eq!(turn_news(&team, &grant, event).await, None);
        let (code, inbox, _) = cf4_program(&team, &grant, &["inbox"], "").await;
        assert!(code == Some(0) && !told_the_team(&inbox), "told once: {inbox}");

        // Stopped and started again on its conversation by this host: handed nothing it was told.
        let stop = || person(BoardCall::MemberStop { name: "chief".to_owned() });
        let start = || person(BoardCall::MemberStart { name: "chief".to_owned() });
        answered(stop().await);
        answered(start().await);
        let grant = wait_new_grant(&team, "chief", &grant).await;
        assert_eq!(turn_news(&team, &grant, event).await, None, "nothing it was told is told again");
        // @c1 switched to another harness while it was stopped: no news.
        answered(stop().await);
        let switch = BoardCall::MemberSwitch {
            name: "c1".to_owned(),
            harness: "cli-idle".to_owned(),
            model: None,
            effort: None,
            read: None,
            now: false,
            skip_history: false,
        };
        answered(person(switch).await);
        answered(start().await);
        let grant = wait_new_grant(&team, "chief", &grant).await;
        assert_eq!(turn_news(&team, &grant, event).await, None);

        team.host.stop().await;
    }
}

/// `TO-04`: end-to-end CLI + MCP + HostServer dispatch test for worker execution outcomes
/// (`success`, `partial`, `blocked`), conservative `--needs` holding across dispatches while
/// unrelated tasks run, `task delete` & `task delete-finished` guards (`m-3576`), `cf4 board` /
/// `cf4 task show` / `--json` visibility, and releasing a dependent exactly once via `task edit`.
#[tokio::test]
async fn to04_cli_and_mcp_worker_outcomes_hold_dependents_guard_delete_and_release_once() {
    let team = Team::new(&[
        ("chief", MemberRole::Chief, None, "mcp-idle"),
        ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-idle"),
        ("w2", MemberRole::Worker, Some(Tier::Complex), "cli-idle"),
        ("w3", MemberRole::Worker, Some(Tier::Light), "cli-idle"),
    ])
    .await;
    let chief = Some((team.grant("chief"), "chief"));

    // T-1 on w1, T-2 depending on T-1 on w2, unrelated T-3 lined behind T-1 on w1.
    team.ok(chief, &["task", "new", "Upstream", "--brief", "Do T-1.", "--tier", "standard"], "").await;
    team.ok(chief, &["task", "new", "Dependent", "--brief", "After T-1.", "--tier", "complex", "--needs", "T-1"], "")
        .await;
    team.ok(chief, &["task", "new", "Unrelated", "--brief", "Other work.", "--tier", "standard"], "").await;

    // Worker finishes T-1 with explicit `--outcome blocked`.
    let w1_t1 = team.task_grant("w1", 1).await;
    team.ok(Some((&w1_t1, "worker")), &["inbox"], "").await;
    let fin_out = team
        .ok(Some((&w1_t1, "worker")), &["task", "finish", "--outcome", "blocked", "Blocked on push permission"], "")
        .await;
    assert!(fin_out.contains("T-1  done (blocked)  w1"), "{fin_out}");

    // `board` shows `done (blocked)`, `task show` shows `Outcome: blocked`, `--json` carries `"outcome": "blocked"`.
    let board_done = team.ok(None, &["board"], "").await;
    assert!(board_done.contains("T-1  done (blocked)  w1  Upstream"), "{board_done}");
    let show_done = team.ok(None, &["task", "show", "T-1"], "").await;
    assert!(show_done.contains("Outcome: blocked\nResult: Blocked on push permission"), "{show_done}");
    let show_json: Value = serde_json::from_str(&team.ok(None, &["--json", "task", "show", "T-1"], "").await).unwrap();
    assert_eq!(show_json["task"]["outcome"], "blocked");

    // Chief accepts T-1 without `--outcome` -> preserves `blocked`; T-2 stays `Lined` (0 deliveries),
    // while unrelated T-3 dispatches to w1!
    let acc_out = team.ok(chief, &["task", "accept", "T-1"], "").await;
    assert!(acc_out.contains("T-1 is accepted: it is finished (blocked)."), "{acc_out}");
    assert_eq!((team.task(2).0, team.deliveries("w2", 2)), (TaskState::Lined, 0));
    assert_eq!((team.task(3).0, team.deliveries("w1", 3)), (TaskState::Queued, 1));

    // Finish & accept unrelated T-3 with default outcome (`success`) so we can test `delete-finished`.
    let w1_t3 = team.task_grant("w1", 3).await;
    team.ok(Some((&w1_t3, "worker")), &["inbox"], "").await;
    team.ok(Some((&w1_t3, "worker")), &["task", "finish", "Unrelated complete"], "").await;
    team.ok(chief, &["task", "accept", "T-3"], "").await;
    // T-2 is STILL held across that subsequent slot dispatch!
    assert_eq!((team.task(2).0, team.deliveries("w2", 2)), (TaskState::Lined, 0));

    // Board shows `finished (blocked)` on T-1, quiet `finished` on T-3, and `(needs T-1)` on T-2.
    let board = team.ok(None, &["board"], "").await;
    assert!(board.contains("T-1  finished (blocked)  w1  Upstream"), "{board}");
    assert!(board.contains("T-3  finished  w1  Unrelated") && !board.contains("(success)"), "{board}");
    assert!(board.contains("T-2  in line  the complex workers  Dependent  (needs T-1)"), "{board}");

    // `task show T-2` (CLI, MCP, and `--json`) surfaces `outcomeNeeds` and next-step guidance.
    let show_t2 = team.ok(chief, &["task", "show", "T-2"], "").await;
    assert!(
        show_t2.contains(
            "T-1 finished with outcome blocked, and T-2 cannot start while it still needs it.\n\
             To go on without it: cf4 task edit T-2 --needs none"
        ),
        "{show_t2}"
    );
    let mcp_t2 = team.mcp(team.grant("chief"), "chief", &[("task_show", json!({ "task_id": "T-2" }))]).await;
    let (mcp_text, is_err) = text_of(&mcp_t2[0]);
    assert!(
        !is_err && mcp_text.contains("T-1 finished with outcome blocked") && mcp_text.contains("`task_edit`"),
        "{mcp_text}"
    );
    let t2_json: Value = serde_json::from_str(&team.ok(None, &["--json", "task", "show", "T-2"], "").await).unwrap();
    assert_eq!(t2_json["task"]["outcomeNeeds"], json!([{ "id": "T-1", "outcome": "blocked" }]));

    // Delete guard (`m-3576`): single `task delete T-1` MUST fail, and `task delete-finished`
    // MUST delete T-3 (`success`) while keeping T-1 (`blocked` still needed by unfinished T-2)!
    let (code, _, err) = team.cli(None, &["task", "delete", "T-1"], "").await;
    assert!(code != 0 && err.contains("cannot delete T-1: needed by unfinished T-2"), "{err}");
    let del_fin = team.ok(None, &["task", "delete-finished"], "").await;
    assert!(del_fin.contains("Deleted T-3.") && del_fin.contains("Kept T-1: needed by unfinished T-2."), "{del_fin}");

    // Explicitly resolve T-2 via `task edit --needs none` -> dispatches to w2 ONCE, and now
    // deleting T-1 succeeds!
    team.ok(chief, &["task", "edit", "T-2", "--needs", "none"], "").await;
    assert_eq!((team.task(2).0, team.deliveries("w2", 2)), (TaskState::Queued, 1));
    let w2_t2 = team.task_grant("w2", 2).await;
    assert!(team.ok(Some((&w2_t2, "worker")), &["inbox"], "").await.contains("After T-1."));
    let del_t1 = team.ok(None, &["task", "delete", "T-1"], "").await;
    assert!(del_t1.contains("Deleted T-1."), "{del_t1}");

    // MCP parity: worker finishes T-4 with `outcome: "partial"`, Chief overrides `outcome: "success"`
    // via MCP `task_accept` -> dependent T-5 dispatches once.
    team.ok(chief, &["task", "new", "McpFinish", "--brief", "Do T-4.", "--tier", "standard"], "").await;
    team.ok(chief, &["task", "new", "McpDep", "--brief", "After T-4.", "--tier", "light", "--needs", "T-4"], "").await;
    let w1_t4 = team.task_grant("w1", 4).await;
    let mcp_w1 = team
        .mcp(
            &w1_t4,
            "worker",
            &[("inbox_read", json!({})), ("task_finish", json!({ "result": "Mostly done", "outcome": "partial" }))],
        )
        .await;
    assert!(!text_of(&mcp_w1[1]).1 && text_of(&mcp_w1[1]).0.contains("T-4  done (partial)"), "{}", mcp_w1[1]);
    let mcp_acc = team
        .mcp(team.grant("chief"), "chief", &[("task_accept", json!({ "task_id": "T-4", "outcome": "success" }))])
        .await;
    assert!(!text_of(&mcp_acc[0]).1, "{}", mcp_acc[0]);
    assert_eq!((team.task(5).0, team.deliveries("w3", 5)), (TaskState::Queued, 1));

    team.host.stop().await;
}
