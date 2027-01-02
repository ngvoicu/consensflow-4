#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Native Specs through `cf4` (`[NS-02]`, `[NS-04]`): every `cf4 spec` subcommand against a real
//! host, `export --out` writing a bundle safely, the seven `spec_*` MCP tools over a real `cf4 mcp`
//! (each role offered its own, each call read strictly and never echoed), a blind view that shows
//! nothing but the neutral objective and criteria, and which calls carry an
//! `op_id`.

use cf_host::HostClient;
use cf_proto::{
    BoardCall, MemberRole, NativeSpecPriority, NativeSpecStatus, NativeSpecView, SpecCriterionView,
    SpecLinkedMemoryView, SpecLinkedTaskView, SpecMilestoneView, SpecProgressView, TaskState, Tier,
};
use serde_json::{json, Value};

#[path = "common/mini_host.rs"]
mod mini_host;
use mini_host::{start_project, MiniHost};

const WRITES: [&str; 5] = ["spec_create", "spec_update", "spec_status", "spec_accept", "spec_link"];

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
        "native-specs — Native Specs [active · high · revision 1]\n",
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
    assert!(
        other.contains("export-guard — Guard [active · medium · revision 1]") && other.contains("Second body"),
        "{other}"
    );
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
            "--revision",
            "1",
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
        "native-specs [active · high] — updated to revision 2\nProgress: 1/3 criteria accepted, 1 to recheck · 0/0 tasks finished\n"
    );
    let updated = ok(&host, &slug, person, &["spec", "get", "native-specs"], "").await;
    for says in [
        "native-specs — Native Specs [active · high · revision 2]\n",
        "  [ ] (1) Isolated per project and folder  [recheck]\n",
        "  [x] (2) Ratio 3:1 holds  (accepted",
        "  [ ] (3) Exported offline\n",
    ] {
        assert!(updated.contains(says), "missing {says:?} in:\n{updated}");
    }
    ok(&host, &slug, person, &["spec", "update", "native-specs", "--revision", "2", "--recheck", "2"], "").await;
    let rechecked = ok(&host, &slug, person, &["spec", "get", "native-specs"], "").await;
    assert!(rechecked.contains("  [ ] (2) Ratio 3:1 holds  [recheck]  (accepted"), "{rechecked}");
    let undone = ok(&host, &slug, person, &["spec", "accept", "native-specs", "2", "--undo"], "").await;
    assert!(undone.starts_with("native-specs [active · high] — withdrew criterion (2)\n"), "{undone}");
    let undone = ok(&host, &slug, person, &["spec", "get", "native-specs"], "").await;
    assert!(undone.contains("  [ ] (2) Ratio 3:1 holds\n"), "{undone}");

    // Linked tasks and memory show in the spec, and go when unlinked.
    ok(&host, &slug, person, &["task", "new", "Build the guard", "--brief", "Hold paused work"], "").await;
    let linked = ok(&host, &slug, person, &["spec", "link", "native-specs", "T-1"], "").await;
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
    let remembered = ok(&host, &slug, person, &["spec", "link", "native-specs", "M-1"], "").await;
    assert!(remembered.starts_with("native-specs [active · high] — linked M-1\n"), "{remembered}");
    let remembered = ok(&host, &slug, person, &["spec", "get", "native-specs"], "").await;
    assert!(remembered.contains("Linked memory:\n  M-1  decision/choice"), "{remembered}");
    let unlinked = ok(&host, &slug, person, &["spec", "link", "native-specs", "T-1", "--remove"], "").await;
    assert!(unlinked.starts_with("native-specs [active · high] — unlinked T-1\n"), "{unlinked}");
    let forgotten = ok(&host, &slug, person, &["spec", "link", "native-specs", "M-1", "--remove"], "").await;
    assert!(forgotten.starts_with("native-specs [active · high] — unlinked M-1\n"), "{forgotten}");
    let forgotten = ok(&host, &slug, person, &["spec", "get", "native-specs"], "").await;
    assert!(!forgotten.contains("Linked tasks:") && !forgotten.contains("Linked memory:"), "{forgotten}");

    // Pause, resume, and any status.
    let paused = ok(&host, &slug, person, &["spec", "status", "native-specs", "paused"], "").await;
    assert!(paused.starts_with("native-specs [paused · high] — paused\nProgress: "), "{paused}");
    let resumed = ok(&host, &slug, person, &["spec", "status", "native-specs", "active"], "").await;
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
    let renamed = ["spec", "update", "native-specs", "--title", "Renamed"];
    let (code, _, err) = cf4(&host, &slug, person, &renamed, "").await;
    assert!(code == 2 && err.contains("--revision <n>. Read it with cf4 spec get <slug>"), "{code} {err}");
    // Made from a revision that is no longer the spec's, a change is refused whole.
    let (code, _, err) = cf4(&host, &slug, person, &[&renamed[..], &["--revision", "1"]].concat(), "").await;
    assert!(
        code == 1 && err.contains("spec \"native-specs\" changed since you read it: it is at revision 3 now."),
        "{code} {err}"
    );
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
async fn large_spec_views_work_over_cli_and_mcp_and_json_is_unchanged() {
    let (host, project) = host_with_project().await;
    let body = format!("Intro\n## Plan\nȚintă\n### Plan details\n🙂\n## Appendix\n{}", "omitted".repeat(900));
    let create =
        ["spec", "create", "large", "--title", "Large", "--body", "-", "--criterion", "Always visible in overview"];
    ok(&host, &project, &[], &create, &body).await;
    let get = ["spec", "get", "large"];
    let compact = ok(&host, &project, &[], &get, "").await;
    assert!(compact.contains("Always visible in overview") && compact.contains("cf4 spec get large --section"));
    assert!(compact.contains("  ## Appendix (") && !compact.contains("Țintă"));
    let section = ok(&host, &project, &[], &["spec", "get", "large", "--section", "pLaN"], "").await;
    assert!(section.ends_with("## Plan\nȚintă\n### Plan details\n🙂\n") && !section.contains("Criteria:"));
    let full = ok(&host, &project, &[], &["spec", "get", "large", "--full"], "").await;
    assert!(full.contains(&body) && full.contains("Criteria:"));
    let raw = ok(&host, &project, &[], &["spec", "get", "large", "--json"], "").await;
    let reply: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(reply["reply"], "nativeSpec");
    assert_eq!(reply["spec"]["bodyMd"], body);
    for mode in [&["--section", "plan"][..], &["--full"]] {
        assert_eq!(ok(&host, &project, &[], &[&get[..], mode, &["--json"]].concat(), "").await, raw);
    }

    let chief = host.live_grant(&project, "chief", None).await;
    let answers = mcp(
        &host,
        &project,
        &chief,
        "chief",
        &[
            tool_call(1, "spec_get", json!({"slug":"large"})),
            tool_call(2, "spec_get", json!({"slug":"large","section":"Pla"})),
            tool_call(3, "spec_get", json!({"slug":"large","full":true})),
            tool_call(4, "spec_get", json!({"slug":"large","section":"missing"})),
        ],
    )
    .await;
    let text = |index: usize| answers[index]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text(0).contains("call `spec_get`") && !text(0).contains("--full"));
    assert_eq!(text(1), section);
    assert_eq!(text(2), full);
    assert!(text(3).contains("No body section matched \"missing\".") && text(3).contains("  ## Plan ("));
    host.stop().await;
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
            tool_call(9, "spec_link", json!({ "slug": "mcp-spec", "id": "T-1", "slgu": "mcp-spec" })),
            tool_call(10, "spec_link", json!({ "slug": "mcp-spec", "id": "T-1", "remove": null })),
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
    assert!(
        text(&answers[3]).starts_with("mcp-spec — Over MCP [active · medium · revision 1]\n"),
        "{}",
        text(&answers[3])
    );
    assert!(text(&answers[3]).contains("  [x] (1) Reads back  (accepted"), "{}", text(&answers[3]));
    // A bad argument is refused before the host is asked, and its value is never repeated.
    assert_eq!(answers[4]["result"]["isError"], true);
    assert_eq!(answers[4]["result"]["_meta"]["errorCode"], "INVALID_ARGUMENT");
    assert!(!answers[4].to_string().contains("VALUE_CANARY"), "{}", answers[4]);
    assert_eq!(answers[5]["result"]["_meta"]["errorCode"], "UNKNOWN_TOOL");
    for (answer, says) in [
        (&answers[6], "spec_accept takes no field but accepted, seq, slug"),
        (&answers[7], "spec_accept's accepted: must be a boolean, not null"),
        (&answers[8], "spec_link takes no field but id, remove, slug"),
        (&answers[9], "spec_link's remove: must be a boolean, not null"),
    ] {
        assert_eq!(answer["result"]["isError"], true, "{answer}");
        assert_eq!(answer["result"]["_meta"]["errorCode"], "INVALID_ARGUMENT", "{answer}");
        assert!(text(answer).contains(says), "{}", text(answer));
        assert!(!text(answer).contains("undo") && !text(answer).contains("slgu"), "{}", text(answer));
    }

    // A worker reads specs and is offered nothing else of them: a write is refused unsent.
    let chief_env = [("CF4_MEMBER", chief.as_str()), ("CF4_ROLE", "chief")];
    ok(
        &host,
        &slug,
        &chief_env,
        &["task", "new", "Read the spec", "--brief", "Read mcp-spec", "--tier", "standard"],
        "",
    )
    .await;
    let links = mcp(
        &host,
        &slug,
        &chief,
        "chief",
        &[
            tool_call(11, "spec_link", json!({"slug":"mcp-spec","id":"T-1"})),
            tool_call(12, "spec_link", json!({"slug":"mcp-spec","id":"T-1","remove":true})),
        ],
    )
    .await;
    assert!(text(&links[0]).contains("— linked T-1"), "{links:?}");
    assert!(text(&links[1]).contains("— unlinked T-1"), "{links:?}");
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

/// Over the command line and over MCP alike: a spec says its revision, what is open of it in the other
/// threads and which of them its memory is from; a change of it is made from the revision read.
#[tokio::test]
async fn threads_read_and_change_one_spec_and_see_where_its_work_and_memory_are() {
    let (host, source) = host_with_project().await;
    let spec = ["spec", "create", "auth", "--title", "Auth"];
    ok(&host, &source, &[], &spec, "").await;
    ok(&host, &source, &[], &["project", "thread", "Billing"], "").await;
    let thread = format!("{source}-billing");

    let chief = host.live_grant(&source, "chief", None).await;
    let env = [("CF4_MEMBER", chief.as_str()), ("CF4_ROLE", "chief")];
    let save = ["memory", "save", "--kind", "finding", "--topic", "test", "--summary", "Tests are slow"];
    ok(&host, &source, &env, &save, "").await;
    ok(&host, &source, &env, &["spec", "link", "auth", "M-1"], "").await;
    for (title, open) in [("First", "1 linked task"), ("Second", "2 linked tasks")] {
        ok(&host, &source, &env, &["task", "new", title, "--brief", "Do it", "--spec", "auth"], "").await;
        let shown = ok(&host, &thread, &[], &["spec", "get", "auth"], "").await;
        assert!(shown.contains(&format!("\nOpen in other threads: {open}\n")), "{shown}");
        assert!(!shown.contains("Linked tasks:"), "{shown}");
    }

    // The thread it came from is named in the other alone.
    let billing = host.live_grant(&thread, "chief", None).await;
    let calls = [
        tool_call(1, "spec_get", json!({ "slug": "auth" })),
        tool_call(2, "memory_search", json!({})),
        tool_call(3, "spec_update", json!({ "slug": "auth", "title": "Sign in" })),
        tool_call(4, "spec_update", json!({ "slug": "auth", "title": "Sign in", "revision": 1 })),
        tool_call(5, "spec_get", json!({ "slug": "auth" })),
    ];
    let answers = mcp(&host, &thread, &billing, "chief", &calls).await;
    let text = |at: usize| answers[at]["result"]["content"][0]["text"].as_str().unwrap();
    let by_cli = ok(&host, &thread, &[], &["memory", "search"], "").await;
    for (shown, says) in [
        (text(0), "auth — Auth [active · medium · revision 1]\n"),
        (text(0), "\nOpen in other threads: 2 linked tasks\n"),
        (text(0), &format!("  M-1  finding/test  (linked, from {source})  Tests are slow\n")),
        (text(1), &format!("scope: project · thread: {source}\n")),
        (&by_cli, &format!("scope: project · thread: {source}\n")),
        (text(2), "Read it with spec_get (cf4 spec get <slug>), then give it as revision. Nothing was done."),
        (text(3), "auth [active · medium] — updated to revision 2\n"),
        (text(4), "auth — Sign in [active · medium · revision 2]\n"),
    ] {
        assert!(shown.contains(says), "missing {says:?} in:\n{shown}");
    }
    let here = ok(&host, &source, &env, &["spec", "get", "auth"], "").await;
    assert!(here.contains("  M-1  finding/test  (linked)  Tests are slow\n"), "{here}");
    assert!(here.contains("Linked tasks:") && !here.contains("Open in other threads"), "{here}");
    assert!(!ok(&host, &source, &env, &["memory", "search"], "").await.contains("thread:"));

    // The Chief that read revision 1 before the other changed it reads the spec again.
    let update = |revision| ["spec", "update", "auth", "--title", "Log in", "--revision", revision];
    let (code, _, err) = cf4(&host, &source, &env, &update("1"), "").await;
    assert!(code == 1 && err.contains("it is at revision 2 now. Read it again with cf4 spec get auth"), "{err}");
    let updated = ok(&host, &source, &env, &update("2"), "").await;
    assert!(updated.starts_with("auth [active · medium] — updated to revision 3\n"), "{updated}");
    host.stop().await;
}

/// `cf4 spec get <spec> --json`: the spec as the host gives it.
async fn spec_json(host: &MiniHost, slug: &str, spec: &str) -> Value {
    let got = ok(host, slug, &[], &["spec", "get", spec, "--json"], "").await;
    serde_json::from_str::<Value>(&got).unwrap()["spec"].clone()
}

#[tokio::test]
async fn only_owner_json_preserves_legacy_memory_metadata() {
    let (host, slug) = host_with_project().await;
    let (client, _) = HostClient::connect(&host.socket, "legacy-memory").await.unwrap();
    let chief = host.live_grant(&slug, "chief", None).await;
    let member = [("CF4_MEMBER", chief.as_str()), ("CF4_ROLE", "chief")];

    // Seed a legacy record over the wire. The CLI no longer offers these fields.
    let saved = mini_host::board_call(
        &client,
        Some(&chief),
        Some(&slug),
        BoardCall::MemorySave {
            kind: cf_proto::MemoryKind::Attempt,
            topic: cf_proto::MemoryTopic::Test,
            summary: Some("Test run failed".into()),
            basis: Some(cf_proto::MemoryBasis::Observed),
            limitation: None,
            attempt: Some(cf_proto::MemoryAttempt::Failed),
            verdict: None,
            task_id: None,
            supersedes: None,
        },
    )
    .await;
    assert!(matches!(saved, cf_proto::HostResponse::Board { .. }), "{saved:?}");
    let create = ["spec", "create", "legacy", "--title", "Legacy", "--criterion", "One", "--criterion", "Two"];
    ok(&host, &slug, &[], &create, "").await;
    ok(&host, &slug, &[], &["spec", "link", "legacy", "M-1"], "").await;

    for (args, path) in [
        (&["memory", "search", "--json"][..], "/hits/0/record"),
        (&["spec", "get", "legacy", "--json"], "/spec/linkedMemory/0"),
        (&["spec", "accept", "legacy", "1,2", "--json"], "/spec/linkedMemory/0"),
    ] {
        let owner = ok(&host, &slug, &[], args, "").await;
        let typed: cf_proto::BoardReply = serde_json::from_str(&owner).unwrap();
        let reply: Value = serde_json::from_str(&owner).unwrap();
        assert_eq!(serde_json::to_value(typed).unwrap(), reply);
        let record = reply.pointer(path).unwrap();
        assert_eq!(record["basis"], "observed");
        assert_eq!(record["attempt"], "failed");

        let agent = ok(&host, &slug, &member, args, "").await;
        let reply: Value = serde_json::from_str(&agent).unwrap();
        let record = reply.pointer(path).unwrap();
        assert_eq!(record["handle"], "M-1");
        assert!(record.get("basis").is_none() && record.get("attempt").is_none(), "{agent}");
    }

    let plain = ok(&host, &slug, &member, &["memory", "search"], "").await;
    let answers = mcp(&host, &slug, &chief, "chief", &[tool_call(1, "memory_search", json!({}))]).await;
    for text in [plain.as_str(), answers[0]["result"]["content"][0]["text"].as_str().unwrap()] {
        assert!(text.contains("M-1"), "{text}");
        assert!(!text.contains("basis:") && !text.contains("attempt:"), "{text}");
    }
    host.stop().await;
}

/// `accept` and `link` take a list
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

    let said = ok(&host, &slug, person, &["spec", "link", "batch", "T-1,M-1,T-2,M-2,T-1"], "").await;
    assert_eq!(
        said,
        "batch [active · medium] — linked T-1, M-1, T-2, M-2\nProgress: 2/4 criteria accepted · 0/2 tasks finished, 2 active\n"
    );
    let got = spec_json(&host, &slug, "batch").await;
    assert_eq!(
        (linked(&got, "linkedTasks", "id"), linked(&got, "linkedMemory", "handle")),
        (vec!["T-1".to_owned(), "T-2".to_owned()], vec!["M-1".to_owned(), "M-2".to_owned()])
    );
    assert_eq!(got["linkedMemory"][0]["basis"], "reported");
    // With `--json`, the last reply, whole.
    let as_json: Value = serde_json::from_str(
        &ok(&host, &slug, person, &["spec", "link", "batch", "M-2,M-1", "--remove", "--json"], "").await,
    )
    .unwrap();
    assert_eq!(as_json["reply"], "nativeSpec");
    assert_eq!(as_json["spec"]["linkedMemory"], json!([]));
    assert_eq!(as_json["spec"]["bodyMd"], "BODY_NEVER_ON_A_CHANGE");
    let said = ok(&host, &slug, person, &["spec", "link", "batch", "T-2,T-1", "--remove"], "").await;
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
        &["spec", "link", "batch", "T-1,M-1,PRIVATE_CANARY"],
        &["spec", "link", "batch", "M-1,T-0"],
        &["spec", "link", "batch", "T-1,", "--remove"],
    ] {
        let (code, out, err) = cf4(&host, &slug, person, line, "").await;
        assert!(code == 2 && out.is_empty() && err.starts_with("cf4: "), "{line:?}: {code} {out} {err}");
        assert!(!err.contains("PRIVATE_CANARY"), "{line:?} is repeated: {err}");
    }
    assert_eq!(spec_json(&host, &slug, "batch").await, before, "a refused list changed the spec");

    // The host refuses one: those before it stay applied, the rest are not tried.
    let (code, out, err) = cf4(&host, &slug, person, &["spec", "link", "batch", "T-1,T-99,T-2"], "").await;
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
fn only_the_chief_writes_specs_via_member_tools() {
    for role in MemberRole::ALL {
        let offered: Vec<&str> =
            cf4::catalog::tool_names_for(role).into_iter().filter(|name| name.starts_with("spec_")).collect();
        if role == MemberRole::Chief {
            assert_eq!(offered, [&["spec_list", "spec_get"][..], &WRITES].concat(), "{role:?}");
        } else {
            assert_eq!(offered, ["spec_list", "spec_get"], "{role:?}");
            for name in WRITES {
                let refused = cf4::catalog::call_for(role, name, &json!({ "slug": "native-specs" })).unwrap_err();
                assert_eq!(refused.code, "UNKNOWN_TOOL", "{role:?} {name}");
            }
        }
    }
    // Each tool maps to existing host calls.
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
            json!({ "slug": "native-specs", "revision": 1, "recheck_seqs": [2] }),
            BoardCall::NativeSpecUpdate {
                slug: s(),
                expected_revision: 1,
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
            "spec_status",
            json!({ "slug": "native-specs", "status": "paused" }),
            BoardCall::NativeSpecSetStatus { slug: s(), status: NativeSpecStatus::Paused },
        ),
        (
            "spec_status",
            json!({ "slug": "native-specs", "status": "active" }),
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
            "spec_link",
            json!({ "slug": "native-specs", "id": "T-3" }),
            BoardCall::NativeSpecLinkTask { slug: s(), task_id: "T-3".into() },
        ),
        (
            "spec_link",
            json!({ "slug": "native-specs", "id": "T-3", "remove": true }),
            BoardCall::NativeSpecUnlinkTask { slug: s(), task_id: "T-3".into() },
        ),
        (
            "spec_link",
            json!({ "slug": "native-specs", "id": "M-2" }),
            BoardCall::NativeSpecLinkMemory { slug: s(), handle: "M-2".into() },
        ),
        (
            "spec_link",
            json!({ "slug": "native-specs", "id": "M-2", "remove": true }),
            BoardCall::NativeSpecUnlinkMemory { slug: s(), handle: "M-2".into() },
        ),
    ] {
        assert_eq!(cf4::catalog::call_for(MemberRole::Chief, name, &args).unwrap(), call, "{name}");
        // Mutations carry an `op_id`; read-only calls carry none.
        let looks = matches!(name, "spec_list" | "spec_get");
        assert_eq!((call.is_durable_mutation(), call.is_read_only()), (!looks, looks), "{name}");
    }
}

#[tokio::test]
async fn task_new_links_specs_and_all_memory_kinds_before_first_cli_and_mcp_delivery() {
    let host = MiniHost::start().await;
    let (client, _) = HostClient::connect(&host.socket, "task-links").await.unwrap();
    let slug = start_project(
        &client,
        &host.project_dir,
        "task-links",
        &[
            ("chief", MemberRole::Chief, None, "cli-idle"),
            ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-idle"),
            ("w2", MemberRole::Worker, Some(Tier::Standard), "cli-idle"),
        ],
    )
    .await;
    let chief = host.live_grant(&slug, "chief", None).await;
    let chief_env = [("CF4_MEMBER", chief.as_str()), ("CF4_ROLE", "chief")];
    for spec in ["evidence", "gate"] {
        ok(&host, &slug, &[], &["spec", "create", spec, "--title", "Release evidence"], "").await;
    }
    let body = "## Inputs\n~~~md\n## Fake\n~~~\n## Résumé ##\nRelease details";
    ok(&host, &slug, &[], &["spec", "update", "evidence", "--revision", "1", "--body", "-"], body).await;
    ok(&host, &slug, &chief_env, &["task", "new", "Earlier", "--brief", "Record results", "--spec", "evidence"], "")
        .await;
    for (kind, summary, flags) in [
        ("decision", "Use SQLite", &[][..]),
        ("verification", "Tests passed", &["--verdict", "pass"]),
        ("finding", "Disk is slow", &[]),
    ] {
        let mut args = vec!["memory", "save", "--kind", kind, "--topic", "test", "--summary", summary, "--task", "T-1"];
        args.extend_from_slice(flags);
        ok(&host, &slug, &chief_env, &args, "").await;
    }
    let assert_context = |inbox: &str| {
        for expected in [
            "Linked spec context",
            "evidence [active",
            "Sections: Inputs, Résumé",
            "[decision/test] Use SQLite",
            "[verification/test · pass] Tests passed",
            "[finding/test] Disk is slow",
        ] {
            assert_eq!(inbox.matches(expected).count(), 1, "missing or repeated {expected}: {inbox}");
        }
        assert!(!inbox.contains("Project memory context"), "{inbox}");
        assert!(!inbox.contains("Fake") && !inbox.contains("Release details"), "{inbox}");
    };

    // The second spec is paused even though both workers are free.
    ok(&host, &slug, &[], &["spec", "status", "gate", "paused"], "").await;
    let held = ok(
        &host,
        &slug,
        &chief_env,
        &[
            "--json",
            "task",
            "new",
            "CLI work",
            "--brief",
            "First read",
            "--spec",
            "evidence,gate",
            "--spec",
            "evidence",
            "--role",
            "worker",
        ],
        "",
    )
    .await;
    let held: Value = serde_json::from_str(&held).unwrap();
    assert_eq!(held["task"]["state"], "lined", "{held}");
    assert!(held["task"]["assignee"].is_null(), "{held}");
    ok(&host, &slug, &[], &["spec", "status", "gate", "active"], "").await;
    let worker = host.live_grant(&slug, "w1", Some(2)).await;
    let inbox = ok(&host, &slug, &[("CF4_MEMBER", &worker)], &["inbox"], "").await;
    assert_context(&inbox);
    assert!(inbox.contains("gate [active") && inbox.contains("CLI work"), "{inbox}");
    let heading = inbox.split_once("Sections: Inputs, ").unwrap().1.lines().next().unwrap();

    let create = tool_call(
        1,
        "task_new",
        json!({
            "title":"MCP work", "brief":"Second read", "role":"worker", "specs":["evidence"]
        }),
    );
    let created = mcp(&host, &slug, &chief, "chief", &[create]).await;
    assert_eq!(created[0]["result"]["isError"], false, "{created:?}");
    // Both section reads must see the same linked task count in the progress header.
    let section =
        ok(&host, &slug, &[("CF4_MEMBER", &worker)], &["spec", "get", "evidence", "--section", heading], "").await;
    assert!(section.ends_with("## Résumé ##\nRelease details\n") && !section.contains("Fake"), "{section}");
    let worker = host.live_grant(&slug, "w2", Some(3)).await;
    let reads =
        [tool_call(1, "inbox_read", json!({})), tool_call(2, "spec_get", json!({"slug":"evidence","section":heading}))];
    let answers = mcp(&host, &slug, &worker, "worker", &reads).await;
    assert_eq!(answers[0]["result"]["isError"], false, "{answers:?}");
    assert_eq!(answers[1]["result"]["content"][0]["text"], section);
    let inbox = answers[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert_context(inbox);
    assert!(!inbox.contains("gate [active") && inbox.contains("MCP work"), "{inbox}");
    host.stop().await;
}

#[tokio::test]
async fn blind_task_inboxes_and_searches_are_isolated_with_or_without_spec_links() {
    for linked in [false, true] {
        let (host, slug) = host_with_project().await;
        let chief = host.live_grant(&slug, "chief", None).await;
        let env = [("CF4_MEMBER", chief.as_str()), ("CF4_ROLE", "chief")];
        ok(&host, &slug, &env, &["spec", "create", "private-spec", "--title", "Private title"], "").await;
        ok(
            &host,
            &slug,
            &env,
            &["memory", "save", "--kind", "finding", "--topic", "test", "--summary", "Private result"],
            "",
        )
        .await;
        ok(&host, &slug, &env, &["spec", "link", "private-spec", "M-1"], "").await;
        let mut args = vec!["task", "new", "Audit", "--brief", "Review independently", "--role", "worker", "--blind"];
        if linked {
            args.extend(["--spec", "private-spec"]);
        }
        ok(&host, &slug, &env, &args, "").await;
        let spec = spec_json(&host, &slug, "private-spec").await;
        assert_eq!(spec["linkedTasks"].as_array().unwrap().len(), usize::from(linked));
        let grant = host.live_grant(&slug, "w1", Some(1)).await;
        let answers = mcp(
            &host,
            &slug,
            &grant,
            "worker",
            &[
                tool_call(1, "inbox_read", json!({})),
                tool_call(2, "memory_search", json!({})),
                tool_call(3, "spec_list", json!({})),
            ],
        )
        .await;
        assert_eq!(answers[0]["result"]["isError"], false, "{answers:?}");
        let inbox = answers[0]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(inbox.contains("Review independently"), "{inbox}");
        for hidden in
            ["Linked spec context", "Project memory context", "private-spec", "Private title", "Private result"]
        {
            assert!(!inbox.contains(hidden), "{inbox}");
        }
        for answer in [&answers[1], &answers[2]] {
            assert_eq!(answer["result"]["_meta"]["errorCode"], "BOARD_REFUSED", "{answer}");
            assert_eq!(answer["result"]["_meta"]["hostCode"], "not-allowed", "{answer}");
        }
        host.stop().await;
    }
}

/// `T-1916`: a spec shows its linked tasks' memory as it is read, beside what
/// is linked to it by hand — each entry once, saying which — on the command line and over MCP.
#[tokio::test]
async fn a_spec_shows_its_linked_tasks_decisions_beside_what_is_linked_by_hand() {
    let (host, slug) = host_with_project().await;
    let person: &[(&str, &str)] = &[];
    let chief = host.live_grant(&slug, "chief", None).await;
    let chief_env = [("CF4_MEMBER", chief.as_str()), ("CF4_ROLE", "chief")];
    ok(&host, &slug, person, &["spec", "create", "evidence", "--title", "Evidence"], "").await;
    ok(&host, &slug, &chief_env, &["task", "new", "Build", "--brief", "Build it", "--tier", "standard"], "").await;
    let worker = host.live_grant(&slug, "w1", Some(1)).await;
    let worker_env = [("CF4_MEMBER", worker.as_str()), ("CF4_ROLE", "worker")];
    for (kind, summary) in [("decision", "Pick SQLite"), ("finding", "Disk is slow")] {
        let save = ["memory", "save", "--kind", kind, "--topic", "choice", "--summary", summary];
        ok(&host, &slug, &worker_env, &save, "").await;
    }

    ok(&host, &slug, person, &["spec", "link", "evidence", "T-1"], "").await;
    let derived = ok(&host, &slug, person, &["spec", "get", "evidence"], "").await;
    assert!(derived.ends_with("Linked memory:\n  M-1  decision/choice  (via T-1)  Pick SQLite\n  M-2  finding/choice  (via T-1)  Disk is slow\n"), "{derived}");

    for handle in ["M-1", "M-2"] {
        ok(&host, &slug, person, &["spec", "link", "evidence", handle], "").await;
    }
    let both = "Linked memory:\n  M-1  decision/choice  (linked, via T-1)  Pick SQLite\n  \
                M-2  finding/choice  (linked, via T-1)  Disk is slow\n";
    let shown = ok(&host, &slug, person, &["spec", "get", "evidence"], "").await;
    assert!(shown.ends_with(both), "{shown}");
    let answers =
        mcp(&host, &slug, &worker, "worker", &[tool_call(1, "spec_get", json!({ "slug": "evidence" }))]).await;
    let over_mcp = answers[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(over_mcp.ends_with(both), "{over_mcp}");
    host.stop().await;
}

#[test]
fn a_blind_view_never_prints_status_priority_acceptors_tasks_or_memory() {
    let criterion = |seq, text: &str| SpecCriterionView {
        seq,
        text: text.into(),
        accepted: true,
        accepted_by: Some("chief-acceptor".into()),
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
        revision: 7,
        tasks_elsewhere: 3,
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
            explicit_link: true,
            origin_thread: Some("Billing".into()),
            via_task_id: Some("T-4".into()),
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
        "chief-acceptor",
        "accepted",
        "recheck",
        "[x]",
        "Private design",
        "Milestone",
        "T-4",
        "rev-earlier",
        "M-9",
        "revision",
        "other threads",
        "Billing",
        "verdict",
        "fail",
    ] {
        assert!(!shown.contains(never), "blind view leaks {never:?}:\n{shown}");
    }
}

/// `[NS-06]` End-to-end real-host verification gate:
/// - Same-folder multi-project isolation including deletion of Project A leaving Project B's specs intact.
/// - `--blind` task non-disclosure over real host (denied export/list/writes, zero slug oracle,
///   strictly neutral projection on a linked spec).
/// - Multi-spec Pause/Resume (pause wins across linked specs, cancelled tasks stay cancelled on resume).
/// - Full persistence across `project close`, `project archive` (read/export allowed; writes refused),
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

    let person: &[(&str, &str)] = &[];

    // 1. Both projects in the shared folder hold a spec of the same slug, then Project A is closed
    // and permanently removed — Project B's spec must remain whole.
    for project in [&proj_a, &proj_b] {
        let create = [
            "spec",
            "create",
            "payments",
            "--title",
            "Payments Hardening",
            "--priority",
            "high",
            "--objective",
            "Idempotent charge retries.",
            "--body",
            "## Phase 1: Ledger\n\nInternal details SECRET_BODY_TEXT.",
            "--criterion",
            "Duplicate charge keys return original receipt",
            "--criterion",
            "Expired idempotency keys fail safely",
        ];
        ok(&host, project, person, &create, "").await;
    }
    ok(&host, &proj_a, person, &["project", "close"], "").await;
    ok(&host, &proj_a, person, &["project", "remove"], "").await;

    let b_after_delete = ok(&host, &proj_b, person, &["spec", "get", "payments"], "").await;
    assert!(
        b_after_delete.starts_with("payments — Payments Hardening [active · high · revision 1]"),
        "{b_after_delete}"
    );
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
            "--revision",
            "1",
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
    ok(&host, &proj_b, person, &["spec", "link", "payments", "M-1"], "").await;

    // 3. `--blind` task non-disclosure over real host (`cf4` CLI):
    // Create a blind review task (T-1) assigned to `r1`.
    ok(
        &host,
        &proj_b,
        &chief_env,
        &[
            "task",
            "new",
            "Blind payments audit",
            "--brief",
            "Verify idempotency",
            "--role",
            "reviewer",
            "--tier",
            "standard",
            "--blind",
        ],
        "",
    )
    .await;
    let blind_grant = host.live_grant(&proj_b, "r1", Some(1)).await;
    let blind_env = [("CF4_MEMBER", blind_grant.as_str()), ("CF4_ROLE", "reviewer")];
    // Its task read, so that no reply below says it waits.
    ok(&host, &proj_b, &blind_env, &["inbox"], "").await;

    // Denied export, list, writes, and unlinked/missing get with identical non-oracle refusal error!
    let (c_unlinked, _, err_unlinked) = cf4(&host, &proj_b, &blind_env, &["spec", "get", "payments"], "").await;
    let (c_missing, _, err_missing) = cf4(&host, &proj_b, &blind_env, &["spec", "get", "does-not-exist"], "").await;
    assert_ne!(c_unlinked, 0);
    assert_eq!(c_unlinked, c_missing);
    assert_eq!(err_unlinked, err_missing, "blind get must not leak slug existence oracle");

    for denied in
        [&["spec", "list"][..], &["spec", "export", "payments"][..], &["spec", "status", "payments", "paused"][..]]
    {
        let (code, out, err) = cf4(&host, &proj_b, &blind_env, denied, "").await;
        assert_ne!(code, 0, "blind caller must be denied {denied:?}: out={out}");
        assert!(out.is_empty(), "{denied:?}: {out}");
        assert!(!err.contains("payments") && !err.contains("PRIOR_VERDICT_SECRET"), "{denied:?}: {err}");
    }

    // Link `payments` to blind task T-1 -> blind caller gets strictly neutral view!
    ok(&host, &proj_b, person, &["spec", "link", "payments", "T-1"], "").await;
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
    for opts in [&["--section", "private"][..], &["--full"]] {
        let args = [&["spec", "get", "payments"][..], opts].concat();
        assert_eq!(ok(&host, &proj_b, &blind_env, &args, "").await, blind_view);
    }
    let answers = mcp(
        &host,
        &proj_b,
        &blind_grant,
        "reviewer",
        &[
            tool_call(1, "spec_get", json!({"slug":"payments","section":"private"})),
            tool_call(2, "spec_get", json!({"slug":"payments","full":true})),
        ],
    )
    .await;
    assert_eq!(answers.len(), 2);
    for answer in answers {
        assert_eq!(answer["result"]["content"][0]["text"], blind_view);
    }
    for forbidden in ["SECRET_BODY_TEXT", "PRIOR_VERDICT_SECRET", "accepted", "recheck", "high", "active", "M-1", "T-1"]
    {
        assert!(!blind_view.contains(forbidden), "blind view leaked {forbidden:?}:\n{blind_view}");
    }

    // 4. Multi-spec Pause/Resume & cancelled-task non-revival on real host:
    // Pause both `payments` and `webhooks`, create T-2 (linked to both) & T-3 (linked and cancelled).
    ok(&host, &proj_b, person, &["spec", "status", "payments", "paused"], "").await;
    ok(&host, &proj_b, person, &["spec", "status", "webhooks", "paused"], "").await;
    ok(
        &host,
        &proj_b,
        &chief_env,
        &["task", "new", "Held work", "--brief", "Wait for resume", "--tier", "standard"],
        "",
    )
    .await;
    ok(&host, &proj_b, person, &["spec", "link", "payments", "T-2"], "").await;
    ok(&host, &proj_b, person, &["spec", "link", "webhooks", "T-2"], "").await;
    ok(
        &host,
        &proj_b,
        &chief_env,
        &["task", "new", "Cancelled work", "--brief", "Will cancel", "--tier", "standard"],
        "",
    )
    .await;
    ok(&host, &proj_b, person, &["spec", "link", "payments", "T-3"], "").await;
    ok(&host, &proj_b, person, &["task", "cancel", "T-3", "obsolete"], "").await;

    // Resume `payments` while `webhooks` stays paused -> pause wins for T-2; T-3 stays cancelled!
    ok(&host, &proj_b, person, &["spec", "status", "payments", "active"], "").await;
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
    ok(&host, &proj_b, person, &["spec", "status", "webhooks", "active"], "").await;
    let payments_after_both_resumed = ok(&host, &proj_b, person, &["spec", "get", "payments"], "").await;
    assert!(!payments_after_both_resumed.contains("[paused spec]"), "{payments_after_both_resumed}");
    assert!(payments_after_both_resumed.contains("T-3  cancelled"), "{payments_after_both_resumed}");

    // Pause `webhooks` again so we verify paused status also survives close/archive/restart/restore/switch.
    ok(&host, &proj_b, person, &["spec", "status", "webhooks", "paused"], "").await;

    // 5. Persistence across Close -> Archive (read/export allowed; writes refused) -> Restore ->
    // Full Host Restart (`host.restart()`) -> Resume -> Member Switch (`cli-idle` -> `mcp-idle`).
    ok(&host, &proj_b, person, &["project", "close"], "").await;
    ok(&host, &proj_b, person, &["project", "archive"], "").await;

    // Archived project: read and export succeed; writes are refused!
    let archived_get = ok(&host, &proj_b, person, &["spec", "get", "payments"], "").await;
    assert!(archived_get.starts_with("payments — Payments Hardening"), "{archived_get}");
    let archived_export = ok(&host, &proj_b, person, &["spec", "export", "payments"], "").await;
    assert!(archived_export.contains("Payments Hardening"), "{archived_export}");
    let archived_write = ["spec", "update", "payments", "--revision", "2", "--title", "Renamed"];
    let (c_arch_write, _, err_arch_write) = cf4(&host, &proj_b, person, &archived_write, "").await;
    assert_ne!(c_arch_write, 0, "archived project must refuse spec writes");
    assert!(err_arch_write.contains("archived"), "{err_arch_write}");

    // Restore, restart the entire HostServer from SQLite on disk, resume, and switch Chief's harness!
    ok(&host, &proj_b, person, &["project", "restore"], "").await;
    drop(client);
    host.restart().await;
    ok(&host, &proj_b, person, &["project", "resume"], "").await;
    ok(&host, &proj_b, person, &["team", "switch", "chief", "--harness", "mcp-idle", "--now"], "").await;

    // Verify EVERY piece of Native Spec state survived intact across archive, restore, restart, and switch!
    let survived_payments = ok(&host, &proj_b, person, &["spec", "get", "payments"], "").await;
    for expected in [
        "payments — Payments Hardening [active · high · revision 2]",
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
        survived_webhooks.starts_with("webhooks — Webhooks [paused · medium · revision 1]"),
        "paused status lost across restart/archive/restore:\n{survived_webhooks}"
    );
    // And bundled Specmint still placed NOTHING in host.home/integrations!
    assert!(!host.home.join("integrations").exists(), "Specmint integrations folder must never be created");

    host.stop().await;
}
