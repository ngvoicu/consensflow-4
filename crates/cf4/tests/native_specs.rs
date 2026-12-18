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
    // `T-1819`: a change says what it did and the progress in two lines; `spec get` shows it all.
    assert_eq!(
        created,
        "native-specs [active · high] — created\nProgress: 0/2 criteria accepted · 0/0 tasks finished\n"
    );
    let created = ok(&host, &slug, person, &["spec", "get", "native-specs"], "").await;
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
    assert!(
        other.starts_with("export-guard [active · medium] — created\n") && !other.contains("Second body"),
        "{other}"
    );
    let other = ok(&host, &slug, person, &["spec", "get", "export-guard"], "").await;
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
    assert_eq!(
        accepted,
        "native-specs [active · high] — accepted criterion (2)\nProgress: 1/2 criteria accepted · 0/0 tasks finished\n"
    );
    // With `--json`, a change is its whole reply, as ever.
    let as_json: Value =
        serde_json::from_str(&ok(&host, &slug, person, &["spec", "accept", "native-specs", "2", "--json"], "").await)
            .unwrap();
    assert_eq!(as_json["reply"], "nativeSpec");
    assert_eq!(as_json["spec"]["criteria"][1]["accepted"], true);
    assert!(as_json["spec"]["bodyMd"].as_str().unwrap().contains("mermaid"), "{as_json}");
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
    assert_eq!(
        updated,
        "native-specs [active · high] — updated\nProgress: 1/3 criteria accepted, 1 to recheck · 0/0 tasks finished\n"
    );
    let updated = ok(&host, &slug, person, &["spec", "get", "native-specs"], "").await;
    for says in [
        "  [ ] (1) Isolated per project and folder  [recheck]\n",
        "  [x] (2) Ratio 3:1 holds  (accepted",
        "  [ ] (3) Exported offline\n",
    ] {
        assert!(updated.contains(says), "missing {says:?} in:\n{updated}");
    }
    ok(&host, &slug, person, &["spec", "update", "native-specs", "--recheck", "2"], "").await;
    let rechecked = ok(&host, &slug, person, &["spec", "get", "native-specs"], "").await;
    assert!(rechecked.contains("  [ ] (2) Ratio 3:1 holds  [recheck]  (accepted"), "{rechecked}");
    let undone = ok(&host, &slug, person, &["spec", "accept", "native-specs", "2", "--undo"], "").await;
    assert!(undone.starts_with("native-specs [active · high] — withdrew criterion (2)\n"), "{undone}");
    let undone = ok(&host, &slug, person, &["spec", "get", "native-specs"], "").await;
    assert!(undone.contains("  [ ] (2) Ratio 3:1 holds\n"), "{undone}");

    // Linked tasks and memory show in the spec, and go when unlinked.
    ok(&host, &slug, person, &["task", "new", "Build the guard", "--brief", "Hold paused work"], "").await;
    let linked = ok(&host, &slug, person, &["spec", "link-task", "native-specs", "t-1"], "").await;
    assert_eq!(
        linked,
        "native-specs [active · high] — linked T-1\nProgress: 0/3 criteria accepted, 1 to recheck · 0/1 tasks finished, 1 active\n"
    );
    let linked = ok(&host, &slug, person, &["spec", "get", "native-specs"], "").await;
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
    assert!(remembered.starts_with("native-specs [active · high] — linked M-1\n"), "{remembered}");
    let remembered = ok(&host, &slug, person, &["spec", "get", "native-specs"], "").await;
    assert!(remembered.contains("Linked memory:\n  M-1  decision/choice"), "{remembered}");
    let unlinked = ok(&host, &slug, person, &["spec", "unlink-task", "native-specs", "T-1"], "").await;
    assert!(unlinked.starts_with("native-specs [active · high] — unlinked T-1\n"), "{unlinked}");
    let forgotten = ok(&host, &slug, person, &["spec", "unlink-memory", "native-specs", "M-1"], "").await;
    assert!(forgotten.starts_with("native-specs [active · high] — unlinked M-1\n"), "{forgotten}");
    let forgotten = ok(&host, &slug, person, &["spec", "get", "native-specs"], "").await;
    assert!(!forgotten.contains("Linked tasks:") && !forgotten.contains("Linked memory:"), "{forgotten}");

    // Pause, resume, and any status.
    let paused = ok(&host, &slug, person, &["spec", "pause", "native-specs"], "").await;
    assert!(paused.starts_with("native-specs [paused · high] — paused\nProgress: "), "{paused}");
    let resumed = ok(&host, &slug, person, &["spec", "resume", "native-specs"], "").await;
    assert!(resumed.starts_with("native-specs [active · high] — resumed\nProgress: "), "{resumed}");
    let completed = ok(&host, &slug, person, &["spec", "status", "export-guard", "completed"], "").await;
    assert!(completed.starts_with("export-guard [completed · medium] — status completed\n"), "{completed}");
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
    // `T-1819`: over MCP too, a change is two lines and `spec_get` the whole spec.
    assert_eq!(
        text(&answers[1]),
        "mcp-spec [active · medium] — created\nProgress: 0/1 criteria accepted · 0/0 tasks finished\n"
    );
    assert_eq!(
        text(&answers[2]),
        "mcp-spec [active · medium] — accepted criterion (1)\nProgress: 1/1 criteria accepted · 0/0 tasks finished\n"
    );
    assert!(text(&answers[3]).starts_with("mcp-spec — Over MCP [active · medium]\n"), "{}", text(&answers[3]));
    assert!(text(&answers[3]).contains("  [x] (1) Reads back  (accepted"), "{}", text(&answers[3]));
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

/// `cf4 spec get <spec> --json`: the spec as the host gives it.
async fn spec_json(host: &MiniHost, slug: &str, spec: &str) -> Value {
    let got = ok(host, slug, &[], &["spec", "get", spec, "--json"], "").await;
    serde_json::from_str::<Value>(&got).unwrap()["spec"].clone()
}

/// `T-1819`: `accept`, `link-task`, `unlink-task`, `link-memory` and `unlink-memory` take a list
/// `a,b,…`, read whole before anything is sent: each item once, in order, then one summary. A list
/// that does not read changes nothing; one the host refuses part of stops there and says what was
/// applied.
#[tokio::test]
async fn spec_lists_apply_in_turn_and_stop_at_the_first_refusal() {
    let (host, slug) = host_with_project().await;
    let person: &[(&str, &str)] = &[];
    let chief = host.live_grant(&slug, "chief", None).await;
    let chief_env = [("CF4_MEMBER", chief.as_str()), ("CF4_ROLE", "chief")];
    let line = ["spec", "create", "batch", "--title", "Batch", "--body", "BODY_NEVER_ON_A_CHANGE"];
    let criteria = ["--criterion", "One", "--criterion", "Two", "--criterion", "Three", "--criterion", "Four"];
    ok(&host, &slug, person, &[&line[..], &criteria[..]].concat(), "").await;
    for title in ["First", "Second"] {
        ok(&host, &slug, person, &["task", "new", title, "--brief", "Do it"], "").await;
    }
    for summary in ["One way", "Another"] {
        let save = ["memory", "save", "--kind", "decision", "--topic", "choice", "--summary", summary];
        ok(&host, &slug, &chief_env, &save, "").await;
    }
    let accepted = |spec: &Value| -> Vec<u64> {
        let criteria = spec["criteria"].as_array().unwrap();
        criteria.iter().filter(|c| c["accepted"] == true).map(|c| c["seq"].as_u64().unwrap()).collect()
    };
    let linked = |spec: &Value, key: &str, field: &str| -> Vec<String> {
        spec[key].as_array().unwrap().iter().map(|item| item[field].as_str().unwrap().to_owned()).collect()
    };

    // Many at once, each once, in the order given; one alone as it always was.
    let said = ok(&host, &slug, person, &["spec", "accept", "batch", "1,2,3"], "").await;
    assert_eq!(said, "batch [active · medium] — accepted criteria (1), (2), (3)\nProgress: 3/4 criteria accepted · 0/0 tasks finished\n");
    let said = ok(&host, &slug, person, &["spec", "accept", "batch", " 3 ,1,3", "--undo"], "").await;
    assert_eq!(
        said,
        "batch [active · medium] — withdrew criteria (3), (1)\nProgress: 1/4 criteria accepted · 0/0 tasks finished\n"
    );
    let said = ok(&host, &slug, person, &["spec", "accept", "batch", "4"], "").await;
    assert_eq!(
        said,
        "batch [active · medium] — accepted criterion (4)\nProgress: 2/4 criteria accepted · 0/0 tasks finished\n"
    );
    assert_eq!(accepted(&spec_json(&host, &slug, "batch").await), [2, 4]);

    let said = ok(&host, &slug, person, &["spec", "link-task", "batch", "t-1,T-2,1"], "").await;
    assert_eq!(
        said,
        "batch [active · medium] — linked T-1, T-2\nProgress: 2/4 criteria accepted · 0/2 tasks finished, 2 active\n"
    );
    let said = ok(&host, &slug, person, &["spec", "link-memory", "batch", "M-1,m-2"], "").await;
    assert!(said.starts_with("batch [active · medium] — linked M-1, M-2\nProgress: "), "{said}");
    let got = spec_json(&host, &slug, "batch").await;
    assert_eq!(
        (linked(&got, "linkedTasks", "id"), linked(&got, "linkedMemory", "handle")),
        (vec!["T-1".to_owned(), "T-2".to_owned()], vec!["M-1".to_owned(), "M-2".to_owned()])
    );
    // With `--json`, the last reply, whole.
    let as_json: Value = serde_json::from_str(
        &ok(&host, &slug, person, &["spec", "unlink-memory", "batch", "M-2,M-1", "--json"], "").await,
    )
    .unwrap();
    assert_eq!(as_json["reply"], "nativeSpec");
    assert_eq!(as_json["spec"]["linkedMemory"], json!([]));
    assert_eq!(as_json["spec"]["bodyMd"], "BODY_NEVER_ON_A_CHANGE");
    let said = ok(&host, &slug, person, &["spec", "unlink-task", "batch", "T-2,T-1"], "").await;
    assert_eq!(
        said,
        "batch [active · medium] — unlinked T-2, T-1\nProgress: 2/4 criteria accepted · 0/0 tasks finished\n"
    );

    // A list that does not read whole is refused before anything is sent.
    let before = spec_json(&host, &slug, "batch").await;
    for line in [
        &["spec", "accept", "batch", "1,,3"][..],
        &["spec", "accept", "batch", "1,0"],
        &["spec", "accept", "batch", ","],
        &["spec", "link-task", "batch", "T-1,PRIVATE_CANARY"],
        &["spec", "link-memory", "batch", "M-1,T-2"],
        &["spec", "unlink-task", "batch", "T-1,"],
    ] {
        let (code, out, err) = cf4(&host, &slug, person, line, "").await;
        assert!(code == 2 && out.is_empty() && err.starts_with("cf4: "), "{line:?}: {code} {out} {err}");
        assert!(!err.contains("PRIVATE_CANARY"), "{line:?} is repeated: {err}");
    }
    assert_eq!(spec_json(&host, &slug, "batch").await, before, "a refused list changed the spec");

    // The host refuses one: those before it stay applied, the rest are not tried.
    let (code, out, err) = cf4(&host, &slug, person, &["spec", "link-task", "batch", "T-1,T-99,T-2"], "").await;
    assert!(code == 1 && out.is_empty(), "{code} {out} {err}");
    assert!(
        err.starts_with("cf4: stopped at T-99: ") && err.ends_with(". Already applied: T-1. Not tried: T-2.\n"),
        "{err}"
    );
    assert_eq!(linked(&spec_json(&host, &slug, "batch").await, "linkedTasks", "id"), ["T-1"]);
    let (code, out, err) = cf4(&host, &slug, person, &["spec", "accept", "batch", "9,1", "--json"], "").await;
    assert!(code == 1 && out.is_empty(), "{code} {out} {err}");
    let failed: Value = serde_json::from_str(&err).unwrap();
    let message = failed["error"]["message"].as_str().unwrap();
    assert!(
        message.starts_with("stopped at (9): ") && message.ends_with(". Already applied: none. Not tried: (1)."),
        "{err}"
    );
    assert_eq!(accepted(&spec_json(&host, &slug, "batch").await), [2, 4], "nothing after the refusal was tried");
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

/// Deterministic recursive snapshot of every entry under `root` (kind + raw bytes or link target),
/// used to prove legacy `.specs/` and portable import sources remain byte-for-byte untouched.
fn snapshot_tree(root: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    fn walk(base: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let rel = path.strip_prefix(base).unwrap().to_string_lossy().into_owned();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&path).unwrap().to_string_lossy().into_owned();
                out.push((format!("L:{rel}"), target.into_bytes()));
            } else if meta.is_dir() {
                out.push((format!("D:{rel}"), Vec::new()));
                walk(base, &path, out);
            } else {
                out.push((format!("F:{rel}"), std::fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

#[tokio::test]
async fn spec_import_end_to_end_legacy_shared_folder_zip_mcp_and_frame_cap() {
    use std::io::Write as _;

    let host = MiniHost::start().await;
    let (client, _) = HostClient::connect(&host.socket, "native-specs-import").await.unwrap();

    // Host advertises native-specs-import capability.
    let (session, info) = HostSession::connect_local(&host.socket, HelloOptions::local("specs-import")).await.unwrap();
    assert!(
        info.capabilities.iter().any(|c| c == cf_proto::NATIVE_SPECS_IMPORT_CAPABILITY),
        "missing native-specs-import capability: {:?}",
        info.capabilities
    );
    session.close();

    // Two independent projects sharing the exact same working directory (`host.project_dir`).
    let proj_a = start_project(
        &client,
        &host.project_dir,
        "import-a",
        &[("chief", MemberRole::Chief, None, "cli-idle"), ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-idle")],
    )
    .await;
    let proj_b =
        start_project(&client, &host.project_dir, "import-b", &[("chief", MemberRole::Chief, None, "cli-idle")]).await;
    assert_ne!(proj_a, proj_b);

    // Seed an untouched legacy `.specs/` folder with valid Markdown, related notes, checked
    // checkboxes, private history sections, unsupported HTML/PNG, and an escaping symlink.
    let outside = host.home.join("outside-secret.md");
    std::fs::write(&outside, "# OUTSIDE SECRET\nNever read.\n").unwrap();
    let specs_dir = host.project_dir.join(".specs");
    std::fs::create_dir_all(specs_dir.join("alpha")).unwrap();
    std::fs::write(
        specs_dir.join("registry.md"),
        "| ID | Title | Status | Priority |\n|---|---|---|---|\n| alpha | Alpha Auth | active | high |\n",
    )
    .unwrap();
    std::fs::write(
        specs_dir.join("alpha/SPEC.md"),
        "---\nid: alpha\ntitle: Alpha Auth\nstatus: active\npriority: high\n---\n\n\
         ## Objective\n\n\
         Rotate keys safely. See [design notes](./notes.md).\n\n\
         ## Phase 1: Core [done]\n\n\
         Core rotation work.\n\n\
         ## Acceptance Criteria\n\n\
         - [x] Keys rotate automatically\n\
         - [ ] Old keys expire cleanly\n\n\
         ## Linked Tasks\n\n\
         - T-999 PRIVATE_TASK_HISTORY\n\n\
         ## Linked Memory\n\n\
         - M-777 PRIVATE_MEMORY_HISTORY\n",
    )
    .unwrap();
    std::fs::write(specs_dir.join("alpha/notes.md"), "# Notes\n\nRefer back to [SPEC](./SPEC.md).\n").unwrap();
    std::fs::write(specs_dir.join("alpha/preview.html"), "<html><body>not markdown</body></html>").unwrap();
    std::fs::write(specs_dir.join("alpha/diagram.png"), b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0d").unwrap();
    std::os::unix::fs::symlink(&outside, specs_dir.join("alpha/escape.md")).unwrap();

    let legacy_before = snapshot_tree(&specs_dir);
    let person: &[(&str, &str)] = &[];

    // 1. Project A previews and applies from untouched legacy `.specs/`.
    let preview_a = ok(&host, &proj_a, person, &["spec", "import", "--preview"], "").await;
    for expected in [
        "Import preview [valid]",
        "[import] alpha — Alpha Auth",
        "alpha/notes.md",
        "Unsupported files, not imported",
        "alpha/preview.html",
        "alpha/diagram.png",
        "alpha/escape.md",
        "Nothing is imported yet",
        "Private Board and CF4 Memory history is never imported",
    ] {
        assert!(preview_a.contains(expected), "preview missing {expected:?}:\n{preview_a}");
    }
    assert!(!preview_a.contains("OUTSIDE SECRET"), "preview followed escaping symlink:\n{preview_a}");
    assert_eq!(ok(&host, &proj_a, person, &["spec", "list"], "").await, "No specs in this project.\n");

    let applied_a = ok(&host, &proj_a, person, &["spec", "import", "--apply"], "").await;
    assert!(applied_a.contains("Imported 1 spec(s), overwritten 0, skipped 0."), "{applied_a}");
    assert!(applied_a.contains("alpha/preview.html") && applied_a.contains("alpha/escape.md"), "{applied_a}");

    // Verify Project A's imported spec: checked criteria arrived UNACCEPTED, relative links kept,
    // private Linked Tasks/Memory sections excluded.
    let spec_a = ok(&host, &proj_a, person, &["spec", "get", "alpha"], "").await;
    assert!(spec_a.contains("  [ ] (1) Keys rotate automatically\n"), "checked box must arrive unaccepted:\n{spec_a}");
    assert!(spec_a.contains("  [ ] (2) Old keys expire cleanly\n"), "{spec_a}");
    assert!(spec_a.contains("./notes.md") && spec_a.contains("./SPEC.md"), "relative links lost:\n{spec_a}");
    assert!(!spec_a.contains("PRIVATE_TASK_HISTORY") && !spec_a.contains("PRIVATE_MEMORY_HISTORY"), "{spec_a}");

    // Accept criterion 1 & pause spec in Project A; verify Project B is completely unaffected!
    ok(&host, &proj_a, person, &["spec", "accept", "alpha", "1"], "").await;
    ok(&host, &proj_a, person, &["spec", "pause", "alpha"], "").await;
    assert_eq!(ok(&host, &proj_b, person, &["spec", "list"], "").await, "No specs in this project.\n");

    // 2. Project B independently imports from the exact same untouched `.specs/` folder.
    ok(&host, &proj_b, person, &["spec", "import", "--apply"], "").await;
    let spec_b = ok(&host, &proj_b, person, &["spec", "get", "alpha"], "").await;
    assert!(spec_b.starts_with("alpha — Alpha Auth [active · high]"), "Project B must be independent:\n{spec_b}");
    assert!(spec_b.contains("  [ ] (1) Keys rotate automatically\n"), "Project B must stay unaccepted:\n{spec_b}");

    // Legacy `.specs/` is byte-for-byte unchanged after previews and applies in both projects!
    assert_eq!(snapshot_tree(&specs_dir), legacy_before, ".specs/ was mutated during import");

    // 3. Portable export -> directory & `.zip` import round-trip (with `--overwrite` + unsupported warnings).
    let export_out = ok(&host, &proj_a, person, &["spec", "export", "--out", "exported-a"], "").await;
    assert!(
        !export_out.contains("Warning:"),
        "related notes must export with zero broken-link warnings:\n{export_out}"
    );
    let exported_dir = host.project_dir.join("exported-a");
    let exported_notes = std::fs::read_to_string(exported_dir.join("alpha/notes.md")).unwrap();
    assert!(exported_notes.contains("./SPEC.md"), "exported alpha/notes.md lost back-link:\n{exported_notes}");
    let zip_path = host.project_dir.join("bundle-a.zip");
    {
        let file = std::fs::File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (rel, bytes) in snapshot_tree(&exported_dir) {
            if let Some(rel_path) = rel.strip_prefix("F:") {
                writer.start_file(rel_path, opts).unwrap();
                writer.write_all(&bytes).unwrap();
            }
        }
        writer.start_file("alpha/extra.html", opts).unwrap();
        writer.write_all(b"<p>ignore me</p>").unwrap();
        writer.add_symlink("alpha/link.md", "../../etc/passwd", zip::write::SimpleFileOptions::default()).unwrap();
        writer.finish().unwrap();
    }
    let zip_before = std::fs::read(&zip_path).unwrap();

    // Preview `--from bundle-a.zip` in Project B (default SkipExisting -> skip; `--overwrite` -> overwrite).
    let zip_preview_json: Value = serde_json::from_str(
        &ok(&host, &proj_b, person, &["spec", "import", "--preview", "--from", "bundle-a.zip", "--json"], "").await,
    )
    .unwrap();
    assert_eq!(zip_preview_json["reply"], "nativeSpecImportPreview");
    assert_eq!(zip_preview_json["preview"]["specs"][0]["slug"], "alpha");
    assert_eq!(zip_preview_json["preview"]["specs"][0]["alreadyExists"], true);
    assert_eq!(zip_preview_json["preview"]["specs"][0]["willImport"], false);
    let unsup_paths: Vec<&str> = zip_preview_json["preview"]["unsupportedFiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["path"].as_str().unwrap())
        .collect();
    assert!(unsup_paths.contains(&"alpha/extra.html") && unsup_paths.contains(&"alpha/link.md"), "{unsup_paths:?}");

    // Apply `--from bundle-a.zip --overwrite --slug alpha` in Project B -> reflects Project A's paused status,
    // while criteria remain unaccepted and the `.zip` stays untouched.
    let zip_applied = ok(
        &host,
        &proj_b,
        person,
        &["spec", "import", "--apply", "--from", "bundle-a.zip", "--overwrite", "--slug", "alpha"],
        "",
    )
    .await;
    assert!(zip_applied.contains("Imported 0 spec(s), overwritten 1, skipped 0."), "{zip_applied}");
    assert!(zip_applied.contains("alpha/extra.html") && zip_applied.contains("alpha/link.md"), "{zip_applied}");
    let spec_b_after = ok(&host, &proj_b, person, &["spec", "get", "alpha"], "").await;
    assert!(spec_b_after.starts_with("alpha — Alpha Auth [paused · high]"), "{spec_b_after}");
    assert!(spec_b_after.contains("  [ ] (1) Keys rotate automatically\n"), "{spec_b_after}");
    assert_eq!(std::fs::read(&zip_path).unwrap(), zip_before, "zip archive was mutated");

    // 4. Pre-flight portable-bundle 1 MiB IPC frame-cap refusal (clean message, never raw IPC frame error).
    let huge_dir = host.project_dir.join("huge-bundle");
    std::fs::create_dir_all(huge_dir.join("s1")).unwrap();
    std::fs::create_dir_all(huge_dir.join("s2")).unwrap();
    std::fs::create_dir_all(huge_dir.join("s3")).unwrap();
    let filler = "a".repeat(400 * 1024);
    for slug in ["s1", "s2", "s3"] {
        std::fs::write(huge_dir.join(format!("{slug}/SPEC.md")), format!("# {slug}\n\n{filler}\n")).unwrap();
    }
    let (code, out, err) =
        cf4(&host, &proj_b, person, &["spec", "import", "--preview", "--from", "huge-bundle"], "").await;
    assert_eq!(code, 1, "expected refusal: out={out} err={err}");
    assert!(err.contains("1 MiB IPC frame limit"), "expected friendly IPC cap refusal:\n{err}");
    assert!(!err.contains("IPC frame exceeded"), "raw transport error leaked:\n{err}");

    // 5. Real `cf4 mcp` `spec_import_preview` & `spec_import_apply` parity (Chief allowed; Worker denied).
    let chief_a = host.live_grant(&proj_a, "chief", None).await;
    let answers = mcp(
        &host,
        &proj_a,
        &chief_a,
        "chief",
        &[
            tool_call(1, "spec_import_preview", json!({ "folder": ".specs" })),
            tool_call(
                2,
                "spec_import_apply",
                json!({
                    "source": "portableBundle",
                    "files": [{ "path": "mcp-imported/SPEC.md", "content": "# MCP Imported\n\n## Objective\n\nFrom MCP.\n\n## Acceptance Criteria\n\n- [x] Neutral criterion\n" }]
                }),
            ),
        ],
    )
    .await;
    assert_eq!(answers[0]["result"]["isError"], false, "{}", answers[0]);
    assert!(answers[0]["result"]["content"][0]["text"].as_str().unwrap().contains("Import preview [valid]"));
    assert_eq!(answers[1]["result"]["isError"], false, "{}", answers[1]);
    assert!(answers[1]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Imported 1 spec(s), overwritten 0, skipped 0."));
    let mcp_spec = ok(&host, &proj_a, person, &["spec", "get", "mcp-imported"], "").await;
    assert!(mcp_spec.contains("  [ ] (1) Neutral criterion\n"), "{mcp_spec}");

    // Worker cannot call spec_import_preview or spec_import_apply over MCP.
    let chief_env = [("CF4_MEMBER", chief_a.as_str()), ("CF4_ROLE", "chief")];
    ok(&host, &proj_a, &chief_env, &["task", "new", "Check import", "--brief", "Check", "--to", "w1"], "").await;
    let worker_a = host.live_grant(&proj_a, "w1", Some(1)).await;
    let worker_answers = mcp(
        &host,
        &proj_a,
        &worker_a,
        "worker",
        &[tool_call(1, "spec_import_preview", json!({})), tool_call(2, "spec_import_apply", json!({}))],
    )
    .await;
    assert_eq!(worker_answers[0]["result"]["_meta"]["errorCode"], "UNKNOWN_TOOL");
    assert_eq!(worker_answers[1]["result"]["_meta"]["errorCode"], "UNKNOWN_TOOL");

    host.stop().await;
}

/// `[NS-06]` End-to-end real-host verification gate:
/// - Same-folder multi-project isolation including deletion of Project A leaving Project B and `.specs/` intact.
/// - `--blind` task non-disclosure over real host (denied import/export/list/writes, zero slug oracle,
///   strictly neutral projection on linked imported spec).
/// - Multi-spec Pause/Resume (pause wins across linked specs, cancelled tasks stay cancelled on resume).
/// - Full persistence across `project close`, `project archive` (read/preview/export allowed; writes/apply refused),
///   `project restore`, full `MiniHost::restart`, `project resume`, and `team switch`.
#[tokio::test]
async fn ns06_lifecycle_restart_archive_restore_pause_resume_blind_and_shared_delete_isolation() {
    let mut host = MiniHost::start().await;
    let (client, _) = HostClient::connect(&host.socket, "ns06-gate").await.unwrap();

    // Two projects sharing the exact same working directory (`host.project_dir`).
    let proj_a =
        start_project(&client, &host.project_dir, "ns06-a", &[("chief", MemberRole::Chief, None, "cli-idle")]).await;
    let proj_b = start_project(
        &client,
        &host.project_dir,
        "ns06-b",
        &[
            ("chief", MemberRole::Chief, None, "cli-idle"),
            ("r1", MemberRole::Reviewer, Some(Tier::Standard), "cli-idle"),
            ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-idle"),
        ],
    )
    .await;

    // Untouched legacy `.specs/` in shared working directory.
    let specs_dir = host.project_dir.join(".specs");
    std::fs::create_dir_all(specs_dir.join("payments")).unwrap();
    std::fs::write(
        specs_dir.join("payments/SPEC.md"),
        "---\nid: payments\ntitle: Payments Hardening\nstatus: active\npriority: high\n---\n\n\
         ## Objective\n\n\
         Idempotent charge retries.\n\n\
         ## Phase 1: Ledger [in-progress]\n\n\
         Internal details SECRET_BODY_TEXT.\n\n\
         ## Acceptance Criteria\n\n\
         - [x] Duplicate charge keys return original receipt\n\
         - [ ] Expired idempotency keys fail safely\n\n\
         ## Linked Tasks\n\n\
         - T-404 SECRET_LEGACY_TASK\n\n\
         ## Linked Memory\n\n\
         - M-505 SECRET_LEGACY_MEMORY\n",
    )
    .unwrap();
    let legacy_before = snapshot_tree(&specs_dir);
    let person: &[(&str, &str)] = &[];

    // 1. Both projects independently import from the same untouched `.specs/`, then Project A is
    // closed and permanently removed — Project B's specs and `.specs/` must remain untouched.
    ok(&host, &proj_a, person, &["spec", "import", "--apply"], "").await;
    ok(&host, &proj_b, person, &["spec", "import", "--apply"], "").await;
    ok(&host, &proj_a, person, &["project", "close"], "").await;
    ok(&host, &proj_a, person, &["project", "remove"], "").await;

    assert_eq!(snapshot_tree(&specs_dir), legacy_before, "removing Project A mutated .specs/");
    let b_after_delete = ok(&host, &proj_b, person, &["spec", "get", "payments"], "").await;
    assert!(b_after_delete.starts_with("payments — Payments Hardening [active · high]"), "{b_after_delete}");
    assert!(b_after_delete.contains("  [ ] (1) Duplicate charge keys return original receipt\n"), "{b_after_delete}");

    // 2. Accept criterion 1, edit criterion 2 (sets recheck flag), link a memory entry, and create
    // a second spec `webhooks` for multi-spec Pause/Resume & cancelled-task invariants.
    ok(&host, &proj_b, person, &["spec", "accept", "payments", "1"], "").await;
    ok(
        &host,
        &proj_b,
        person,
        &[
            "spec",
            "update",
            "payments",
            "--criterion",
            "1:Duplicate charge keys return original receipt",
            "--criterion",
            "2:Expired idempotency keys fail closed with 409",
        ],
        "",
    )
    .await;
    ok(&host, &proj_b, person, &["spec", "create", "webhooks", "--title", "Webhooks", "--criterion", "Signed"], "")
        .await;

    let chief_b = host.live_grant(&proj_b, "chief", None).await;
    let chief_env = [("CF4_MEMBER", chief_b.as_str()), ("CF4_ROLE", "chief")];
    ok(
        &host,
        &proj_b,
        &chief_env,
        &[
            "memory",
            "save",
            "--kind",
            "verification",
            "--topic",
            "test",
            "--verdict",
            "fail",
            "--summary",
            "PRIOR_VERDICT_SECRET",
        ],
        "",
    )
    .await;
    ok(&host, &proj_b, person, &["spec", "link-memory", "payments", "M-1"], "").await;

    // 3. `--blind` task non-disclosure over real host (`cf4` CLI):
    // Create a blind review task (T-1) assigned to `r1`.
    ok(
        &host,
        &proj_b,
        &chief_env,
        &["task", "new", "Blind payments audit", "--brief", "Verify idempotency", "--to", "r1", "--blind"],
        "",
    )
    .await;
    let blind_grant = host.live_grant(&proj_b, "r1", Some(1)).await;
    let blind_env = [("CF4_MEMBER", blind_grant.as_str()), ("CF4_ROLE", "reviewer")];

    // Denied import preview/apply, export, list, writes, and unlinked/missing get with identical
    // non-oracle refusal error!
    let (c_unlinked, _, err_unlinked) = cf4(&host, &proj_b, &blind_env, &["spec", "get", "payments"], "").await;
    let (c_missing, _, err_missing) = cf4(&host, &proj_b, &blind_env, &["spec", "get", "does-not-exist"], "").await;
    assert_ne!(c_unlinked, 0);
    assert_eq!(c_unlinked, c_missing);
    assert_eq!(err_unlinked, err_missing, "blind get must not leak slug existence oracle");

    for denied in [
        &["spec", "list"][..],
        &["spec", "export", "payments"][..],
        &["spec", "import", "--preview"][..],
        &["spec", "import", "--apply"][..],
        &["spec", "pause", "payments"][..],
    ] {
        let (code, out, err) = cf4(&host, &proj_b, &blind_env, denied, "").await;
        assert_ne!(code, 0, "blind caller must be denied {denied:?}: out={out}");
        assert!(out.is_empty(), "{denied:?}: {out}");
        assert!(!err.contains("payments") && !err.contains("PRIOR_VERDICT_SECRET"), "{denied:?}: {err}");
    }

    // Link `payments` to blind task T-1 -> blind caller gets strictly neutral view!
    ok(&host, &proj_b, person, &["spec", "link-task", "payments", "T-1"], "").await;
    let blind_view = ok(&host, &proj_b, &blind_env, &["spec", "get", "payments"], "").await;
    assert_eq!(
        blind_view,
        concat!(
            "payments — Payments Hardening\n",
            "Objective: Idempotent charge retries.\n",
            "Criteria:\n",
            "  (1) Duplicate charge keys return original receipt\n",
            "  (2) Expired idempotency keys fail closed with 409\n",
        )
    );
    for forbidden in [
        "SECRET_BODY_TEXT",
        "SECRET_LEGACY_TASK",
        "SECRET_LEGACY_MEMORY",
        "PRIOR_VERDICT_SECRET",
        "accepted",
        "recheck",
        "high",
        "active",
        "M-1",
        "T-1",
    ] {
        assert!(!blind_view.contains(forbidden), "blind view leaked {forbidden:?}:\n{blind_view}");
    }

    // 4. Multi-spec Pause/Resume & cancelled-task non-revival on real host:
    // Pause both `payments` and `webhooks`, create T-2 (linked to both) & T-3 (linked and cancelled).
    ok(&host, &proj_b, person, &["spec", "pause", "payments"], "").await;
    ok(&host, &proj_b, person, &["spec", "pause", "webhooks"], "").await;
    ok(&host, &proj_b, &chief_env, &["task", "new", "Held work", "--brief", "Wait for resume", "--to", "w1"], "").await;
    ok(&host, &proj_b, person, &["spec", "link-task", "payments", "T-2"], "").await;
    ok(&host, &proj_b, person, &["spec", "link-task", "webhooks", "T-2"], "").await;
    ok(&host, &proj_b, &chief_env, &["task", "new", "Cancelled work", "--brief", "Will cancel", "--to", "w1"], "")
        .await;
    ok(&host, &proj_b, person, &["spec", "link-task", "payments", "T-3"], "").await;
    ok(&host, &proj_b, person, &["task", "cancel", "T-3", "obsolete"], "").await;

    // Resume `payments` while `webhooks` stays paused -> pause wins for T-2; T-3 stays cancelled!
    ok(&host, &proj_b, person, &["spec", "resume", "payments"], "").await;
    let webhooks_view = ok(&host, &proj_b, person, &["spec", "get", "webhooks"], "").await;
    assert!(
        webhooks_view.contains("[paused spec]"),
        "pause must still hold T-2 while webhooks is paused:\n{webhooks_view}"
    );
    let payments_after_first_resume = ok(&host, &proj_b, person, &["spec", "get", "payments"], "").await;
    assert!(
        payments_after_first_resume.contains("T-3  cancelled"),
        "cancelled task must never revive on resume:\n{payments_after_first_resume}"
    );
    // Resume `webhooks` -> T-2 unblocked while T-3 remains cancelled.
    ok(&host, &proj_b, person, &["spec", "resume", "webhooks"], "").await;
    let payments_after_both_resumed = ok(&host, &proj_b, person, &["spec", "get", "payments"], "").await;
    assert!(!payments_after_both_resumed.contains("[paused spec]"), "{payments_after_both_resumed}");
    assert!(payments_after_both_resumed.contains("T-3  cancelled"), "{payments_after_both_resumed}");

    // Pause `webhooks` again so we verify paused status also survives close/archive/restart/restore/switch.
    ok(&host, &proj_b, person, &["spec", "pause", "webhooks"], "").await;

    // 5. Persistence across Close -> Archive (preview/export allowed; apply/writes refused) -> Restore ->
    // Full Host Restart (`host.restart()`) -> Resume -> Member Switch (`cli-idle` -> `mcp-idle`).
    ok(&host, &proj_b, person, &["project", "close"], "").await;
    ok(&host, &proj_b, person, &["project", "archive"], "").await;

    // Archived project: read, export, and import --preview succeed; import --apply and writes are refused!
    let archived_preview = ok(&host, &proj_b, person, &["spec", "import", "--preview"], "").await;
    assert!(archived_preview.contains("Import preview [valid]"), "{archived_preview}");
    let archived_export = ok(&host, &proj_b, person, &["spec", "export", "payments"], "").await;
    assert!(archived_export.contains("Payments Hardening"), "{archived_export}");
    let (c_arch_apply, _, err_arch_apply) = cf4(&host, &proj_b, person, &["spec", "import", "--apply"], "").await;
    assert_ne!(c_arch_apply, 0, "archived project must refuse spec import --apply");
    assert!(!err_arch_apply.is_empty());

    // Restore, restart the entire HostServer from SQLite on disk, resume, and switch Chief's harness!
    ok(&host, &proj_b, person, &["project", "restore"], "").await;
    drop(client);
    host.restart().await;
    ok(&host, &proj_b, person, &["project", "resume"], "").await;
    ok(&host, &proj_b, person, &["team", "switch", "chief", "--harness", "mcp-idle", "--now"], "").await;

    // Verify EVERY piece of Native Spec state survived intact across archive, restore, restart, and switch!
    let survived_payments = ok(&host, &proj_b, person, &["spec", "get", "payments"], "").await;
    for expected in [
        "payments — Payments Hardening [active · high]",
        "Objective: Idempotent charge retries.",
        "  [x] (1) Duplicate charge keys return original receipt  (accepted",
        "  [ ] (2) Expired idempotency keys fail closed with 409  [recheck]",
        "Linked memory:\n  M-1  verification/test",
        "T-3  cancelled",
    ] {
        assert!(
            survived_payments.contains(expected),
            "missing {expected:?} after restart/switch:\n{survived_payments}"
        );
    }
    let survived_webhooks = ok(&host, &proj_b, person, &["spec", "get", "webhooks"], "").await;
    assert!(
        survived_webhooks.starts_with("webhooks — Webhooks [paused · medium]"),
        "paused status lost across restart/archive/restore:\n{survived_webhooks}"
    );
    // And bundled Specmint still placed NOTHING in host.home/integrations!
    assert!(!host.home.join("integrations").exists(), "Specmint integrations folder must never be created");
    assert_eq!(snapshot_tree(&specs_dir), legacy_before, ".specs/ must stay untouched throughout");

    host.stop().await;
}
