#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Native Specs through `cf4` (`[NS-02]`, `[NS-04]`): every `cf4 spec` subcommand against a real
//! host, `export --out` writing a bundle safely, the 13 `spec_*` MCP tools over a real `cf4 mcp`
//! (each role offered its own, each call read strictly and never echoed), a blind view that shows
//! nothing but the neutral objective and criteria, and which calls need `native-specs` and carry
//! an `op_id`.

use cf_host::session::{HelloOptions, HostSession};
use cf_host::HostClient;
use cf_proto::{
    BoardCall, MemberRole, NativeSpecPriority, NativeSpecStatus, NativeSpecView, SpecCriterionView,
    SpecImportCollisionPolicy, SpecImportSource, SpecLinkedMemoryView, SpecLinkedTaskView, SpecMilestoneView,
    SpecProgressView, TaskState, Tier,
};
use serde_json::{json, Value};

#[path = "common/mini_host.rs"]
mod mini_host;
use mini_host::{start_project, MiniHost};

const WRITES: [&str; 13] = [
    "spec_create",
    "spec_update",
    "spec_pause",
    "spec_resume",
    "spec_status",
    "spec_accept",
    "spec_link_task",
    "spec_unlink_task",
    "spec_link_memory",
    "spec_unlink_memory",
    "spec_export",
    "spec_import_preview",
    "spec_import_apply",
];

/// A host with one project in its folder: a Chief (`chief`) and a worker (`w1`).
async fn host_with_project() -> (MiniHost, String) {
    let host = MiniHost::start().await;
    let (client, _) = HostClient::connect(&host.socket, "native-specs").await.unwrap();
    let slug = start_project(
        &client,
        &host.project_dir,
        "native-specs",
        &[("chief", MemberRole::Chief, None, "cli-idle"), ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-idle")],
    )
    .await;
    (host, slug)
}

/// `cf4 --project <slug> <args>` as `env` says who runs it; its exit code, stdout and stderr.
async fn cf4(host: &MiniHost, slug: &str, env: &[(&str, &str)], args: &[&str], stdin: &str) -> (u8, String, String) {
    let line: Vec<&str> = ["--project", slug].into_iter().chain(args.iter().copied()).collect();
    host.run_cf4(&line, env, stdin).await
}

/// As [`cf4`], which must succeed: its stdout.
async fn ok(host: &MiniHost, slug: &str, env: &[(&str, &str)], args: &[&str], stdin: &str) -> String {
    let (code, out, err) = cf4(host, slug, env, args, stdin).await;
    assert_eq!(code, 0, "cf4 {args:?} failed: {err}");
    out
}

#[tokio::test]
async fn every_spec_subcommand_runs_against_a_real_host() {
    let (host, slug) = host_with_project().await;
    let person: &[(&str, &str)] = &[];

    // The host says it has native specs.
    let (session, info) = HostSession::connect_local(&host.socket, HelloOptions::local("specs")).await.unwrap();
    assert!(info.capabilities.iter().any(|c| c == cf_proto::NATIVE_SPECS_CAPABILITY), "{:?}", info.capabilities);
    session.close();

    assert_eq!(ok(&host, &slug, person, &["spec", "list"], "").await, "No specs in this project.\n");

    // Create: the body from stdin, criteria and milestones repeated, colons kept.
    let created = ok(
        &host,
        &slug,
        person,
        &[
            "spec",
            "create",
            "native-specs",
            "--title",
            "Native Specs",
            "--priority",
            "high",
            "--objective",
            "Host-stored specs",
            "--body",
            "-",
            "--criterion",
            "Isolated per project",
            "--criterion",
            "Ratio 3:1 holds",
            "--milestone",
            "m1:Schema:done:Layout 46: shipped",
            "--milestone",
            "m2:CLI",
        ],
        "## Design\n\n```mermaid\ngraph TD; A-->B\n```\n",
    )
    .await;
    for says in [
        "native-specs — Native Specs [active · high]\n",
        "Objective: Host-stored specs\n",
        "  m1 Schema [done]: Layout 46: shipped\n  m2 CLI\n",
        "  [ ] (1) Isolated per project\n  [ ] (2) Ratio 3:1 holds\n",
        "Body:\n## Design\n\n```mermaid\ngraph TD; A-->B\n```\n",
    ] {
        assert!(created.contains(says), "missing {says:?} in:\n{created}");
    }
    // Another, its body from a file; a slug taken is refused.
    std::fs::write(host.project_dir.join("body.md"), "Second body\n").unwrap();
    let other =
        ok(&host, &slug, person, &["spec", "create", "export-guard", "--title", "Guard", "--file", "body.md"], "")
            .await;
    assert!(other.contains("export-guard — Guard [active · medium]") && other.contains("Second body"), "{other}");
    let (code, _, err) = cf4(&host, &slug, person, &["spec", "create", "native-specs", "--title", "Again"], "").await;
    assert!(code != 0 && err.starts_with("cf4: "), "{code} {err}");

    let listed = ok(&host, &slug, person, &["spec", "list"], "").await;
    assert!(listed.contains("native-specs  [active · high]  Native Specs  (0/2 criteria accepted"), "{listed}");
    assert!(listed.contains("export-guard  [active · medium]  Guard"), "{listed}");
    let got: Value =
        serde_json::from_str(&ok(&host, &slug, person, &["spec", "get", "native-specs", "--json"], "").await).unwrap();
    assert_eq!(got["reply"], "nativeSpec");
    assert_eq!(got["spec"]["criteria"][1]["text"], "Ratio 3:1 holds");

    // Acceptance is explicit; a changed criterion is flagged, an unchanged accepted one kept.
    let accepted = ok(&host, &slug, person, &["spec", "accept", "native-specs", "2"], "").await;
    assert!(accepted.contains("  [x] (2) Ratio 3:1 holds  (accepted"), "{accepted}");
    let updated = ok(
        &host,
        &slug,
        person,
        &[
            "spec",
            "update",
            "native-specs",
            "--criterion",
            "1:Isolated per project and folder",
            "--criterion",
            "2:Ratio 3:1 holds",
            "--criterion",
            "Exported offline",
        ],
        "",
    )
    .await;
    for says in [
        "  [ ] (1) Isolated per project and folder  [recheck]\n",
        "  [x] (2) Ratio 3:1 holds  (accepted",
        "  [ ] (3) Exported offline\n",
    ] {
        assert!(updated.contains(says), "missing {says:?} in:\n{updated}");
    }
    let rechecked = ok(&host, &slug, person, &["spec", "update", "native-specs", "--recheck", "2"], "").await;
    assert!(rechecked.contains("  [ ] (2) Ratio 3:1 holds  [recheck]  (accepted"), "{rechecked}");
    let undone = ok(&host, &slug, person, &["spec", "accept", "native-specs", "2", "--undo"], "").await;
    assert!(undone.contains("  [ ] (2) Ratio 3:1 holds\n"), "{undone}");

    // Linked tasks and memory show in the spec, and go when unlinked.
    ok(&host, &slug, person, &["task", "new", "Build the guard", "--brief", "Hold paused work"], "").await;
    let linked = ok(&host, &slug, person, &["spec", "link-task", "native-specs", "t-1"], "").await;
    assert!(linked.contains("Linked tasks:\n  T-1  backlog  Build the guard"), "{linked}");
    let chief = host.live_grant(&slug, "chief", None).await;
    let chief_env = [("CF4_MEMBER", chief.as_str()), ("CF4_ROLE", "chief")];
    ok(
        &host,
        &slug,
        &chief_env,
        &["memory", "save", "--kind", "decision", "--topic", "choice", "--summary", "Pause wins"],
        "",
    )
    .await;
    let remembered = ok(&host, &slug, person, &["spec", "link-memory", "native-specs", "M-1"], "").await;
    assert!(remembered.contains("Linked memory:\n  M-1  decision/choice"), "{remembered}");
    let unlinked = ok(&host, &slug, person, &["spec", "unlink-task", "native-specs", "T-1"], "").await;
    assert!(!unlinked.contains("Linked tasks:"), "{unlinked}");
    let forgotten = ok(&host, &slug, person, &["spec", "unlink-memory", "native-specs", "M-1"], "").await;
    assert!(!forgotten.contains("Linked memory:"), "{forgotten}");

    // Pause, resume, and any status.
    let paused = ok(&host, &slug, person, &["spec", "pause", "native-specs"], "").await;
    assert!(paused.starts_with("native-specs — Native Specs [paused · high]"), "{paused}");
    let resumed = ok(&host, &slug, person, &["spec", "resume", "native-specs"], "").await;
    assert!(resumed.starts_with("native-specs — Native Specs [active · high]"), "{resumed}");
    ok(&host, &slug, person, &["spec", "status", "export-guard", "completed"], "").await;
    let completed = ok(&host, &slug, person, &["spec", "list", "--status", "completed"], "").await;
    assert!(
        completed.starts_with("export-guard  [completed · medium]") && !completed.contains("native-specs"),
        "{completed}"
    );

    // Export: printed whole, or written under a folder; with `--json`, the reply and where it went.
    let printed = ok(&host, &slug, person, &["spec", "export", "native-specs"], "").await;
    assert!(printed.starts_with(&format!("Exported 1 spec(s) from {slug} (")), "{printed}");
    assert!(printed.contains("\n===== ") && printed.contains("Isolated per project and folder"), "{printed}");
    let written = ok(&host, &slug, person, &["spec", "export", "--out", "exports"], "").await;
    assert!(written.starts_with(&format!("Exported 2 spec(s) from {slug} (")), "{written}");
    let as_json: Value = serde_json::from_str(
        &ok(&host, &slug, person, &["spec", "export", "--out", "exports-json", "--json"], "").await,
    )
    .unwrap();
    assert_eq!(as_json["reply"], "nativeSpecExport");
    assert_eq!(as_json["writtenTo"], host.project_dir.join("exports-json").to_string_lossy().as_ref());
    let files = as_json["bundle"]["files"].as_array().unwrap();
    assert!(!files.is_empty());
    for file in files {
        let path = file["path"].as_str().unwrap();
        for dir in ["exports", "exports-json"] {
            let on_disk = std::fs::read_to_string(host.project_dir.join(dir).join(path)).unwrap();
            assert_eq!(on_disk, file["content"].as_str().unwrap(), "{dir}/{path}");
        }
    }

    // A bundle that cannot be written is said on stderr, as `--json` says any failure.
    std::fs::write(host.project_dir.join("a-file"), "not a folder").unwrap();
    let (code, out, err) = cf4(&host, &slug, person, &["spec", "export", "--out", "a-file/sub", "--json"], "").await;
    assert!(code == 1 && out.is_empty(), "{code} {out} {err}");
    let failed: Value = serde_json::from_str(&err).unwrap();
    assert_eq!(failed["error"]["code"], "EXPORT_NOT_WRITTEN", "{err}");

    // `[T-1568 #3]`: an export never writes over a file, nor through a link, under `--out`; and
    // when it refuses, it writes nothing at all.
    let refused = |(code, out, err): (u8, String, String), says: &str| {
        assert!(code == 1 && out.is_empty() && err.contains(says) && err.contains("othing was written"), "{err}");
    };
    let specs = host.project_dir.join(".specs");
    std::fs::create_dir_all(specs.join("native-specs")).unwrap();
    std::fs::write(specs.join("native-specs/SPEC.md"), b"hand-written \xff SPEC").unwrap();
    refused(
        cf4(&host, &slug, person, &["spec", "export", "--out", ".specs"], "").await,
        "refusing to overwrite existing file at export destination",
    );
    assert_eq!(std::fs::read(specs.join("native-specs/SPEC.md")).unwrap(), b"hand-written \xff SPEC");
    assert_eq!(std::fs::read_dir(&specs).unwrap().count(), 1, "something else was written under .specs");
    let elsewhere = host.project_dir.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let linked_out = host.project_dir.join("linked-out");
    std::os::unix::fs::symlink(&elsewhere, &linked_out).unwrap();
    for arg in ["linked-out", "linked-out/", "linked-out/."] {
        refused(cf4(&host, &slug, person, &["spec", "export", "--out", arg], "").await, "is a link");
    }
    let linked = host.project_dir.join("linked");
    std::fs::create_dir_all(&linked).unwrap();
    std::os::unix::fs::symlink(&elsewhere, linked.join("export-guard")).unwrap();
    refused(cf4(&host, &slug, person, &["spec", "export", "--out", "linked"], "").await, "is a link");
    let trailing = host.project_dir.join("trailing");
    std::fs::create_dir_all(trailing.join("native-specs")).unwrap();
    std::os::unix::fs::symlink(elsewhere.join("later.md"), trailing.join("native-specs/SPEC.md")).unwrap();
    refused(
        cf4(&host, &slug, person, &["spec", "export", "--out", "trailing"], "").await,
        "refusing to overwrite existing file at export destination",
    );
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0, "an export wrote through a link");
    assert_eq!(std::fs::read_dir(&linked).unwrap().count(), 1, "something else was written under linked");

    // `[T-1568 #7]`: a refused line never repeats what was written on it.
    for line in [
        &["spec", "accept", "x", "1", "--undo=PRIVATE_CANARY"][..],
        &["spec", "create", "x", "--title", "T", "--body", "two", "PRIVATE_CANARY"],
    ] {
        let (code, out, err) = cf4(&host, &slug, person, line, "").await;
        assert!(code == 2 && out.is_empty() && err.starts_with("cf4: "), "{line:?}: {code} {err}");
        assert!(!err.contains("PRIVATE_CANARY"), "{line:?} is repeated: {err}");
    }

    // A refusal is said on stderr, with exit 1; a malformed line never reaches the host.
    let (code, out, err) = cf4(&host, &slug, person, &["spec", "get", "no-such-spec"], "").await;
    assert!(code == 1 && out.is_empty() && err.starts_with("cf4: "), "{code} {out} {err}");
    let (code, _, err) = cf4(&host, &slug, person, &["spec", "update", "native-specs"], "").await;
    assert!(code == 2 && err.contains("say what to update"), "{code} {err}");
    host.stop().await;
}

/// `cf4 mcp` for a role, as its member's terminal runs it: every line of `calls` answered.
async fn mcp(host: &MiniHost, slug: &str, grant: &str, role: &str, calls: &[Value]) -> Vec<Value> {
    let stdin: String = calls.iter().map(|call| format!("{call}\n")).collect();
    let env = [("CF4_MEMBER", grant), ("CF4_ROLE", role)];
    let (code, out, err) = cf4(host, slug, &env, &["mcp"], &stdin).await;
    assert_eq!(code, 0, "{err}");
    out.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

fn tool_call(id: u32, name: &str, arguments: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": arguments } })
}

fn spec_tools(listed: &Value) -> Vec<String> {
    listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str().filter(|name| name.starts_with("spec_")).map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn the_spec_tools_over_a_real_mcp_server_are_each_roles_own() {
    let (host, slug) = host_with_project().await;
    let chief = host.live_grant(&slug, "chief", None).await;
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let answers = mcp(
        &host,
        &slug,
        &chief,
        "chief",
        &[
            list.clone(),
            tool_call(2, "spec_create", json!({ "slug": "mcp-spec", "title": "Over MCP", "criteria": ["Reads back"] })),
            tool_call(3, "spec_accept", json!({ "slug": "mcp-spec", "seq": 1 })),
            tool_call(4, "spec_get", json!({ "slug": "mcp-spec" })),
            tool_call(
                5,
                "spec_update",
                json!({ "slug": "mcp-spec", "criteria": [{ "seq": 0, "text": "VALUE_CANARY" }] }),
            ),
            tool_call(6, "spec_export", json!({ "slug": "mcp-spec" })),
            // `[T-1568 #8]`: a field the tool does not list, or one given as null, is refused.
            tool_call(7, "spec_accept", json!({ "slug": "mcp-spec", "seq": 1, "undo": true })),
            tool_call(8, "spec_accept", json!({ "slug": "mcp-spec", "seq": 1, "accepted": null })),
            tool_call(9, "spec_export", json!({ "slgu": "mcp-spec" })),
            tool_call(10, "spec_export", json!({ "slug": null })),
        ],
    )
    .await;
    let expected: Vec<String> = ["spec_list", "spec_get"].into_iter().chain(WRITES).map(str::to_owned).collect();
    assert_eq!(spec_tools(&answers[0]), expected);
    let text = |answer: &Value| answer["result"]["content"][0]["text"].as_str().unwrap().to_owned();
    assert_eq!(answers[1]["result"]["isError"], false, "{}", answers[1]);
    assert!(text(&answers[1]).starts_with("mcp-spec — Over MCP [active · medium]"), "{}", text(&answers[1]));
    assert!(text(&answers[2]).contains("  [x] (1) Reads back  (accepted"), "{}", text(&answers[2]));
    assert!(text(&answers[3]).contains("  [x] (1) Reads back"), "{}", text(&answers[3]));
    // A bad argument is refused before the host is asked, and its value is never repeated.
    assert_eq!(answers[4]["result"]["isError"], true);
    assert_eq!(answers[4]["result"]["_meta"]["errorCode"], "INVALID_ARGUMENT");
    assert!(!answers[4].to_string().contains("VALUE_CANARY"), "{}", answers[4]);
    assert!(text(&answers[5]).starts_with(&format!("Exported 1 spec(s) from {slug}")), "{}", text(&answers[5]));
    for (answer, says) in [
        (&answers[6], "spec_accept takes no field but accepted, seq, slug"),
        (&answers[7], "spec_accept's accepted: must be a boolean, not null"),
        (&answers[8], "spec_export takes no field but slug"),
        (&answers[9], "spec_export's slug: must be a string, not null"),
    ] {
        assert_eq!(answer["result"]["isError"], true, "{answer}");
        assert_eq!(answer["result"]["_meta"]["errorCode"], "INVALID_ARGUMENT", "{answer}");
        assert!(text(answer).contains(says), "{}", text(answer));
        assert!(!text(answer).contains("undo") && !text(answer).contains("slgu"), "{}", text(answer));
    }

    // A worker reads specs and is offered nothing else of them: a write is refused unsent.
    let chief_env = [("CF4_MEMBER", chief.as_str()), ("CF4_ROLE", "chief")];
    ok(&host, &slug, &chief_env, &["task", "new", "Read the spec", "--brief", "Read mcp-spec", "--to", "w1"], "").await;
    let worker = host.live_grant(&slug, "w1", Some(1)).await;
    let answers = mcp(
        &host,
        &slug,
        &worker,
        "worker",
        &[
            list,
            tool_call(2, "spec_list", json!({})),
            tool_call(3, "spec_create", json!({ "slug": "not-mine", "title": "No" })),
        ],
    )
    .await;
    assert_eq!(spec_tools(&answers[0]), ["spec_list", "spec_get"]);
    assert!(
        text(&answers[1]).starts_with("mcp-spec  [active · medium]  Over MCP  (1/1 criteria accepted"),
        "{}",
        text(&answers[1])
    );
    assert_eq!(answers[2]["result"]["isError"], true);
    assert_eq!(answers[2]["result"]["_meta"]["errorCode"], "UNKNOWN_TOOL");
    let (_, listed, _) = cf4(&host, &slug, &[], &["spec", "list"], "").await;
    assert!(!listed.contains("not-mine"), "{listed}");
    host.stop().await;
}

#[test]
fn chief_and_lead_keep_specs_and_every_other_role_only_reads_them() {
    let roles = [MemberRole::Chief, MemberRole::Lead, MemberRole::Counsel].into_iter().chain(MemberRole::TAKING);
    for role in roles {
        let offered: Vec<&str> =
            cf4::catalog::tool_names_for(role).into_iter().filter(|name| name.starts_with("spec_")).collect();
        if matches!(role, MemberRole::Chief | MemberRole::Lead) {
            assert_eq!(offered, [&["spec_list", "spec_get"][..], &WRITES].concat(), "{role:?}");
        } else {
            assert_eq!(offered, ["spec_list", "spec_get"], "{role:?}");
            for name in WRITES {
                let refused = cf4::catalog::call_for(role, name, &json!({ "slug": "native-specs" })).unwrap_err();
                assert_eq!(refused.code, "UNKNOWN_TOOL", "{role:?} {name}");
            }
        }
    }
    // Each tool goes as its own call, and every write but export changes the board.
    let s = || "native-specs".to_owned();
    for (name, args, call) in [
        (
            "spec_list",
            json!({ "status": "paused" }),
            BoardCall::NativeSpecList { status: Some(NativeSpecStatus::Paused) },
        ),
        ("spec_get", json!({ "slug": "native-specs" }), BoardCall::NativeSpecGet { slug: s() }),
        (
            "spec_create",
            json!({ "slug": "native-specs", "title": "T", "priority": "low" }),
            BoardCall::NativeSpecCreate {
                slug: s(),
                title: "T".into(),
                priority: NativeSpecPriority::Low,
                objective: String::new(),
                body_md: String::new(),
                milestones: Vec::new(),
                criteria: Vec::new(),
            },
        ),
        (
            "spec_update",
            json!({ "slug": "native-specs", "recheck_seqs": [2] }),
            BoardCall::NativeSpecUpdate {
                slug: s(),
                title: None,
                priority: None,
                objective: None,
                body_md: None,
                milestones: None,
                criteria: None,
                recheck_seqs: vec![2],
            },
        ),
        (
            "spec_pause",
            json!({ "slug": "native-specs" }),
            BoardCall::NativeSpecSetStatus { slug: s(), status: NativeSpecStatus::Paused },
        ),
        (
            "spec_resume",
            json!({ "slug": "native-specs" }),
            BoardCall::NativeSpecSetStatus { slug: s(), status: NativeSpecStatus::Active },
        ),
        (
            "spec_status",
            json!({ "slug": "native-specs", "status": "archived" }),
            BoardCall::NativeSpecSetStatus { slug: s(), status: NativeSpecStatus::Archived },
        ),
        (
            "spec_accept",
            json!({ "slug": "native-specs", "seq": 1, "accepted": false }),
            BoardCall::NativeSpecCriterionAccept { slug: s(), seq: 1, accepted: false },
        ),
        (
            "spec_link_task",
            json!({ "slug": "native-specs", "task_id": "T-3" }),
            BoardCall::NativeSpecLinkTask { slug: s(), task_id: "T-3".into() },
        ),
        (
            "spec_unlink_task",
            json!({ "slug": "native-specs", "task_id": "T-3" }),
            BoardCall::NativeSpecUnlinkTask { slug: s(), task_id: "T-3".into() },
        ),
        (
            "spec_link_memory",
            json!({ "slug": "native-specs", "handle": "M-2" }),
            BoardCall::NativeSpecLinkMemory { slug: s(), handle: "M-2".into() },
        ),
        (
            "spec_unlink_memory",
            json!({ "slug": "native-specs", "handle": "M-2" }),
            BoardCall::NativeSpecUnlinkMemory { slug: s(), handle: "M-2".into() },
        ),
        ("spec_export", json!({}), BoardCall::NativeSpecExport { slug: None }),
        (
            "spec_import_preview",
            json!({ "folder": ".specs" }),
            BoardCall::NativeSpecImportPreview {
                source: SpecImportSource::LegacyFolder { folder: Some(".specs".into()) },
                collision: SpecImportCollisionPolicy::SkipExisting,
                slugs: Vec::new(),
            },
        ),
        (
            "spec_import_apply",
            json!({ "folder": ".specs", "collision": "overwrite", "slugs": ["native-specs"] }),
            BoardCall::NativeSpecImportApply {
                source: SpecImportSource::LegacyFolder { folder: Some(".specs".into()) },
                collision: SpecImportCollisionPolicy::OverwriteExisting,
                slugs: vec![s()],
            },
        ),
    ] {
        assert_eq!(cf4::catalog::call_for(MemberRole::Lead, name, &args).unwrap(), call, "{name}");
        // Mutations carry an `op_id`; read-only calls carry none.
        let looks = matches!(name, "spec_list" | "spec_get" | "spec_export" | "spec_import_preview");
        assert_eq!((call.is_durable_mutation(), call.is_read_only()), (!looks, looks), "{name}");
    }
}

#[test]
fn a_blind_view_never_prints_status_priority_acceptors_tasks_or_memory() {
    let criterion = |seq, text: &str| SpecCriterionView {
        seq,
        text: text.into(),
        accepted: true,
        accepted_by: Some("lead-acceptor".into()),
        accepted_at_ms: Some(9),
        needs_recheck: true,
        updated_at_ms: 9,
    };
    let view = NativeSpecView {
        slug: "auth".into(),
        title: "Auth".into(),
        status: NativeSpecStatus::Paused,
        priority: NativeSpecPriority::High,
        objective: "Sign in safely".into(),
        body_md: "Private design notes".into(),
        milestones: vec![SpecMilestoneView {
            id: "m1".into(),
            title: "Milestone".into(),
            status: "done".into(),
            summary: None,
        }],
        criteria: vec![criterion(1, "Tokens expire"), criterion(2, "Lockout after 5 tries")],
        linked_tasks: vec![SpecLinkedTaskView {
            id: "T-4".into(),
            title: "Earlier review".into(),
            state: TaskState::Finished,
            assignee: Some("rev-earlier".into()),
            outcome: None,
            blocked_by_paused_spec: true,
        }],
        linked_memory: vec![SpecLinkedMemoryView {
            handle: "M-9".into(),
            kind: cf_proto::MemoryKind::Verification,
            topic: cf_proto::MemoryTopic::Test,
            author: "rev-earlier".into(),
            author_role: "reviewer".into(),
            created_at_ms: 1,
            summary: Some("Earlier verdict".into()),
            basis: cf_proto::MemoryBasis::Observed,
            limitation: cf_proto::MemoryLimitation::NoneStated,
            verdict: Some(cf_proto::MemoryVerdict::Fail),
            attempt: None,
        }],
        progress: SpecProgressView { criteria_total: 2, criteria_accepted: 2, tasks_total: 1, ..Default::default() },
        created_at_ms: 1,
        updated_at_ms: 9,
        blind_projected: true,
    };
    let shown = cf4::specs_cmd::render_spec_view(&view);
    assert_eq!(
        shown,
        "auth — Auth\nObjective: Sign in safely\nCriteria:\n  (1) Tokens expire\n  (2) Lockout after 5 tries\n"
    );
    for never in [
        "paused",
        "high",
        "Progress",
        "lead-acceptor",
        "accepted",
        "recheck",
        "[x]",
        "Private design",
        "Milestone",
        "T-4",
        "rev-earlier",
        "M-9",
        "verdict",
        "fail",
    ] {
        assert!(!shown.contains(never), "blind view leaks {never:?}:\n{shown}");
    }
}
