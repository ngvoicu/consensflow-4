#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Offline `[OE-07]` end-to-end integration proof suite for Alpha.34 W2B:
//! - `Hello` capability advertisement (`"project-memory"`, `"task-checks"`) both direct and
//!   through `LocalCliProxy`.
//! - Real `cf4` CLI flows (`memory save` inline/`-`/`--file`, `memory search` plain & `--json`
//!   with diacritics and partial-term ranking, `task new --checks --blind`, `task edit --checks`,
//!   `task finish --memory`, `task check --memory`, `task show` visibility, honest blind-boundary
//!   help docs).
//! - Real `cf4 mcp member` (peer-PID verified inside stand-in PTY): Counsel catalog omits
//!   `memory_save` & includes `memory_search`; raw RPC hard-refuses Counsel memory writes.
//! - Host-enforced persisted `--blind` (`B2`) verified across ALL 4 surfaces — CLI, MCP,
//!   multiplexed remote transport (`LocalCliProxy`), and direct raw `HostRequest::Board` frames —
//!   plus persistence across `MiniHost::restart()` and fail-closed teardown after `task finish`.

use std::fs::File;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use cf_harness::{
    Conversation, DeliveryDoor, Flag, Harness, HarnessMeta, LaunchFile, LaunchSpec, McpServer, MemberLaunch, Named,
    StatusSource,
};
use cf_host::proxy::LocalCliProxy;
use cf_host::session::{HelloOptions, HostSession};
use cf_host::{wire, HostClient};
use cf_process::Program;
use cf_proto::{
    BoardCall, BoardReply, HostRequest, HostResponse, MemberRole, MemoryBasis, MemoryContribution, MemoryKind,
    MemoryLimitation, MemoryTopic, Tier,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout, Instant};

#[path = "common/mini_host.rs"]
mod mini_host;
use mini_host::{board_call, sh_meta, start_project, MiniHost};

const LIMIT: Duration = Duration::from_secs(30);

const STANDIN: &str = r#"io=$1
stty raw -echo 2>/dev/null
exec 3<&0 4<>"$io/ev"
cat -u <&3 3<&- 4>&- >"$io/keys" &
printf '\033]7501;state=idle\007'
while read -r what which rest; do
  case $what in
    state) printf '\033]7501;state=%s:app=standin\007' "$which" ;;
    child)
      (
        sh "$io/child.$which" 3<&- 4>&- &
        printf 'child %s %s\n' "$which" "$!" >&4
        wait "$!"
        printf 'ended %s %s\n' "$which" "$?" >&4
      ) &
      ;;
  esac
done <"$io/ctl"
"#;

struct LaunchInfo {
    terminal: String,
    io: PathBuf,
    grant: String,
    mcp: Option<McpServer>,
}

struct StandInHarness {
    id: &'static str,
    scratch: PathBuf,
    counter: Arc<AtomicUsize>,
    launched: mpsc::UnboundedSender<LaunchInfo>,
}

impl Harness for StandInHarness {
    fn id(&self) -> &'static str {
        self.id
    }

    fn meta(&self) -> HarnessMeta {
        sh_meta(self.id, true)
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn board_link(&self) -> bool {
        true
    }

    fn launch(&self, launch: &MemberLaunch<'_>) -> LaunchSpec {
        let io = self.scratch.join(format!("io{}", self.counter.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&io).unwrap();
        make_fifos(&io, &["ctl", "ev", "keys"]);
        let script = launch.launch_dir.join("standin.sh");
        let grant_file = launch.launch_dir.join("grant.txt");
        let terminal = launch.launch_dir.file_name().unwrap().to_string_lossy().into_owned();
        let grant =
            launch.agent_env.iter().find(|(k, _)| k == "CF4_MEMBER").map(|(_, v)| v.clone()).unwrap_or_default();
        let named = match launch.conversation {
            Some(Conversation::New { .. } | Conversation::TakeUp { .. }) => Named::AsAsked,
            None => Named::NotKept,
        };
        let _ =
            self.launched.send(LaunchInfo { terminal, io: io.clone(), grant: grant.clone(), mcp: launch.mcp.cloned() });
        LaunchSpec {
            program: "sh".to_owned(),
            args: vec![script.to_string_lossy().into_owned(), io.to_string_lossy().into_owned()],
            env: launch.agent_env.to_vec(),
            files: vec![
                LaunchFile { path: script, contents: STANDIN.to_owned() },
                LaunchFile { path: grant_file, contents: grant },
            ],
            door: DeliveryDoor::TypedLine { enter_after_ms: 40 },
            status: StatusSource { settle_ms: 50, first_turn_within_ms: 0, passive_permission_block: None },
            briefed: true,
            conversation: named,
        }
    }
}

fn make_fifos(dir: &Path, names: &[&str]) {
    let out = Program::new("mkfifo").args(names.iter().map(|n| dir.join(n))).output().unwrap();
    assert!(out.success(), "mkfifo failed: {out:?}");
}

fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

fn into_pipe(pipe: PathBuf) -> std::sync::mpsc::Sender<String> {
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let Ok(mut file) = File::create(pipe) else { return };
        while let Ok(line) = rx.recv() {
            if writeln!(file, "{line}").is_err() {
                return;
            }
        }
    });
    tx
}

fn out_of_pipe(pipe: PathBuf) -> mpsc::UnboundedReceiver<String> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let Ok(file) = File::open(pipe) else { return };
        for line in BufReader::new(file).lines() {
            let Ok(line) = line else { return };
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    rx
}

async fn within<T>(what: &str, fut: impl std::future::Future<Output = T>) -> T {
    timeout(LIMIT, fut).await.unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

struct McpReply {
    is_error: bool,
    error_code: Option<String>,
    host_code: Option<String>,
    text: String,
}

struct McpChild {
    say: std::sync::mpsc::Sender<String>,
    hear: mpsc::UnboundedReceiver<String>,
    next_id: i64,
    tool_names: Vec<String>,
}

impl McpChild {
    async fn call(&mut self, name: &str, arguments: Value) -> McpReply {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        });
        self.say.send(req.to_string()).unwrap();
        let line = within(&format!("MCP reply for {name}"), self.hear.recv())
            .await
            .unwrap_or_else(|| panic!("MCP server closed before answering {name}"));
        let msg: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad MCP JSON {line:?}: {e}"));
        assert_eq!(msg["id"], json!(id), "{msg}");
        let result = &msg["result"];
        let text = result["content"][0]["text"].as_str().unwrap_or_default().to_owned();
        let is_error = result["isError"].as_bool().unwrap_or(false);
        let error_code = result.pointer("/_meta/errorCode").and_then(Value::as_str).map(str::to_owned);
        let host_code = result.pointer("/_meta/hostCode").and_then(Value::as_str).map(str::to_owned);
        McpReply { is_error, error_code, host_code, text }
    }
}

struct Pane {
    launch: LaunchInfo,
    ctl: std::sync::mpsc::Sender<String>,
    _ev: mpsc::UnboundedReceiver<String>,
    child_seq: usize,
}

impl Pane {
    fn from_launch(launch: LaunchInfo) -> Self {
        let ctl = into_pipe(launch.io.join("ctl"));
        let ev = out_of_pipe(launch.io.join("ev"));
        // Drain keys pipe so PTY writes never block.
        let keys_path = launch.io.join("keys");
        std::thread::spawn(move || {
            if let Ok(mut f) = File::open(keys_path) {
                let _ = std::io::copy(&mut f, &mut std::io::sink());
            }
        });
        Self { launch, ctl, _ev: ev, child_seq: 0 }
    }

    async fn spawn_mcp_member(&mut self) -> McpChild {
        let mcp = self.launch.mcp.as_ref().expect("spawn_mcp_member requires a board_link harness");
        let n = self.child_seq;
        self.child_seq += 1;
        let in_name = format!("in.{n}");
        let out_name = format!("out.{n}");
        make_fifos(&self.launch.io, &[&in_name, &out_name]);
        let in_path = self.launch.io.join(&in_name);
        let out_path = self.launch.io.join(&out_name);
        let err_path = self.launch.io.join(format!("err.{n}"));
        let script_path = self.launch.io.join(format!("child.{n}"));

        let mut lines = vec![format!(
            "exec <{} >{} 2>{}",
            quoted(&in_path.to_string_lossy()),
            quoted(&out_path.to_string_lossy()),
            quoted(&err_path.to_string_lossy()),
        )];
        for (k, v) in &mcp.env {
            lines.push(format!("export {k}={}", quoted(v)));
        }
        let args: Vec<String> = mcp.args.iter().map(|a| quoted(a)).collect();
        lines.push(format!("exec {} {}", quoted(&mcp.command), args.join(" ")));
        std::fs::write(&script_path, lines.join("\n") + "\n").unwrap();

        let say = into_pipe(in_path);
        let hear = out_of_pipe(out_path);
        self.ctl.send(format!("child {n}")).unwrap();

        let mut child = McpChild { say, hear, next_id: 1, tool_names: Vec::new() };
        let init = json!({
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "oe07", "version": "1" }
            }
        });
        child.say.send(init.to_string()).unwrap();
        let init_resp = within("MCP initialize", child.hear.recv()).await.unwrap();
        let init_val: Value = serde_json::from_str(&init_resp).unwrap();
        assert_eq!(init_val["id"], json!(0), "{init_val}");

        child.say.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string()).unwrap();
        let list_id = child.next_id;
        child.next_id += 1;
        child.say.send(json!({"jsonrpc": "2.0", "id": list_id, "method": "tools/list"}).to_string()).unwrap();
        let list_resp = within("MCP tools/list", child.hear.recv()).await.unwrap();
        let list_val: Value = serde_json::from_str(&list_resp).unwrap();
        assert_eq!(list_val["id"], json!(list_id), "{list_val}");
        child.tool_names = list_val["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_owned))
            .collect();
        child
    }
}

async fn next_launch(rx: &mut mpsc::UnboundedReceiver<LaunchInfo>, wanted: &str) -> Pane {
    let deadline = Instant::now() + LIMIT;
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        let info = timeout(rem, rx.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for launch {wanted}"))
            .unwrap_or_else(|| panic!("launch channel closed before {wanted}"));
        if info.terminal == wanted {
            return Pane::from_launch(info);
        }
    }
}

fn assert_board_not_allowed(resp: HostResponse, context: &str) {
    match resp {
        HostResponse::Error { code, .. } if code == "not-allowed" => {}
        other => panic!("expected not-allowed for {context}, got {other:?}"),
    }
}

#[tokio::test]
async fn oe07_hello_capabilities_cli_memory_and_non_blocking_checks_end_to_end() {
    let host = MiniHost::start().await;

    // 1. Hello advertises `"project-memory"` and `"task-checks"`.
    let (session, info) = HostSession::connect_local(&host.socket, HelloOptions::local("oe07-cap")).await.unwrap();
    assert!(info.capabilities.iter().any(|c| c == "project-memory"), "{:?}", info.capabilities);
    assert!(info.capabilities.iter().any(|c| c == "task-checks"), "{:?}", info.capabilities);
    session.close();

    // 2. Honest blind-boundary documentation appears in `--help`.
    let (code, help_out, _) = host.run_cf4(&["--help"], &[], "").await;
    assert_eq!(code, 0);
    let help_flat = help_out.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(help_flat.contains("memory search"), "{help_out}");
    assert!(help_flat.contains("memory save"), "{help_out}");
    assert!(help_flat.contains("--checks"), "{help_out}");
    assert!(help_flat.contains("--blind"), "{help_out}");
    assert!(
        help_flat.contains(
            "shared workspace files, external tools, and personal harness memory lie outside CF4's host boundary"
        ),
        "help must honestly document blind isolation boundary: {help_out}"
    );

    let (client, _) = HostClient::connect(&host.socket, "oe07-cli").await.unwrap();
    let slug = start_project(
        &client,
        &host.project_dir,
        "oe07-cli",
        &[
            ("chief", MemberRole::Chief, None, "cli-idle"),
            ("lead1", MemberRole::Lead, None, "cli-idle"),
            ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-idle"),
            ("w2", MemberRole::Worker, Some(Tier::Light), "cli-idle"),
            ("counsel1", MemberRole::Counsel, None, "cli-idle"),
        ],
    )
    .await;

    let chief_grant = host.live_grant(&slug, "chief", None).await;
    let counsel_grant = host.live_grant(&slug, "counsel1", None).await;
    let chief_env = [("CF4_MEMBER", chief_grant.as_str()), ("CF4_PROJECT", slug.as_str())];
    let counsel_env = [("CF4_MEMBER", counsel_grant.as_str()), ("CF4_PROJECT", slug.as_str())];
    let person_env = [("CF4_PROJECT", slug.as_str())];

    // 3. CLI `memory save` inline, via `--summary -` (stdin), and via `--file <path>`, plus supersession.
    let (c, out, err) = host
        .run_cf4(
            &[
                "memory",
                "save",
                "--kind",
                "decision",
                "--topic",
                "choice",
                "--basis",
                "observed",
                "--limitation",
                "none_stated",
                "--summary",
                "Café ședință retry backoff alpha beta gamma",
            ],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(out.contains("M-1"), "{out}");
    assert!(!out.contains("backoff"), "MemorySaved output must NOT echo summary: {out}");

    let (c, out, err) = host
        .run_cf4(
            &["memory", "save", "--kind", "finding", "--topic", "risk", "--basis", "reported", "--summary", "-"],
            &chief_env,
            "alpha beta partial match note via stdin\n",
        )
        .await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(out.contains("M-2"), "{out}");

    let summary_file = host.home.join("mem-summary.txt");
    std::fs::write(&summary_file, "Superseding retry backoff choice from file").unwrap();
    let (c, out, err) = host
        .run_cf4(
            &[
                "memory",
                "save",
                "--kind",
                "decision",
                "--topic",
                "choice",
                "--basis",
                "observed",
                "--supersedes",
                "M-1",
                "--file",
                summary_file.to_str().unwrap(),
            ],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(out.contains("M-3"), "{out}");

    // 4. CLI `memory search` plain rendering & `--json` (diacritics, partial-term, history, epistemic labels).
    let (c, out, err) = host.run_cf4(&["memory", "search", "--history", "cafe sedinta"], &person_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(out.contains("M-1"), "{out}");
    assert!(out.contains("author observed"), "must label observed basis honestly: {out}");
    assert!(out.contains("freshness: unknown"), "must label freshness unknown: {out}");
    assert!(out.contains("superseded by: M-3"), "{out}");
    assert!(out.contains("matched:"), "{out}");
    assert!(!out.contains("host verified") && !out.contains("verified current"), "{out}");

    let (c, json_out, err) =
        host.run_cf4(&["memory", "search", "--json", "alpha beta missingterm"], &person_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    let parsed: Value = serde_json::from_str(&json_out).unwrap();
    let hits = parsed["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "M-1 is superseded so M-2 matches 2/3 partial terms: {parsed}");
    assert_eq!(hits[0]["record"]["handle"], "M-2");
    assert_eq!(hits[0]["matchedTerms"], json!(["alpha", "beta"]));

    // 5. Non-blocking `--checks` end-to-end via CLI + coordinator-only visibility + `task edit --checks`.
    let (c, t1_out, err) =
        host.run_cf4(&["task", "new", "Open impl", "--brief", "Build module", "--to", "w1"], &chief_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(t1_out.contains("T-1"), "{t1_out}");

    let (c, t2_out, err) = host
        .run_cf4(
            &["task", "new", "Parallel check", "--brief", "Inspect T-1", "--to", "w2", "--checks", "T-1"],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(t2_out.contains("T-2"), "{t2_out}");
    assert!(!t2_out.contains("Checks:"), "mutation reply must strip checks: {t2_out}");

    // Backlog task edited with `task edit --checks` via CLI.
    let (c, t_bk_out, err) =
        host.run_cf4(&["task", "new", "Backlog review", "--brief", "Later review"], &chief_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(t_bk_out.contains("T-3"), "{t_bk_out}");
    let (c, edit_out, err) = host.run_cf4(&["task", "edit", "T-3", "--checks", "T-1,T-2"], &chief_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(!edit_out.contains("Checks:"), "task edit reply must strip checks: {edit_out}");
    let (c, show_bk, err) = host.run_cf4(&["task", "show", "T-3"], &chief_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(show_bk.contains("Checks: T-1, T-2"), "{show_bk}");

    // T-2 is dispatched immediately (not blocked in line) and `w2` receives its live grant!
    let w2_grant = host.live_grant(&slug, "w2", Some(2)).await;
    let w2_env = [("CF4_MEMBER", w2_grant.as_str()), ("CF4_PROJECT", slug.as_str())];

    // Person & Chief see `Checks: T-1` on `task show T-2`; Worker & Counsel do NOT!
    let (c, chief_show, err) = host.run_cf4(&["task", "show", "T-2"], &chief_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(chief_show.contains("Checks: T-1"), "{chief_show}");

    let (c, w2_show, err) = host.run_cf4(&["task", "show", "T-2"], &w2_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(!w2_show.contains("Checks:"), "worker must not see Checks: {w2_show}");

    let (c, counsel_show, err) = host.run_cf4(&["task", "show", "T-2"], &counsel_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(!counsel_show.contains("Checks:"), "counsel must not see Checks: {counsel_show}");

    // 6. `task finish --memory` & `task check --memory` end-to-end via CLI.
    let (c, feat_out, err) =
        host.run_cf4(&["task", "new", "Feature F", "--brief", "Lead feature", "--to", "lead1"], &chief_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(feat_out.contains("T-4"), "{feat_out}");
    let lead_grant = host.live_grant(&slug, "lead1", None).await;
    let lead_env = [("CF4_MEMBER", lead_grant.as_str()), ("CF4_PROJECT", slug.as_str())];

    let (c, _, err) = host
        .run_cf4(
            &[
                "task",
                "finish",
                "T-4",
                "--outcome",
                "partial",
                "--memory",
                "attempt",
                "--topic",
                "change",
                "--attempt",
                "succeeded",
                "--basis",
                "observed",
                "--limitation",
                "partial",
                "--summary",
                "Feature F partial rollout completed",
                "Feature F finished partially",
            ],
            &lead_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "stderr: {err}");

    let (c, _, err) = host
        .run_cf4(
            &[
                "task",
                "check",
                "T-4",
                "--memory",
                "verification",
                "--topic",
                "test",
                "--verdict",
                "pass",
                "--basis",
                "observed",
                "--summary",
                "Feature F integration check passed",
                "Ran integration suite",
            ],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "stderr: {err}");

    let (c, search_out, err) =
        host.run_cf4(&["memory", "search", "Feature F integration check"], &person_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(search_out.contains("Feature F integration check passed"), "{search_out}");
    assert!(search_out.contains("outcome: partial"), "must show task_outcome separately: {search_out}");
    assert!(search_out.contains("verdict: pass"), "must show verdict separately: {search_out}");

    host.stop().await;
}

#[tokio::test]
async fn oe07_mcp_counsel_and_blind_isolation_across_cli_mcp_remote_proxy_and_raw_rpc() {
    let tmp = tempfile::tempdir().unwrap();
    let scratch = tmp.path().join("io");
    std::fs::create_dir_all(&scratch).unwrap();
    let (tx, mut launches) = mpsc::unbounded_channel();
    let harness: Arc<dyn Harness> =
        Arc::new(StandInHarness { id: "standin", scratch, counter: Arc::new(AtomicUsize::new(0)), launched: tx });
    let mut host = MiniHost::start_with_lines(tmp, vec![harness]).await;
    let (client, _) = HostClient::connect(&host.socket, "oe07-full").await.unwrap();

    let slug = start_project(
        &client,
        &host.project_dir,
        "oe07-blind",
        &[
            ("chief", MemberRole::Chief, None, "standin"),
            ("w1", MemberRole::Worker, Some(Tier::Standard), "standin"),
            ("rev1", MemberRole::Worker, Some(Tier::Light), "standin"),
            ("counsel1", MemberRole::Counsel, None, "standin"),
        ],
    )
    .await;

    let chief_pane = next_launch(&mut launches, "chief").await;
    let mut counsel_pane = next_launch(&mut launches, "counsel1").await;
    let chief_grant = chief_pane.launch.grant.clone();
    let counsel_grant = counsel_pane.launch.grant.clone();

    // Seed memory M-1, normal task T-1 on w1, and blind task T-2 (`--checks T-1`) on rev1.
    let save_res = board_call(
        &client,
        Some(&chief_grant),
        Some(&slug),
        BoardCall::MemorySave {
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Risk,
            summary: Some("CANARY_ALPHA_FINDING_DO_NOT_LEAK".to_owned()),
            basis: Some(MemoryBasis::Observed),
            limitation: Some(MemoryLimitation::NoneStated),
            attempt: None,
            verdict: None,
            task_id: None,
            supersedes: None,
        },
    )
    .await;
    assert!(matches!(save_res, HostResponse::Board { .. }), "{save_res:?}");

    let t1_res = board_call(
        &client,
        Some(&chief_grant),
        Some(&slug),
        BoardCall::TaskNew {
            title: "Impl T1".to_owned(),
            brief: "Normal worker task".to_owned(),
            assignee: Some("w1".to_owned()),
            tier: None,
            role: None,
            needs: None,
            after: None,
            for_feature: None,
            checks: None,
            blind: false,
        },
    )
    .await;
    assert!(matches!(t1_res, HostResponse::Board { .. }), "{t1_res:?}");
    let _w1_pane = next_launch(&mut launches, "w1.T-1").await;

    let t2_res = board_call(
        &client,
        Some(&chief_grant),
        Some(&slug),
        BoardCall::TaskNew {
            title: "Blind review T2".to_owned(),
            brief: "Inspect code independently without prior history.".to_owned(),
            assignee: Some("rev1".to_owned()),
            tier: None,
            role: None,
            needs: None,
            after: None,
            for_feature: None,
            checks: Some(vec!["T-1".to_owned()]),
            blind: true,
        },
    )
    .await;
    assert!(matches!(t2_res, HostResponse::Board { .. }), "{t2_res:?}");
    let mut rev1_pane = next_launch(&mut launches, "rev1.T-2").await;
    let rev1_grant = rev1_pane.launch.grant.clone();

    // Grab one real message id from the board log to test direct by-ID history probes.
    let HostResponse::Board { reply: log_reply } = board_call(
        &client,
        None,
        Some(&slug),
        BoardCall::LogPage {
            task_id: None,
            before_id: None,
            limit: Some(5),
            find: None,
            compact: false,
            message_id: None,
        },
    )
    .await
    else {
        panic!("expected LogPage");
    };
    let BoardReply::LogPage { messages, .. } = *log_reply else { panic!("expected LogPage reply") };
    let real_msg_id = messages[0].id.clone();

    // --- A. COUNSEL MCP CATALOG & RAW RPC HARD-REFUSAL ---
    let mut counsel_mcp = counsel_pane.spawn_mcp_member().await;
    assert!(
        counsel_mcp.tool_names.iter().any(|t| t == "memory_search"),
        "Counsel MCP must expose memory_search: {:?}",
        counsel_mcp.tool_names
    );
    assert!(
        !counsel_mcp.tool_names.iter().any(|t| t == "memory_save"),
        "Counsel MCP must OMIT memory_save: {:?}",
        counsel_mcp.tool_names
    );
    let counsel_search = counsel_mcp.call("memory_search", json!({"query": "CANARY_ALPHA_FINDING"})).await;
    assert!(!counsel_search.is_error, "{:?}", counsel_search.text);
    assert!(counsel_search.text.contains("CANARY_ALPHA_FINDING_DO_NOT_LEAK"), "{}", counsel_search.text);
    let counsel_show_t2 = counsel_mcp.call("task_show", json!({"task_id": "T-2"})).await;
    assert!(!counsel_show_t2.is_error, "{}", counsel_show_t2.text);
    assert!(!counsel_show_t2.text.contains("Checks:"), "Counsel must not see Checks: {}", counsel_show_t2.text);

    // Raw HostRequest::Board Counsel writes hard-refused (`NOT_ALLOWED`).
    let mem_contrib = MemoryContribution {
        kind: MemoryKind::Finding,
        topic: MemoryTopic::Gap,
        summary: Some("Counsel forbidden".to_owned()),
        basis: None,
        limitation: None,
        attempt: None,
        verdict: None,
    };
    assert_board_not_allowed(
        board_call(
            &client,
            Some(&counsel_grant),
            Some(&slug),
            BoardCall::MemorySave {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Gap,
                summary: Some("Counsel raw write".to_owned()),
                basis: None,
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: None,
                supersedes: None,
            },
        )
        .await,
        "Counsel MemorySave",
    );
    assert_board_not_allowed(
        board_call(
            &client,
            Some(&counsel_grant),
            Some(&slug),
            BoardCall::TaskFinish {
                task_id: Some("T-1".to_owned()),
                result: "nope".to_owned(),
                outcome: None,
                memory: Some(mem_contrib.clone()),
            },
        )
        .await,
        "Counsel TaskFinish(memory)",
    );
    assert_board_not_allowed(
        board_call(
            &client,
            Some(&counsel_grant),
            Some(&slug),
            BoardCall::TaskCheck {
                task_id: "T-1".to_owned(),
                what: "nope".to_owned(),
                outcome: None,
                memory: Some(mem_contrib),
            },
        )
        .await,
        "Counsel TaskCheck(memory)",
    );

    // --- B. BLIND ISOLATION ACROSS ALL 4 SURFACES (CLI, MCP, REMOTE PROXY, RAW RPC) ---
    let rev1_env = [("CF4_MEMBER", rev1_grant.as_str()), ("CF4_PROJECT", slug.as_str())];

    // Surface 1: CLI
    for args in [
        vec!["memory", "search", "CANARY"],
        vec!["history"],
        vec!["history", "--message", &real_msg_id],
        vec!["task", "show", "T-1"],
        vec!["say", "w1", "hi sibling"],
    ] {
        let (code, out, err) = host.run_cf4(&args, &rev1_env, "").await;
        assert_ne!(code, 0, "blind CLI {args:?} must fail; stdout={out} stderr={err}");
        assert!(!out.contains("CANARY") && !err.contains("CANARY"), "stdout={out} stderr={err}");
    }
    let (code, own_cli_board, err) = host.run_cf4(&["board"], &rev1_env, "").await;
    assert_eq!(code, 0, "stderr={err}");
    assert!(own_cli_board.contains("T-2"), "{own_cli_board}");
    assert!(
        !own_cli_board.contains("T-1") && !own_cli_board.contains("w1") && !own_cli_board.contains("counsel1"),
        "blind CLI board must hide sibling tasks & team members: {own_cli_board}"
    );
    let (code, own_cli_show, err) = host.run_cf4(&["task", "show", "T-2"], &rev1_env, "").await;
    assert_eq!(code, 0, "stderr={err}");
    assert!(own_cli_show.contains("Blind: yes"), "{own_cli_show}");
    assert!(!own_cli_show.contains("Checks:") && !own_cli_show.contains("T-1"), "{own_cli_show}");
    let (code, _, err) = host.run_cf4(&["say", "chief", "CLI scope check"], &rev1_env, "").await;
    assert_eq!(code, 0, "blind worker say to owner must succeed: {err}");

    // Surface 2: MCP (`cf4 mcp member` inside rev1's PTY)
    let mut rev1_mcp = rev1_pane.spawn_mcp_member().await;
    let hist_mcp = rev1_mcp.call("history", json!({})).await;
    assert!(hist_mcp.is_error && hist_mcp.error_code.as_deref() == Some("UNKNOWN_TOOL"), "{}", hist_mcp.text);
    for (tool, args) in [
        ("memory_search", json!({"query": "CANARY"})),
        ("task_show", json!({"task_id": "T-1"})),
        ("say", json!({"to": "w1", "body": "sibling probe"})),
    ] {
        let r = rev1_mcp.call(tool, args).await;
        assert!(r.is_error, "blind MCP {tool} must be refused: {}", r.text);
        assert_eq!(r.error_code.as_deref(), Some("BOARD_REFUSED"), "{}", r.text);
        assert_eq!(r.host_code.as_deref(), Some("not-allowed"), "{}", r.text);
        assert!(!r.text.contains("CANARY"), "{}", r.text);
    }
    let mcp_board = rev1_mcp.call("board_show", json!({})).await;
    assert!(mcp_board.is_error && mcp_board.error_code.as_deref() == Some("UNKNOWN_TOOL"), "{}", mcp_board.text);
    let mcp_own = rev1_mcp.call("task_show", json!({"task_id": "T-2"})).await;
    assert!(!mcp_own.is_error, "{}", mcp_own.text);
    assert!(mcp_own.text.contains("Blind: yes") && !mcp_own.text.contains("Checks:"), "{}", mcp_own.text);
    let mcp_owner_say = rev1_mcp.call("say", json!({"to": "chief", "body": "MCP scope check"})).await;
    assert!(!mcp_owner_say.is_error, "{}", mcp_owner_say.text);

    // Surface 3: Multiplexed Remote Transport (`LocalCliProxy`)
    let proxy_sock = host.home.join("remotes").join("oe07-proxy.sock");
    let (upstream, _) =
        HostSession::connect_local(&host.socket, HelloOptions::remote_desktop("oe07-desktop")).await.unwrap();
    let upstream = Arc::new(upstream);
    let proxy = LocalCliProxy::new(&proxy_sock, Arc::clone(&upstream));
    let proxy_stop = proxy.shutdown_handle();
    let proxy_task = tokio::spawn(async move {
        let _ = proxy.run().await;
    });
    for _ in 0..80 {
        if wire::connect(&proxy_sock).await.is_ok() {
            break;
        }
        sleep(Duration::from_millis(20)).await;
    }
    let (remote_cli, remote_info) =
        HostSession::connect_local(&proxy_sock, HelloOptions::remote_cli("oe07-remote-cli")).await.unwrap();
    assert!(remote_info.capabilities.iter().any(|c| c == "project-memory"), "{:?}", remote_info.capabilities);
    assert!(remote_info.capabilities.iter().any(|c| c == "task-checks"), "{:?}", remote_info.capabilities);
    for denied in [
        BoardCall::MemorySearch {
            query: Some("CANARY".to_owned()),
            task_id: None,
            kind: None,
            topic: None,
            handle: None,
            history: false,
            limit: None,
        },
        BoardCall::LogPage {
            task_id: None,
            before_id: None,
            limit: Some(5),
            find: None,
            compact: false,
            message_id: Some(real_msg_id.clone()),
        },
        BoardCall::TaskShow { task_id: Some("T-1".to_owned()) },
        BoardCall::ForYou,
        BoardCall::TeamNews { told: None },
        BoardCall::ProjectList,
    ] {
        let resp = remote_cli
            .request(HostRequest::Board {
                member: Some(rev1_grant.clone()),
                project: Some(slug.clone()),
                call: denied.clone(),
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        assert_board_not_allowed(resp, &format!("remote proxy {denied:?}"));
    }
    let proxy_show = remote_cli
        .request(HostRequest::Board {
            member: Some(rev1_grant.clone()),
            project: Some(slug.clone()),
            call: BoardCall::Show { tasks: None },
            session: None,
            op_id: None,
        })
        .await
        .unwrap();
    let HostResponse::Board { reply: proxy_show_reply } = proxy_show else { panic!("{proxy_show:?}") };
    let BoardReply::Board { board: proxy_board } = *proxy_show_reply else { panic!("expected Board") };
    assert!(proxy_board.members.is_empty());
    assert_eq!(proxy_board.tasks.len(), 1);
    assert_eq!(proxy_board.tasks[0].id, "T-2");
    assert!(proxy_board.tasks[0].blind && proxy_board.tasks[0].checks.is_empty());

    // Also run real `cf4` CLI over the proxy socket!
    let proxy_sock_str = proxy_sock.to_string_lossy().into_owned();
    let (code, _, _) = host
        .run_cf4(
            &["memory", "search", "CANARY"],
            &[
                ("CF4_SOCKET", proxy_sock_str.as_str()),
                ("CF4_MEMBER", rev1_grant.as_str()),
                ("CF4_PROJECT", slug.as_str()),
            ],
            "",
        )
        .await;
    assert_ne!(code, 0, "cf4 CLI over LocalCliProxy must still enforce blind isolation");

    remote_cli.close();
    let _ = proxy_stop.send(true);
    let _ = timeout(Duration::from_secs(5), proxy_task).await;
    upstream.close();

    // Surface 4: Direct raw `HostRequest::Board` frames via `HostClient`
    for raw_call in [
        BoardCall::MemorySearch {
            query: None,
            task_id: None,
            kind: None,
            topic: None,
            handle: None,
            history: false,
            limit: None,
        },
        BoardCall::History {
            message_id: Some(real_msg_id.clone()),
            of: None,
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: None,
            participant: None,
            dialogue: false,
        },
        BoardCall::Screen { member: "w1".to_owned(), task_id: None },
        BoardCall::ProjectLookup { dir: host.project_dir.to_string_lossy().into_owned() },
        BoardCall::TaskShow { task_id: Some("T-1".to_owned()) },
        BoardCall::Say { to: "w1".to_owned(), body: "raw sibling".to_owned(), task_id: None },
    ] {
        assert_board_not_allowed(
            board_call(&client, Some(&rev1_grant), Some(&slug), raw_call.clone()).await,
            &format!("raw RPC {raw_call:?}"),
        );
    }

    // --- C. HOST RESTART PERSISTENCE (`MiniHost::restart()`) + FAIL-CLOSED TEARDOWN ---
    drop(client);
    drop(counsel_mcp);
    drop(rev1_mcp);
    drop(chief_pane);
    drop(counsel_pane);
    drop(rev1_pane);
    host.restart().await;
    // Drain any pre-restart launch notifications before resuming the project.
    while launches.try_recv().is_ok() {}
    let (code, _, err) = host.run_cf4(&["project", "resume"], &[("CF4_PROJECT", slug.as_str())], "").await;
    assert_eq!(code, 0, "project resume after restart failed: {err}");

    // Wait for restarted `chief` and `rev1.T-2` terminals and capture their fresh post-restart grants.
    let mut chief_restarted = None;
    let mut rev1_restarted = None;
    let deadline = Instant::now() + LIMIT;
    while chief_restarted.is_none() || rev1_restarted.is_none() {
        let rem = deadline.saturating_duration_since(Instant::now());
        let info = timeout(rem, launches.recv())
            .await
            .expect("timed out waiting for restarted chief and rev1.T-2")
            .expect("launch channel closed");
        if info.terminal == "chief" {
            chief_restarted = Some(Pane::from_launch(info));
        } else if info.terminal == "rev1.T-2" {
            rev1_restarted = Some(Pane::from_launch(info));
        }
    }
    let _chief_restarted = chief_restarted.unwrap();
    let mut rev1_restarted = rev1_restarted.unwrap();
    let rev1_grant_2 = rev1_restarted.launch.grant.clone();
    let chief_grant_2 = _chief_restarted.launch.grant.clone();
    let (client2, _) = HostClient::connect(&host.socket, "oe07-after-restart").await.unwrap();

    // Blind isolation STILL holds after host restart across CLI, MCP, and raw RPC!
    let rev1_env_2 = [("CF4_MEMBER", rev1_grant_2.as_str()), ("CF4_PROJECT", slug.as_str())];
    let (code, _, _) = host.run_cf4(&["memory", "search", "CANARY"], &rev1_env_2, "").await;
    assert_ne!(code, 0, "blind CLI must remain denied after host restart");
    assert_board_not_allowed(
        board_call(&client2, Some(&rev1_grant_2), Some(&slug), BoardCall::TaskShow { task_id: Some("T-1".to_owned()) })
            .await,
        "raw RPC after restart",
    );
    let mut rev1_mcp_2 = rev1_restarted.spawn_mcp_member().await;
    let after_restart_mcp = rev1_mcp_2.call("memory_search", json!({"query": "CANARY"})).await;
    assert!(after_restart_mcp.is_error && after_restart_mcp.host_code.as_deref() == Some("not-allowed"));

    // Finish the blind task with an explicit memory contribution via CLI, then verify:
    // 1) Teardown remains fail-closed (rev1 still cannot search memory or read T-1).
    // 2) Chief CAN search and see rev1's saved blind-review memory entry!
    let (code, _, err) = host
        .run_cf4(
            &[
                "task",
                "finish",
                "T-2",
                "--memory",
                "verification",
                "--topic",
                "risk",
                "--verdict",
                "pass",
                "--basis",
                "observed",
                "--summary",
                "Independent blind audit passed after restart",
                "Blind audit complete",
            ],
            &rev1_env_2,
            "",
        )
        .await;
    assert_eq!(code, 0, "blind task finish with --memory failed: {err}");

    // Fail-closed teardown check: rev1 MUST still be refused (`NOT_ALLOWED`) on memory_search & T-1.
    assert_board_not_allowed(
        board_call(
            &client2,
            Some(&rev1_grant_2),
            Some(&slug),
            BoardCall::MemorySearch {
                query: Some("CANARY".to_owned()),
                task_id: None,
                kind: None,
                topic: None,
                handle: None,
                history: false,
                limit: None,
            },
        )
        .await,
        "blind teardown MemorySearch",
    );
    let (code, chief_search, err) = host
        .run_cf4(
            &["memory", "search", "Independent blind audit passed"],
            &[("CF4_MEMBER", chief_grant_2.as_str()), ("CF4_PROJECT", slug.as_str())],
            "",
        )
        .await;
    assert_eq!(code, 0, "stderr={err}");
    assert!(chief_search.contains("Independent blind audit passed after restart"), "{chief_search}");
    assert!(chief_search.contains("rev1"), "{chief_search}");

    drop(rev1_mcp_2);
    drop(rev1_restarted);
    host.stop().await;
}

/// Regression for T-1512 Finding 2: global `BoardChanged` (including `all_changed()` lag recovery)
/// and `DesktopLeaseChanged` pushes MUST be restricted to verified Person connections and MUST
/// NEVER leak to blind/member CLI sessions — reproducing `@r1`'s exact same-folder `"privatebeta"`
/// creation scenario plus broadcast lag and member `cf4 board --watch` refusal.
#[tokio::test]
async fn global_host_events_never_leak_to_blind_cli_or_member_sessions_including_under_lag() {
    let host = MiniHost::start().await;
    let (person, _) = HostClient::connect(&host.socket, "tester").await.unwrap();
    let mut person_sub = person.subscribe();

    let chief = ("chief", MemberRole::Chief, None, "cli-idle");
    let a = start_project(
        &person,
        &host.project_dir,
        "review",
        &[chief, ("r1", MemberRole::Reviewer, Some(Tier::Standard), "cli-idle")],
    )
    .await;
    let created = board_call(
        &person,
        None,
        Some(&a),
        BoardCall::TaskNew {
            title: "review".into(),
            brief: "neutral".into(),
            assignee: Some("r1".into()),
            role: None,
            tier: None,
            after: None,
            needs: None,
            for_feature: None,
            checks: None,
            blind: true,
        },
    )
    .await;
    assert!(matches!(created, HostResponse::Board { .. }), "{created:?}");
    let grant = host.live_grant(&a, "r1", Some(1)).await;

    // 1. Exact `@r1` CLI member connection (`HelloOptions::local("cli")`).
    let (cli, _) = HostSession::connect_local(&host.socket, HelloOptions::local("cli")).await.unwrap();
    let mut cli_sub = cli.subscribe();
    let show = cli
        .request(HostRequest::Board {
            member: Some(grant.clone()),
            project: Some(a.clone()),
            call: BoardCall::Show { tasks: None },
            session: None,
            op_id: None,
        })
        .await
        .unwrap();
    let HostResponse::Board { reply } = show else { panic!("expected Show reply, got {show:?}") };
    let BoardReply::Board { board } = *reply else { panic!("expected Board, got {reply:?}") };
    assert!(board.tasks[0].blind && board.members.is_empty());
    let plist = cli
        .request(HostRequest::Board {
            member: Some(grant.clone()),
            project: Some(a.clone()),
            call: BoardCall::ProjectList,
            session: None,
            op_id: None,
        })
        .await
        .unwrap();
    assert_board_not_allowed(plist, "blind reviewer ProjectList");

    // 2. Connection that initially opted into events (`with_events(true)`) then became member-scoped:
    //    must stop receiving global events immediately after `Board { member: Some(grant), .. }`.
    let (cli_optin, _) =
        HostSession::connect_local(&host.socket, HelloOptions::local("cli-optin").with_events(true)).await.unwrap();
    let mut optin_sub = cli_optin.subscribe();
    let _ = cli_optin
        .request(HostRequest::Board {
            member: Some(grant.clone()),
            project: Some(a.clone()),
            call: BoardCall::Show { tasks: None },
            session: None,
            op_id: None,
        })
        .await
        .unwrap();
    while optin_sub.try_recv().is_ok() {}
    while person_sub.try_recv().is_ok() {}

    // 3. Create another same-folder project `"privatebeta"`, churn desktop lease, and burst >80
    //    board mutations to force broadcast lag (`all_changed()`).
    let b = start_project(&person, &host.project_dir, "privatebeta", &[chief]).await;
    let lease_id = match person
        .request(HostRequest::DesktopLeaseAcquire {
            task_id: "T-lease".into(),
            participant: "person".into(),
            ttl_ms: Some(15_000),
        })
        .await
        .unwrap()
    {
        HostResponse::DesktopLeaseGranted { lease_id, .. } => lease_id,
        other => panic!("expected lease grant, got {other:?}"),
    };
    let _ = person.request(HostRequest::DesktopLeaseRelease { lease_id }).await.unwrap();
    for i in 0..80 {
        let _ = board_call(
            &person,
            None,
            Some(&b),
            BoardCall::TaskNew {
                title: format!("lag-{i}"),
                brief: "burst".into(),
                assignee: None,
                role: None,
                tier: None,
                after: None,
                needs: None,
                for_feature: None,
                checks: None,
                blind: false,
            },
        )
        .await;
    }

    // Verified Person receives BOTH `"privatebeta"` `BoardChanged` and `DesktopLeaseChanged`.
    let mut saw_privatebeta = false;
    let mut saw_lease = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !(saw_privatebeta && saw_lease) {
        match tokio::time::timeout_at(deadline, person_sub.recv()).await {
            Ok(Ok(cf_proto::HostEvent::BoardChanged { project, listed, .. })) if project == b && listed => {
                saw_privatebeta = true;
            }
            Ok(Ok(cf_proto::HostEvent::DesktopLeaseChanged { .. })) => {
                saw_lease = true;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
            _ => break,
        }
    }
    assert!(saw_privatebeta, "verified Person must receive BoardChanged for privatebeta");
    assert!(saw_lease, "verified Person must receive DesktopLeaseChanged");

    // Neither member CLI connection receives ANY `BoardChanged` or `DesktopLeaseChanged` frame!
    for (name, sub) in [("cli", &mut cli_sub), ("cli_optin", &mut optin_sub)] {
        let mut leaked = Vec::new();
        let until = tokio::time::Instant::now() + Duration::from_millis(400);
        while let Ok(Ok(ev)) = tokio::time::timeout_at(until, sub.recv()).await {
            if matches!(ev, cf_proto::HostEvent::BoardChanged { .. } | cf_proto::HostEvent::DesktopLeaseChanged { .. })
            {
                leaked.push(ev);
            }
        }
        assert!(leaked.is_empty(), "{name} leaked global events: {leaked:?}");
    }

    // 4. `cf4 board --watch` with `CF4_MEMBER` set is cleanly refused (never hangs or subscribes).
    let (code, _, stderr) =
        host.run_cf4(&["board", "--watch"], &[("CF4_MEMBER", grant.as_str()), ("CF4_PROJECT", a.as_str())], "").await;
    assert_eq!(code, 1, "member board --watch must exit 1, stderr={stderr}");
    assert!(stderr.contains("--watch"), "unexpected stderr: {stderr}");

    cli.close();
    cli_optin.close();
    host.stop().await;
}

/// Regression for T-1515: a verified `RemoteDesktop` session multiplexed with `LocalCliProxy`
/// must keep receiving `BoardChanged` / `DesktopLeaseChanged` for both the desktop UI and verified
/// Person watchers even after a blind CLI member sends member-scoped calls through the proxy,
/// while the blind CLI member receives ZERO foreign global events.
#[tokio::test]
async fn remote_desktop_multiplexed_proxy_preserves_person_events_after_blind_member_calls() {
    let host = MiniHost::start().await;
    let (admin, _) = HostClient::connect(&host.socket, "admin").await.unwrap();

    let chief = ("chief", MemberRole::Chief, None, "cli-idle");
    let a = start_project(
        &admin,
        &host.project_dir,
        "review",
        &[chief, ("r1", MemberRole::Reviewer, Some(Tier::Standard), "cli-idle")],
    )
    .await;
    let created = board_call(
        &admin,
        None,
        Some(&a),
        BoardCall::TaskNew {
            title: "review".into(),
            brief: "neutral".into(),
            assignee: Some("r1".into()),
            role: None,
            tier: None,
            after: None,
            needs: None,
            for_feature: None,
            checks: None,
            blind: true,
        },
    )
    .await;
    assert!(matches!(created, HostResponse::Board { .. }), "{created:?}");
    let grant = host.live_grant(&a, "r1", Some(1)).await;

    // Shared upstream verified `RemoteDesktop` session + `LocalCliProxy` (as `apps/desktop` runs).
    let proxy_sock = host.home.join("remotes").join("t1515-proxy.sock");
    let (desktop, _) =
        HostSession::connect_local(&host.socket, HelloOptions::remote_desktop("the window")).await.unwrap();
    let desktop = Arc::new(desktop);
    let mut desktop_sub = desktop.subscribe();
    let proxy = LocalCliProxy::new(&proxy_sock, Arc::clone(&desktop));
    let proxy_stop = proxy.shutdown_handle();
    let proxy_task = tokio::spawn(async move {
        let _ = proxy.run().await;
    });
    for _ in 0..80 {
        if wire::connect(&proxy_sock).await.is_ok() {
            break;
        }
        sleep(Duration::from_millis(20)).await;
    }

    // Verified Person watcher connected through `LocalCliProxy`.
    let (watcher, _) =
        HostSession::connect_local(&proxy_sock, HelloOptions::local("cf4-watch").with_events(true)).await.unwrap();
    let mut watcher_sub = watcher.subscribe();

    // Blind CLI member connected through the same `LocalCliProxy`.
    let (blind_cli, _) = HostSession::connect_local(&proxy_sock, HelloOptions::remote_cli("blind-cli")).await.unwrap();
    let mut blind_sub = blind_cli.subscribe();

    async fn wait_board_changed(sub: &mut tokio::sync::broadcast::Receiver<cf_proto::HostEvent>, wanted: &str) -> bool {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout_at(deadline, sub.recv()).await {
                Ok(Ok(cf_proto::HostEvent::BoardChanged { project, listed, .. })) if project == wanted && listed => {
                    return true;
                }
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
                _ => break,
            }
        }
        false
    }

    // 1. BEFORE blind CLI member call: both desktop and Person watcher receive `BoardChanged`;
    //    blind CLI member receives ZERO events.
    let before_proj = start_project(&admin, &host.project_dir, "beforebeta", &[chief]).await;
    assert!(
        wait_board_changed(&mut desktop_sub, &before_proj).await,
        "desktop must receive BoardChanged before blind member call"
    );
    assert!(
        wait_board_changed(&mut watcher_sub, &before_proj).await,
        "Person watcher over LocalCliProxy must receive BoardChanged before blind member call"
    );

    // 2. Blind CLI member runs `BoardCall::Show` through `LocalCliProxy` (forwarded over shared
    //    `RemoteDesktop` upstream) and sees ONLY its own neutral blind task.
    let show = blind_cli
        .request(HostRequest::Board {
            member: Some(grant.clone()),
            project: Some(a.clone()),
            call: BoardCall::Show { tasks: None },
            session: None,
            op_id: None,
        })
        .await
        .unwrap();
    let HostResponse::Board { reply } = show else { panic!("expected Show reply, got {show:?}") };
    let BoardReply::Board { board } = *reply else { panic!("expected Board, got {reply:?}") };
    assert_eq!(board.tasks.len(), 1);
    assert!(board.tasks[0].blind && board.members.is_empty());

    // 3. AFTER blind CLI member call: create another same-folder project; both desktop and Person
    //    watcher STILL receive `BoardChanged`, while blind CLI member receives ZERO global events.
    while desktop_sub.try_recv().is_ok() {}
    while watcher_sub.try_recv().is_ok() {}
    let after_proj = start_project(&admin, &host.project_dir, "afterbeta", &[chief]).await;
    assert!(
        wait_board_changed(&mut desktop_sub, &after_proj).await,
        "RemoteDesktop upstream must keep receiving BoardChanged after proxied member call"
    );
    assert!(
        wait_board_changed(&mut watcher_sub, &after_proj).await,
        "Person watcher over LocalCliProxy must keep receiving BoardChanged after proxied member call"
    );

    let mut leaked = Vec::new();
    let until = tokio::time::Instant::now() + Duration::from_millis(400);
    while let Ok(Ok(ev)) = tokio::time::timeout_at(until, blind_sub.recv()).await {
        if matches!(ev, cf_proto::HostEvent::BoardChanged { .. } | cf_proto::HostEvent::DesktopLeaseChanged { .. }) {
            leaked.push(ev);
        }
    }
    assert!(leaked.is_empty(), "blind CLI member over proxy leaked global events: {leaked:?}");

    blind_cli.close();
    watcher.close();
    let _ = proxy_stop.send(true);
    let _ = proxy_task.await;
    desktop.close();
    host.stop().await;
}
