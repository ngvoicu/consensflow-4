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
    assert!(help_flat.contains("memory withdraw"), "{help_out}");
    assert!(help_flat.contains("--supersedes"), "{help_out}");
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
    assert!(out.contains("saved: ") && out.contains(" UTC"), "must render UTC saved time: {out}");
    assert!(out.contains("author observed"), "must label observed basis honestly: {out}");
    assert!(out.contains("freshness: unknown"), "must label freshness unknown: {out}");
    assert!(out.contains("superseded by: M-3 (chief, chief)"), "{out}");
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
    let (c, t1_out, err) = host
        .run_cf4(&["task", "new", "Open impl", "--brief", "Build module", "--tier", "standard"], &chief_env, "")
        .await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(t1_out.contains("T-1"), "{t1_out}");

    let (c, t2_out, err) = host
        .run_cf4(
            &["task", "new", "Parallel check", "--brief", "Inspect T-1", "--tier", "light", "--checks", "T-1"],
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
        host.run_cf4(&["task", "new", "Feature F", "--brief", "Lead feature", "--role", "lead"], &chief_env, "").await;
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
            assignee: None,
            tier: Some(Tier::Standard),
            role: Some(MemberRole::Worker),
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
            assignee: None,
            tier: Some(Tier::Light),
            role: Some(MemberRole::Worker),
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
    assert!(
        !counsel_mcp.tool_names.iter().any(|t| t == "memory_withdraw"),
        "Counsel MCP must OMIT memory_withdraw: {:?}",
        counsel_mcp.tool_names
    );
    let counsel_withdraw = counsel_mcp.call("memory_withdraw", json!({"handle": "M-1"})).await;
    assert!(
        counsel_withdraw.is_error && counsel_withdraw.error_code.as_deref() == Some("UNKNOWN_TOOL"),
        "Counsel MCP memory_withdraw must be refused as UNKNOWN_TOOL: {}",
        counsel_withdraw.text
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
        supersedes: None,
    };
    assert_board_not_allowed(
        board_call(&client, Some(&counsel_grant), Some(&slug), BoardCall::MemoryWithdraw { handle: "M-1".to_owned() })
            .await,
        "Counsel MemoryWithdraw",
    );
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

/// Regression for T-1512 Finding 2: global `BoardChanged` (including `all_changed()` lag recovery),
/// `DesktopLeaseChanged`, and `BrowserAuthChanged` (`m-5611`) pushes MUST be restricted to verified
/// Person connections and MUST NEVER leak to blind/member or Counsel CLI sessions — reproducing
/// `@r1`'s exact same-folder `"privatebeta"` creation scenario plus broadcast lag and member
/// `cf4 board --watch` refusal.
#[tokio::test]
async fn global_host_events_never_leak_to_blind_cli_or_member_sessions_including_under_lag() {
    let host = MiniHost::start().await;
    let (person, hello) = HostClient::connect(&host.socket, "tester").await.unwrap();
    // Desktop control names the host and boot it means (`T-1752`).
    let HostResponse::Hello { host_id, boot_id, .. } = hello else { panic!("expected Hello, got {hello:?}") };
    let mut person_sub = person.subscribe();

    let chief = ("chief", MemberRole::Chief, None, "cli-idle");
    let a = start_project(
        &person,
        &host.project_dir,
        "review",
        &[
            chief,
            ("r1", MemberRole::Reviewer, Some(Tier::Standard), "cli-idle"),
            ("counsel", MemberRole::Counsel, None, "cli-idle"),
        ],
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
    // 2b. The same for a Counsel connection: opted into events, then Counsel-scoped.
    let counsel_grant = host.live_grant(&a, "counsel", None).await;
    let (counsel, _) =
        HostSession::connect_local(&host.socket, HelloOptions::local("counsel-optin").with_events(true)).await.unwrap();
    let mut counsel_sub = counsel.subscribe();
    let counsel_show = counsel
        .request(HostRequest::Board {
            member: Some(counsel_grant),
            project: Some(a.clone()),
            call: BoardCall::Show { tasks: None },
            session: None,
            op_id: None,
        })
        .await
        .unwrap();
    assert!(matches!(counsel_show, HostResponse::Board { .. }), "{counsel_show:?}");
    while optin_sub.try_recv().is_ok() {}
    while counsel_sub.try_recv().is_ok() {}
    while person_sub.try_recv().is_ok() {}

    // 3. Create another same-folder project `"privatebeta"`, churn desktop lease, and burst >80
    //    board mutations to force broadcast lag (`all_changed()`).
    let b = start_project(&person, &host.project_dir, "privatebeta", &[chief]).await;
    match person
        .request(HostRequest::DesktopSuperviseArm {
            expected_host_id: Some(host_id.clone()),
            expected_boot_id: Some(boot_id.clone()),
            ttl_ms: Some(15_000),
            auto_restore: false,
        })
        .await
        .unwrap()
    {
        HostResponse::DesktopLeaseStatus { snapshot } => assert!(snapshot.armed),
        other => panic!("expected desktop lease status, got {other:?}"),
    }
    match person
        .request(HostRequest::DesktopLeaseForceStop {
            expected_host_id: Some(host_id),
            expected_boot_id: Some(boot_id),
        })
        .await
        .unwrap()
    {
        HostResponse::DesktopStopAck { snapshot, .. } => assert!(!snapshot.armed),
        other => panic!("expected desktop stop acknowledgement, got {other:?}"),
    }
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

    // The owner stops the host's CF4 browser: a host-wide `BrowserAuthChanged` (after the burst, so
    // no lag can drop it). Nothing runs, so no browser is touched; its root is under this test's home.
    let stopped = person.request(HostRequest::BrowserAuthStop).await.unwrap();
    assert!(matches!(stopped, HostResponse::BrowserAuth { .. }), "{stopped:?}");

    // Verified Person receives `"privatebeta"` `BoardChanged`, `DesktopLeaseChanged`, and
    // `BrowserAuthChanged`.
    let mut saw_privatebeta = false;
    let mut saw_lease = false;
    let mut saw_auth = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !(saw_privatebeta && saw_lease && saw_auth) {
        match tokio::time::timeout_at(deadline, person_sub.recv()).await {
            Ok(Ok(cf_proto::HostEvent::BoardChanged { project, listed, .. })) if project == b && listed => {
                saw_privatebeta = true;
            }
            Ok(Ok(cf_proto::HostEvent::DesktopLeaseChanged { .. })) => {
                saw_lease = true;
            }
            Ok(Ok(cf_proto::HostEvent::BrowserAuthChanged { .. })) => {
                saw_auth = true;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
            _ => break,
        }
    }
    assert!(saw_privatebeta, "verified Person must receive BoardChanged for privatebeta");
    assert!(saw_lease, "verified Person must receive DesktopLeaseChanged");
    assert!(saw_auth, "verified Person must receive BrowserAuthChanged");

    // No member or Counsel CLI connection receives ANY `BoardChanged`, `DesktopLeaseChanged`, or
    // `BrowserAuthChanged` frame!
    for (name, sub) in [("cli", &mut cli_sub), ("cli_optin", &mut optin_sub), ("counsel_optin", &mut counsel_sub)] {
        let mut leaked = Vec::new();
        let until = tokio::time::Instant::now() + Duration::from_millis(400);
        while let Ok(Ok(ev)) = tokio::time::timeout_at(until, sub.recv()).await {
            if matches!(
                ev,
                cf_proto::HostEvent::BoardChanged { .. }
                    | cf_proto::HostEvent::DesktopLeaseChanged { .. }
                    | cf_proto::HostEvent::BrowserAuthChanged { .. }
            ) {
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
    counsel.close();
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

/// Checks `"YYYY-MM-DD HH:MM:SS UTC"` exact format.
fn is_utc_seconds_stamp(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 23
        && s.ends_with(" UTC")
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b' '
        && bytes[13] == b':'
        && bytes[16] == b':'
        && [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18].into_iter().all(|i| bytes[i].is_ascii_digit())
}

/// Extracts the handle `M-<n>` from `Saved M-<n> (...).` or `Withdrew M-<n> (...).` CLI/MCP output.
fn extract_memory_handle(output: &str) -> String {
    output
        .split_whitespace()
        .find_map(|tok| {
            let trimmed = tok.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
            cf_proto::parse_memory_label(trimmed).map(cf_proto::memory_label)
        })
        .unwrap_or_else(|| panic!("no M-<n> handle found in {output:?}"))
}

/// `[OE-10]` & `m-5044`:
/// - Cancelled task's memory NEVER reappears in default search after EITHER single `task delete`
///   OR bulk `task delete-finished`, while remaining auditable in `--history` with
///   `sourceCancelled: true` and `scope: detached (cancelled task removed)`; deleted completed
///   task's memory stays visible in default search with `scope: detached (removed)`.
/// - Saved UTC time (`saved: YYYY-MM-DD HH:MM:SS UTC`) & full provenance render cleanly in both
///   CLI plain text and `--json` (`createdAtMs`, `supersededByAuthor`, `supersededByRole`,
///   `withdrawnAtMs`, `withdrawnByName`, `withdrawnByRole`).
/// - Execution-safe deduplication (`m-5044`): rework re-run `task finish --memory` on the SAME
///   `T-n` with identical author, task, summary, and verdict produces TWO distinct `M-n` records.
#[tokio::test]
async fn oe10_cancelled_task_deletion_saved_time_provenance_and_rework_dedup_e2e() {
    let host = MiniHost::start().await;
    let (client, _) = HostClient::connect(&host.socket, "oe10-e2e").await.unwrap();
    let slug = start_project(
        &client,
        &host.project_dir,
        "oe10-e2e",
        &[
            ("chief", MemberRole::Chief, None, "cli-idle"),
            ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-idle"),
            ("w2", MemberRole::Worker, Some(Tier::Light), "cli-idle"),
        ],
    )
    .await;

    let chief_grant = host.live_grant(&slug, "chief", None).await;
    let chief_env = [("CF4_MEMBER", chief_grant.as_str()), ("CF4_PROJECT", slug.as_str())];
    let person_env = [("CF4_PROJECT", slug.as_str())];

    // 1. T-1 cancelled -> single `task delete T-1`.
    let (c, out, err) = host
        .run_cf4(
            &["task", "new", "Cancel single", "--brief", "Will be cancelled", "--tier", "standard"],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(out.contains("T-1"), "{out}");
    let w1_t1_grant = host.live_grant(&slug, "w1", Some(1)).await;
    let w1_t1_env = [("CF4_MEMBER", w1_t1_grant.as_str()), ("CF4_PROJECT", slug.as_str())];
    let (c, out, err) = host
        .run_cf4(
            &[
                "memory",
                "save",
                "--kind",
                "finding",
                "--topic",
                "risk",
                "--summary",
                "CANCEL_SINGLE_TOKEN_ALPHA finding from cancelled T-1",
            ],
            &w1_t1_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "stderr: {err}");
    let m_cancel_single = extract_memory_handle(&out);

    let (c, _, err) = host.run_cf4(&["task", "cancel", "T-1", "aborted single"], &chief_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    let (c, _, err) = host.run_cf4(&["task", "delete", "T-1"], &person_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");

    // 2. T-2 cancelled + T-3 completed/accepted -> bulk `task delete-finished`.
    let (c, out, err) = host
        .run_cf4(&["task", "new", "Cancel bulk", "--brief", "Bulk cancel target", "--tier", "light"], &chief_env, "")
        .await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(out.contains("T-2"), "{out}");
    let w2_t2_grant = host.live_grant(&slug, "w2", Some(2)).await;
    let w2_t2_env = [("CF4_MEMBER", w2_t2_grant.as_str()), ("CF4_PROJECT", slug.as_str())];
    let (c, out, err) = host
        .run_cf4(
            &[
                "memory",
                "save",
                "--kind",
                "attempt",
                "--topic",
                "change",
                "--attempt",
                "cancelled",
                "--summary",
                "CANCEL_BULK_TOKEN_BETA attempt from cancelled T-2",
            ],
            &w2_t2_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "stderr: {err}");
    let m_cancel_bulk = extract_memory_handle(&out);
    let (c, _, err) = host.run_cf4(&["task", "cancel", "T-2", "aborted bulk"], &chief_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");

    let (c, out, err) = host
        .run_cf4(
            &["task", "new", "Completed task", "--brief", "Complete and delete", "--tier", "standard"],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(out.contains("T-3"), "{out}");
    let w1_t3_grant = host.live_grant(&slug, "w1", Some(3)).await;
    let w1_t3_env = [("CF4_MEMBER", w1_t3_grant.as_str()), ("CF4_PROJECT", slug.as_str())];
    let (c, _, err) = host
        .run_cf4(
            &[
                "task",
                "finish",
                "T-3",
                "--memory",
                "finding",
                "--topic",
                "gap",
                "--basis",
                "observed",
                "--limitation",
                "sample",
                "--summary",
                "COMPLETED_DELETED_TOKEN_GAMMA finding from completed T-3",
                "T-3 done",
            ],
            &w1_t3_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "stderr: {err}");
    let (c, _, err) = host.run_cf4(&["task", "accept", "T-3"], &chief_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");

    // Bulk delete finished/cancelled tasks (deletes T-2 and T-3).
    let (c, _, err) = host.run_cf4(&["task", "delete-finished"], &person_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");

    // Default `memory search` (plain text + `--json`): cancelled entries NEVER reappear, completed entry DOES!
    let (c, def_text, err) = host.run_cf4(&["memory", "search", "--limit", "20"], &person_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(!def_text.contains(&m_cancel_single) && !def_text.contains("CANCEL_SINGLE_TOKEN_ALPHA"), "{def_text}");
    assert!(!def_text.contains(&m_cancel_bulk) && !def_text.contains("CANCEL_BULK_TOKEN_BETA"), "{def_text}");
    assert!(def_text.contains("COMPLETED_DELETED_TOKEN_GAMMA"), "{def_text}");
    assert!(def_text.contains("scope: detached (removed)"), "{def_text}");

    let (c, def_json_str, err) = host.run_cf4(&["memory", "search", "--json", "--limit", "20"], &person_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    let def_json: Value = serde_json::from_str(&def_json_str).unwrap();
    let def_hits = def_json["hits"].as_array().unwrap();
    assert_eq!(def_hits.len(), 1, "only completed deleted task's memory should be in default search: {def_json}");
    assert_eq!(def_hits[0]["record"]["sourceRemoved"], json!(true));
    assert!(
        def_hits[0]["record"].get("sourceCancelled").is_none()
            || def_hits[0]["record"]["sourceCancelled"] == json!(false)
    );

    // `--history` (plain text + `--json`): cancelled entries appear with `sourceCancelled: true` & `detached (cancelled task removed)`.
    let (c, hist_text, err) = host.run_cf4(&["memory", "search", "--history", "--limit", "20"], &person_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(hist_text.contains(&m_cancel_single) && hist_text.contains("CANCEL_SINGLE_TOKEN_ALPHA"), "{hist_text}");
    assert!(hist_text.contains(&m_cancel_bulk) && hist_text.contains("CANCEL_BULK_TOKEN_BETA"), "{hist_text}");
    assert_eq!(
        hist_text.matches("scope: detached (cancelled task removed)").count(),
        2,
        "both single-deleted and bulk-deleted cancelled tasks must render detached (cancelled task removed): {hist_text}"
    );
    assert!(hist_text.contains("scope: detached (removed)"), "{hist_text}");

    let (c, hist_json_str, err) =
        host.run_cf4(&["memory", "search", "--history", "--json", "--limit", "20"], &person_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    let hist_json: Value = serde_json::from_str(&hist_json_str).unwrap();
    let hist_hits = hist_json["hits"].as_array().unwrap();
    assert_eq!(hist_hits.len(), 3, "{hist_json}");
    for handle in [&m_cancel_single, &m_cancel_bulk] {
        let rec = &hist_hits.iter().find(|h| h["record"]["handle"] == json!(handle)).unwrap()["record"];
        assert_eq!(rec["sourceCancelled"], json!(true), "{rec}");
        assert_eq!(rec["sourceRemoved"], json!(true), "{rec}");
        assert!(rec.get("sourceTaskId").is_none() || rec["sourceTaskId"].is_null(), "{rec}");
    }

    // 3. Execution-safe deduplication (`m-5044`): rework re-run `task finish --memory` on SAME T-4
    //    with identical author, task, summary, and verdict produces TWO distinct `M-n` records!
    let (c, out, err) = host
        .run_cf4(
            &["task", "new", "Rework dedup", "--brief", "Verify flaky check", "--tier", "standard"],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(out.contains("T-4"), "{out}");
    let w1_t4_grant = host.live_grant(&slug, "w1", Some(4)).await;
    let w1_t4_env = [("CF4_MEMBER", w1_t4_grant.as_str()), ("CF4_PROJECT", slug.as_str())];
    let finish_args = [
        "task",
        "finish",
        "T-4",
        "--memory",
        "verification",
        "--topic",
        "test",
        "--verdict",
        "pass",
        "--basis",
        "observed",
        "--limitation",
        "environment",
        "--summary",
        "Identical rework verification suite passed",
        "Suite green",
    ];
    let (c, _, err) = host.run_cf4(&finish_args, &w1_t4_env, "").await;
    assert_eq!(c, 0, "first finish failed: {err}");
    let (c, _, err) = host.run_cf4(&["task", "rework", "T-4", "Re-run after clean build"], &chief_env, "").await;
    assert_eq!(c, 0, "rework failed: {err}");
    // Consume rework note from inbox before second `task finish`.
    let (c, _, err) = host.run_cf4(&["inbox"], &w1_t4_env, "").await;
    assert_eq!(c, 0, "inbox failed: {err}");
    let (c, _, err) = host.run_cf4(&finish_args, &w1_t4_env, "").await;
    assert_eq!(c, 0, "second finish failed: {err}");

    let (c, t4_json_str, err) =
        host.run_cf4(&["memory", "search", "--json", "--task", "T-4", "--limit", "10"], &person_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    let t4_json: Value = serde_json::from_str(&t4_json_str).unwrap();
    let t4_hits = t4_json["hits"].as_array().unwrap();
    assert_eq!(t4_hits.len(), 2, "rework re-run must produce 2 distinct memory records: {t4_json}");
    let h1 = t4_hits[0]["record"]["handle"].as_str().unwrap().to_owned();
    let h2 = t4_hits[1]["record"]["handle"].as_str().unwrap().to_owned();
    assert_ne!(h1, h2, "rework re-run records must have distinct handles: {t4_json}");
    assert_eq!(t4_hits[0]["record"]["summary"], t4_hits[1]["record"]["summary"]);
    assert_eq!(t4_hits[0]["record"]["verdict"], json!("pass"));
    assert_eq!(t4_hits[1]["record"]["verdict"], json!("pass"));

    // 4. Saved time & full provenance in both CLI plain text and `--json` (superseded + withdrawn).
    // Chief supersedes `h1`, Person withdraws `h2`.
    let (c, sup_out, err) = host
        .run_cf4(
            &[
                "memory",
                "save",
                "--kind",
                "verification",
                "--topic",
                "test",
                "--verdict",
                "pass",
                "--basis",
                "observed",
                "--limitation",
                "none_stated",
                "--supersedes",
                &h1,
                "--summary",
                "Chief consolidated verification",
            ],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "stderr: {err}");
    let h_sup = extract_memory_handle(&sup_out);

    let (c, wd_out, err) = host.run_cf4(&["memory", "withdraw", &h2], &person_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    assert!(wd_out.starts_with(&format!("Withdrew {h2} (at ")), "{wd_out}");
    assert!(wd_out.contains(" by you (person))."), "{wd_out}");
    assert!(!wd_out.contains("Identical rework"), "MemoryWithdrawn must NEVER echo summary: {wd_out}");

    // Check plain text rendering of `--history --task T-4`.
    let (c, prov_text, err) =
        host.run_cf4(&["memory", "search", "--history", "--task", "T-4", "--limit", "10"], &person_env, "").await;
    assert_eq!(c, 0, "stderr: {err}");
    let saved_lines: Vec<&str> = prov_text.lines().filter(|l| l.trim_start().starts_with("saved: ")).collect();
    assert_eq!(saved_lines.len(), 2, "{prov_text}");
    for line in &saved_lines {
        let rest = line.trim_start().strip_prefix("saved: ").unwrap();
        let stamp = rest.split(" · ").next().unwrap();
        assert!(is_utc_seconds_stamp(stamp), "expected YYYY-MM-DD HH:MM:SS UTC, got {stamp:?} in {line:?}");
    }
    assert!(prov_text.contains("by w1 (worker)  scope: T-4"), "{prov_text}");
    assert!(prov_text.contains("origin: finish"), "{prov_text}");
    assert!(prov_text.contains("basis: author observed"), "{prov_text}");
    assert!(prov_text.contains("limitation: environment"), "{prov_text}");
    assert!(prov_text.contains("freshness: unknown"), "{prov_text}");
    assert!(prov_text.contains("verdict: pass"), "{prov_text}");
    assert!(prov_text.contains(&format!("superseded by: {h_sup} (chief, chief)")), "{prov_text}");
    let withdrawn_line = prov_text.lines().find(|l| l.contains("withdrawn: ")).expect("missing withdrawn line");
    let wd_after = withdrawn_line.split("withdrawn: ").nth(1).unwrap();
    let wd_stamp = wd_after.split(" by ").next().unwrap();
    assert!(is_utc_seconds_stamp(wd_stamp), "bad withdrawn UTC stamp {wd_stamp:?} in {withdrawn_line:?}");
    assert!(wd_after.contains(" by you (person)"), "{withdrawn_line}");

    // Check `--json` fields.
    let (c, prov_json_str, err) = host
        .run_cf4(&["memory", "search", "--history", "--json", "--task", "T-4", "--limit", "10"], &person_env, "")
        .await;
    assert_eq!(c, 0, "stderr: {err}");
    let prov_json: Value = serde_json::from_str(&prov_json_str).unwrap();
    let prov_hits = prov_json["hits"].as_array().unwrap();
    let r1 = &prov_hits.iter().find(|h| h["record"]["handle"] == json!(h1)).unwrap()["record"];
    assert!(r1["createdAtMs"].as_u64().unwrap() > 0, "{r1}");
    assert_eq!(r1["supersededBy"], json!(h_sup));
    assert_eq!(r1["supersededByAuthor"], json!("chief"));
    assert_eq!(r1["supersededByRole"], json!("chief"));

    let r2 = &prov_hits.iter().find(|h| h["record"]["handle"] == json!(h2)).unwrap()["record"];
    assert!(r2["createdAtMs"].as_u64().unwrap() > 0, "{r2}");
    assert!(r2["withdrawnAtMs"].as_u64().unwrap() > 0, "{r2}");
    assert_eq!(r2["withdrawnByName"], json!("you"));
    assert_eq!(r2["withdrawnByRole"], json!("person"));

    host.stop().await;
}

/// Full `m-5044` (`[OE-11]`) lifecycle, permission matrix, `--blind` oracle-free refusal, and
/// state-conflict E2E over BOTH real `cf4` CLI and real `cf4 mcp member`!
#[tokio::test]
async fn oe11_memory_maintenance_lifecycle_permission_matrix_cli_and_mcp_e2e() {
    let tmp = tempfile::tempdir().unwrap();
    let scratch = tmp.path().join("io");
    std::fs::create_dir_all(&scratch).unwrap();
    let (tx, mut launches) = mpsc::unbounded_channel();
    let harness: Arc<dyn Harness> =
        Arc::new(StandInHarness { id: "standin", scratch, counter: Arc::new(AtomicUsize::new(0)), launched: tx });
    let host = MiniHost::start_with_lines(tmp, vec![harness]).await;
    let (client, _) = HostClient::connect(&host.socket, "oe11-e2e").await.unwrap();

    let slug = start_project(
        &client,
        &host.project_dir,
        "oe11-e2e",
        &[
            ("chief", MemberRole::Chief, None, "standin"),
            ("lead1", MemberRole::Lead, None, "standin"),
            ("lead2", MemberRole::Lead, None, "standin"),
            ("w1", MemberRole::Worker, Some(Tier::Standard), "standin"),
            ("w2", MemberRole::Worker, Some(Tier::Light), "standin"),
            ("w3", MemberRole::Worker, Some(Tier::Complex), "standin"),
            ("rev1", MemberRole::Reviewer, Some(Tier::Standard), "standin"),
            ("counsel1", MemberRole::Counsel, None, "standin"),
        ],
    )
    .await;

    // At ProjectStart, `chief` and `counsel1` launch (in either order); leads launch once assigned a feature.
    let mut chief_pane = None;
    let mut counsel_pane = None;
    let deadline = Instant::now() + LIMIT;
    while chief_pane.is_none() || counsel_pane.is_none() {
        let rem = deadline.saturating_duration_since(Instant::now());
        let info = timeout(rem, launches.recv())
            .await
            .expect("timed out waiting for chief and counsel1")
            .expect("launch channel closed");
        if info.terminal == "chief" {
            chief_pane = Some(Pane::from_launch(info));
        } else if info.terminal == "counsel1" {
            counsel_pane = Some(Pane::from_launch(info));
        }
    }
    let mut chief_pane = chief_pane.unwrap();
    let mut counsel_pane = counsel_pane.unwrap();

    let chief_grant = chief_pane.launch.grant.clone();
    let counsel_grant = counsel_pane.launch.grant.clone();

    let person_env = [("CF4_PROJECT", slug.as_str())];
    let chief_env = [("CF4_MEMBER", chief_grant.as_str()), ("CF4_PROJECT", slug.as_str())];
    let counsel_env = [("CF4_MEMBER", counsel_grant.as_str()), ("CF4_PROJECT", slug.as_str())];

    let mut chief_mcp = chief_pane.spawn_mcp_member().await;
    let mut counsel_mcp = counsel_pane.spawn_mcp_member().await;

    // 1. Create features F1 (`lead1`) and F2 (`lead2`), then bind their MCP servers.
    let (c, out, err) =
        host.run_cf4(&["task", "new", "Feature 1", "--brief", "Lead1 feature", "--role", "lead"], &chief_env, "").await;
    assert_eq!(c, 0, "{err}");
    assert!(out.contains("T-1"), "{out}");
    let mut lead1_pane = next_launch(&mut launches, "lead1").await;
    let lead1_grant = lead1_pane.launch.grant.clone();
    let lead1_env = [("CF4_MEMBER", lead1_grant.as_str()), ("CF4_PROJECT", slug.as_str())];
    let mut lead1_mcp = lead1_pane.spawn_mcp_member().await;

    let (c, out, err) =
        host.run_cf4(&["task", "new", "Feature 2", "--brief", "Lead2 feature", "--role", "lead"], &chief_env, "").await;
    assert_eq!(c, 0, "{err}");
    assert!(out.contains("T-2"), "{out}");
    let mut lead2_pane = next_launch(&mut launches, "lead2").await;
    let lead2_grant = lead2_pane.launch.grant.clone();
    let lead2_env = [("CF4_MEMBER", lead2_grant.as_str()), ("CF4_PROJECT", slug.as_str())];
    let mut lead2_mcp = lead2_pane.spawn_mcp_member().await;

    // 2. MCP tool visibility: non-Counsel roles expose `memory_withdraw`; Counsel hides & refuses it.
    for (name, tools) in
        [("chief", &chief_mcp.tool_names), ("lead1", &lead1_mcp.tool_names), ("lead2", &lead2_mcp.tool_names)]
    {
        assert!(tools.iter().any(|t| t == "memory_withdraw"), "{name} missing memory_withdraw: {tools:?}");
    }
    assert!(
        !counsel_mcp.tool_names.iter().any(|t| t == "memory_withdraw"),
        "Counsel must omit memory_withdraw: {:?}",
        counsel_mcp.tool_names
    );

    // 3. Create remaining project topology:
    //    T-3: Earlier finished & accepted task by w1 (so w1 later holds T-6, NOT T-3)
    //    T-4: Standalone Chief-owned task (w2)
    //    T-5: Completed & deleted task (w3) -> detached memory
    //    T-6: Subtask S1 (w1) under F1
    //    T-7: Blind review task (rev1)

    // T-3: earlier task by `w1`, finished and accepted BEFORE w1 takes T-6.
    let (c, out, err) = host
        .run_cf4(&["task", "new", "Old w1 task", "--brief", "Older task", "--tier", "standard"], &chief_env, "")
        .await;
    assert_eq!(c, 0, "{err}");
    assert!(out.contains("T-3"), "{out}");
    let _w1_t3_old_pane = next_launch(&mut launches, "w1.T-3").await;
    let w1_t3_old_grant = _w1_t3_old_pane.launch.grant.clone();
    let w1_t3_old_env = [("CF4_MEMBER", w1_t3_old_grant.as_str()), ("CF4_PROJECT", slug.as_str())];
    let (c, out, err) = host
        .run_cf4(
            &["memory", "save", "--kind", "finding", "--topic", "risk", "--summary", "Older w1 task note"],
            &w1_t3_old_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_w1_other_task = extract_memory_handle(&out);
    let (c, _, err) = host.run_cf4(&["task", "finish", "T-3", "Done old"], &w1_t3_old_env, "").await;
    assert_eq!(c, 0, "{err}");
    let (c, _, err) = host.run_cf4(&["task", "accept", "T-3"], &chief_env, "").await;
    assert_eq!(c, 0, "{err}");

    let (c, out, err) =
        host.run_cf4(&["task", "new", "Chief task", "--brief", "Chief owned", "--tier", "light"], &chief_env, "").await;
    assert_eq!(c, 0, "{err}");
    assert!(out.contains("T-4"), "{out}");
    let _w2_t4_pane = next_launch(&mut launches, "w2.T-4").await;
    let w2_t4_grant = _w2_t4_pane.launch.grant.clone();
    let w2_t4_env = [("CF4_MEMBER", w2_t4_grant.as_str()), ("CF4_PROJECT", slug.as_str())];

    let (c, out, err) = host
        .run_cf4(
            &["task", "new", "Detached source", "--brief", "Finish and delete", "--tier", "complex"],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    assert!(out.contains("T-5"), "{out}");
    let _w3_t5_pane = next_launch(&mut launches, "w3.T-5").await;
    let w3_t5_grant = _w3_t5_pane.launch.grant.clone();
    let w3_t5_env = [("CF4_MEMBER", w3_t5_grant.as_str()), ("CF4_PROJECT", slug.as_str())];
    let (c, out, err) = host
        .run_cf4(
            &["memory", "save", "--kind", "finding", "--topic", "gap", "--summary", "Will become detached"],
            &w3_t5_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_detached = extract_memory_handle(&out);
    let (c, _, err) = host.run_cf4(&["task", "finish", "T-5", "Done"], &w3_t5_env, "").await;
    assert_eq!(c, 0, "{err}");
    let (c, _, err) = host.run_cf4(&["task", "accept", "T-5"], &chief_env, "").await;
    assert_eq!(c, 0, "{err}");
    let (c, _, err) = host.run_cf4(&["task", "delete", "T-5"], &person_env, "").await;
    assert_eq!(c, 0, "{err}");

    // T-6: Subtask S1 under F1 assigned to `w1` (now free after T-3 was accepted).
    let (c, out, err) = host
        .run_cf4(
            &["task", "new", "Subtask S1", "--brief", "Under F1", "--tier", "standard", "--for", "T-1"],
            &lead1_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    assert!(out.contains("T-6"), "{out}");
    let mut w1_s1_pane = next_launch(&mut launches, "w1.T-6").await;
    let w1_s1_grant = w1_s1_pane.launch.grant.clone();
    let w1_s1_env = [("CF4_MEMBER", w1_s1_grant.as_str()), ("CF4_PROJECT", slug.as_str())];
    let mut w1_s1_mcp = w1_s1_pane.spawn_mcp_member().await;
    assert!(
        w1_s1_mcp.tool_names.iter().any(|t| t == "memory_withdraw"),
        "Worker must expose memory_withdraw: {:?}",
        w1_s1_mcp.tool_names
    );

    // T-7: Blind review task on `rev1`.
    let (c, out, err) = host
        .run_cf4(
            &[
                "task",
                "new",
                "Blind review",
                "--brief",
                "Neutral check",
                "--role",
                "reviewer",
                "--tier",
                "standard",
                "--blind",
            ],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    assert!(out.contains("T-7"), "{out}");
    let mut rev1_pane = next_launch(&mut launches, "rev1.T-7").await;
    let rev1_grant = rev1_pane.launch.grant.clone();
    let rev1_env = [("CF4_MEMBER", rev1_grant.as_str()), ("CF4_PROJECT", slug.as_str())];
    let mut rev1_mcp = rev1_pane.spawn_mcp_member().await;

    // 3. Seed scoped memory entries across actors for the permission matrix.
    let (c, out, err) = host
        .run_cf4(
            &["memory", "save", "--kind", "decision", "--topic", "requirement", "--summary", "Owner project rule"],
            &person_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_owner = extract_memory_handle(&out);

    let (c, out, err) = host
        .run_cf4(
            &[
                "memory",
                "save",
                "--kind",
                "decision",
                "--topic",
                "requirement",
                "--task",
                "T-1",
                "--summary",
                "Owner F1 note",
            ],
            &person_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_owner_on_f1 = extract_memory_handle(&out);

    let (c, out, err) = host
        .run_cf4(
            &["memory", "save", "--kind", "decision", "--topic", "choice", "--summary", "Chief project unlinked"],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_chief_unlinked = extract_memory_handle(&out);

    let (c, out, err) = host
        .run_cf4(
            &[
                "memory",
                "save",
                "--kind",
                "finding",
                "--topic",
                "risk",
                "--task",
                "T-1",
                "--summary",
                "Chief note on F1",
            ],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_chief_on_f1 = extract_memory_handle(&out);

    let (c, out, err) = host
        .run_cf4(
            &[
                "memory",
                "save",
                "--kind",
                "finding",
                "--topic",
                "choice",
                "--task",
                "T-2",
                "--summary",
                "Lead2 note on F2",
            ],
            &lead2_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_lead2_f2 = extract_memory_handle(&out);

    let (c, out, err) = host
        .run_cf4(
            &["memory", "save", "--kind", "finding", "--topic", "gap", "--summary", "w2 note on Chief task T-4"],
            &w2_t4_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_w2_tchief = extract_memory_handle(&out);

    let (c, out, err) = host
        .run_cf4(
            &["memory", "save", "--kind", "decision", "--topic", "choice", "--task", "T-1", "--summary", "Lead1 own A"],
            &lead1_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_lead1_own_a = extract_memory_handle(&out);

    let (c, out, err) = host
        .run_cf4(
            &["memory", "save", "--kind", "decision", "--topic", "choice", "--task", "T-1", "--summary", "Lead1 own B"],
            &lead1_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_lead1_own_b = extract_memory_handle(&out);

    let (c, out, err) = host
        .run_cf4(
            &["memory", "save", "--kind", "finding", "--topic", "test", "--summary", "w1 S1 entry A"],
            &w1_s1_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_w1_s1_a = extract_memory_handle(&out);

    let (c, out, err) = host
        .run_cf4(
            &["memory", "save", "--kind", "finding", "--topic", "test", "--summary", "w1 S1 entry B"],
            &w1_s1_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_w1_s1_b = extract_memory_handle(&out);

    let (c, out, err) = host
        .run_cf4(
            &["memory", "save", "--kind", "finding", "--topic", "test", "--summary", "w1 S1 entry C for own finish"],
            &w1_s1_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_w1_s1_c = extract_memory_handle(&out);

    let (c, out, err) = host
        .run_cf4(
            &["memory", "save", "--kind", "finding", "--topic", "test", "--summary", "w1 S1 entry D for own withdraw"],
            &w1_s1_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_w1_s1_d = extract_memory_handle(&out);

    // 4. Counsel CLI & MCP refusal on `memory withdraw`.
    let (c, _, err) = host.run_cf4(&["memory", "withdraw", &m_chief_unlinked], &counsel_env, "").await;
    assert_eq!(c, 1, "Counsel CLI memory withdraw must fail: {err}");
    let counsel_wd = counsel_mcp.call("memory_withdraw", json!({"handle": m_chief_unlinked})).await;
    assert!(counsel_wd.is_error && counsel_wd.error_code.as_deref() == Some("UNKNOWN_TOOL"), "{}", counsel_wd.text);

    // 5. `--blind` oracle-free refusal on CLI AND MCP (existing handle vs nonexistent handle produce identical error!).
    let (c1, _, e_wd_real) = host.run_cf4(&["memory", "withdraw", &m_chief_unlinked], &rev1_env, "").await;
    let (c2, _, e_wd_fake) = host.run_cf4(&["memory", "withdraw", "M-9999"], &rev1_env, "").await;
    assert_eq!((c1, c2), (1, 1));
    assert_eq!(e_wd_real, e_wd_fake, "blind CLI memory withdraw must be oracle-free");

    let (c1, _, e_sv_real) = host
        .run_cf4(
            &[
                "memory",
                "save",
                "--kind",
                "finding",
                "--topic",
                "risk",
                "--supersedes",
                &m_chief_unlinked,
                "--summary",
                "x",
            ],
            &rev1_env,
            "",
        )
        .await;
    let (c2, _, e_sv_fake) = host
        .run_cf4(
            &["memory", "save", "--kind", "finding", "--topic", "risk", "--supersedes", "M-9999", "--summary", "x"],
            &rev1_env,
            "",
        )
        .await;
    assert_eq!((c1, c2), (1, 1));
    assert_eq!(e_sv_real, e_sv_fake, "blind CLI memory save --supersedes must be oracle-free");

    let (c1, _, e_fn_real) = host
        .run_cf4(
            &[
                "task",
                "finish",
                "T-7",
                "--memory",
                "finding",
                "--topic",
                "risk",
                "--supersedes",
                &m_chief_unlinked,
                "done",
            ],
            &rev1_env,
            "",
        )
        .await;
    let (c2, _, e_fn_fake) = host
        .run_cf4(
            &["task", "finish", "T-7", "--memory", "finding", "--topic", "risk", "--supersedes", "M-9999", "done"],
            &rev1_env,
            "",
        )
        .await;
    assert_eq!((c1, c2), (1, 1));
    assert_eq!(e_fn_real, e_fn_fake, "blind CLI task finish --supersedes must be oracle-free");

    let mcp_wd_real = rev1_mcp.call("memory_withdraw", json!({"handle": m_chief_unlinked})).await;
    let mcp_wd_fake = rev1_mcp.call("memory_withdraw", json!({"handle": "M-9999"})).await;
    assert!(mcp_wd_real.is_error && mcp_wd_real.host_code.as_deref() == Some("not-allowed"));
    assert_eq!(mcp_wd_real.text, mcp_wd_fake.text, "blind MCP memory_withdraw must be oracle-free");

    let mcp_sv_real = rev1_mcp
        .call(
            "memory_save",
            json!({"kind": "finding", "topic": "risk", "supersedes": m_chief_unlinked, "summary": "x"}),
        )
        .await;
    let mcp_sv_fake = rev1_mcp
        .call("memory_save", json!({"kind": "finding", "topic": "risk", "supersedes": "M-9999", "summary": "x"}))
        .await;
    assert!(mcp_sv_real.is_error && mcp_sv_real.host_code.as_deref() == Some("not-allowed"));
    assert_eq!(mcp_sv_real.text, mcp_sv_fake.text, "blind MCP memory_save supersedes must be oracle-free");

    let mcp_fn_real = rev1_mcp
        .call(
            "task_finish",
            json!({"task_id": "T-7", "result": "done", "memory": {"kind": "finding", "topic": "risk", "supersedes": m_chief_unlinked}}),
        )
        .await;
    let mcp_fn_fake = rev1_mcp
        .call(
            "task_finish",
            json!({"task_id": "T-7", "result": "done", "memory": {"kind": "finding", "topic": "risk", "supersedes": "M-9999"}}),
        )
        .await;
    assert!(mcp_fn_real.is_error && mcp_fn_real.host_code.as_deref() == Some("not-allowed"));
    assert_eq!(mcp_fn_real.text, mcp_fn_fake.text, "blind MCP task_finish supersedes must be oracle-free");

    // 6. Out-of-scope refusals:
    //    6a. Chief vs Owner entry (CLI & MCP withdraw + supersede).
    let (c, _, _) = host.run_cf4(&["memory", "withdraw", &m_owner], &chief_env, "").await;
    assert_eq!(c, 1, "Chief must NOT withdraw Owner entry");
    let chief_wd_owner = chief_mcp.call("memory_withdraw", json!({"handle": m_owner})).await;
    assert!(chief_wd_owner.is_error, "Chief MCP must NOT withdraw Owner entry");
    let chief_sup_owner = chief_mcp
        .call(
            "memory_save",
            json!({"kind": "decision", "topic": "requirement", "supersedes": m_owner, "summary": "hijack"}),
        )
        .await;
    assert!(chief_sup_owner.is_error, "Chief MCP must NOT supersede Owner entry");

    //    6b. Lead1 refused on unlinked, detached, other feature/Lead2, Chief-owned task, Chief-authored on F1, Owner-authored on F1.
    for (label, target) in [
        ("unlinked", &m_chief_unlinked),
        ("detached", &m_detached),
        ("other feature / lead2", &m_lead2_f2),
        ("Chief-owned task", &m_w2_tchief),
        ("Chief-authored on F1", &m_chief_on_f1),
        ("Owner-authored on F1", &m_owner_on_f1),
    ] {
        let (c, _, _) = host.run_cf4(&["memory", "withdraw", target], &lead1_env, "").await;
        assert_eq!(c, 1, "lead1 CLI withdraw must refuse {label} ({target})");
        let r_wd = lead1_mcp.call("memory_withdraw", json!({"handle": target})).await;
        assert!(r_wd.is_error, "lead1 MCP withdraw must refuse {label} ({target}): {}", r_wd.text);
        let r_sup = lead1_mcp
            .call(
                "memory_save",
                json!({"kind": "finding", "topic": "risk", "task_id": "T-1", "supersedes": target, "summary": "nope"}),
            )
            .await;
        assert!(r_sup.is_error, "lead1 MCP supersede must refuse {label} ({target}): {}", r_sup.text);
    }

    //    6c. Worker (`w1` holding S1=T-6) refused on other author, other task (even own earlier T-3!), and unlinked.
    for (label, target) in [
        ("other author", &m_lead1_own_a),
        ("other task (own earlier T-3)", &m_w1_other_task),
        ("other worker task (T-4)", &m_w2_tchief),
        ("unlinked", &m_chief_unlinked),
    ] {
        let (c, _, _) = host.run_cf4(&["memory", "withdraw", target], &w1_s1_env, "").await;
        assert_eq!(c, 1, "w1 CLI withdraw must refuse {label} ({target})");
        let r_wd = w1_s1_mcp.call("memory_withdraw", json!({"handle": target})).await;
        assert!(r_wd.is_error, "w1 MCP withdraw must refuse {label} ({target}): {}", r_wd.text);
        let r_sup = w1_s1_mcp
            .call("memory_save", json!({"kind": "finding", "topic": "risk", "supersedes": target, "summary": "nope"}))
            .await;
        assert!(r_sup.is_error, "w1 MCP supersede must refuse {label} ({target}): {}", r_sup.text);
    }

    // 7. Authorized maintenance & ALL 6 supersession paths + CLI/MCP withdrawal:
    //    7a. Lead1 supersedes Worker `w1`'s entry `m_w1_s1_a` on Lead1's feature via MCP `memory_save`.
    let lead1_sup_w1 = lead1_mcp
        .call(
            "memory_save",
            json!({
                "kind": "finding",
                "topic": "test",
                "task_id": "T-6",
                "supersedes": m_w1_s1_a,
                "summary": "Lead1 updated w1 S1 finding via MCP"
            }),
        )
        .await;
    assert!(!lead1_sup_w1.is_error, "lead1 MCP supersede of w1 on F1 failed: {}", lead1_sup_w1.text);
    let m_lead1_sup_w1 = extract_memory_handle(&lead1_sup_w1.text);

    //    7b. Lead1 withdraws Worker `w1`'s entry `m_w1_s1_b` on Lead1's feature via MCP `memory_withdraw`.
    let lead1_wd_w1 = lead1_mcp.call("memory_withdraw", json!({"handle": m_w1_s1_b})).await;
    assert!(!lead1_wd_w1.is_error, "lead1 MCP withdraw of w1 on F1 failed: {}", lead1_wd_w1.text);
    assert!(lead1_wd_w1.text.starts_with(&format!("Withdrew {m_w1_s1_b} (at ")), "{}", lead1_wd_w1.text);
    assert!(lead1_wd_w1.text.contains(" by lead1 (lead))."), "{}", lead1_wd_w1.text);

    //    7c. Lead1 withdraws own entry `m_lead1_own_b` via CLI `cf4 memory withdraw`.
    let (c, out, err) = host.run_cf4(&["memory", "withdraw", &m_lead1_own_b], &lead1_env, "").await;
    assert_eq!(c, 0, "lead1 CLI withdraw own failed: {err}");
    assert!(out.contains(" by lead1 (lead))."), "{out}");

    //    7c'. Worker `w1` withdraws own entry `m_w1_s1_d` on current task T-6 via CLI.
    let (c, out, err) = host.run_cf4(&["memory", "withdraw", &m_w1_s1_d], &w1_s1_env, "").await;
    assert_eq!(c, 0, "w1 CLI withdraw own on current task failed: {err}");
    assert!(out.contains(" by w1 (worker))."), "{out}");

    //    7d. Worker `w1` supersedes own `m_w1_s1_c` via MCP `task_finish` with `memory.supersedes`.
    let w1_finish_sup = w1_s1_mcp
        .call(
            "task_finish",
            json!({
                "task_id": "T-6",
                "result": "Subtask S1 complete",
                "memory": {
                    "kind": "verification",
                    "topic": "test",
                    "verdict": "pass",
                    "basis": "observed",
                    "supersedes": m_w1_s1_c,
                    "summary": "w1 finished S1 superseding own entry via MCP"
                }
            }),
        )
        .await;
    assert!(!w1_finish_sup.is_error, "w1 MCP task_finish supersede failed: {}", w1_finish_sup.text);

    //    7e. Lead1 reads inbox (w1's T-6 finish report) via MCP, accepts T-6, then finishes F1 (T-1)
    //        via CLI `cf4 task finish --memory ... --supersedes m_lead1_own_a`.
    for _ in 0..5 {
        let r = lead1_mcp.call("inbox_read", json!({})).await;
        assert!(!r.is_error, "lead1 MCP inbox_read failed: {}", r.text);
        if r.text.contains("Nothing new") {
            break;
        }
    }
    let (c, _, err) = host.run_cf4(&["task", "accept", "T-6"], &lead1_env, "").await;
    assert_eq!(c, 0, "lead1 accept T-6 failed: {err}");
    let (c, _, err) = host
        .run_cf4(
            &[
                "task",
                "finish",
                "T-1",
                "--memory",
                "decision",
                "--topic",
                "choice",
                "--supersedes",
                &m_lead1_own_a,
                "--summary",
                "Lead1 finished F1 superseding own entry via CLI",
                "F1 complete",
            ],
            &lead1_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "lead1 CLI task finish --supersedes failed: {err}");

    //    7f. Chief checks F1 (T-1) via CLI `cf4 task check --memory ... --supersedes m_lead1_sup_w1`.
    let (c, _, err) = host
        .run_cf4(
            &[
                "task",
                "check",
                "T-1",
                "--memory",
                "verification",
                "--topic",
                "test",
                "--verdict",
                "pass",
                "--supersedes",
                &m_lead1_sup_w1,
                "--summary",
                "Chief checked F1 superseding lead1 entry via CLI",
                "Verified F1",
            ],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "chief CLI task check --supersedes failed: {err}");

    //    7g. Lead2 finishes F2 (T-2) via MCP `task_finish`, then Chief checks F2 via MCP `task_check` superseding `m_lead2_f2`!
    let lead2_fin = lead2_mcp.call("task_finish", json!({"task_id": "T-2", "result": "F2 done"})).await;
    assert!(!lead2_fin.is_error, "{}", lead2_fin.text);
    let chief_chk_mcp = chief_mcp
        .call(
            "task_check",
            json!({
                "task_id": "T-2",
                "what": "Verified F2 via MCP",
                "memory": {
                    "kind": "verification",
                    "topic": "test",
                    "verdict": "pass",
                    "supersedes": m_lead2_f2,
                    "summary": "Chief checked F2 superseding lead2 entry via MCP"
                }
            }),
        )
        .await;
    assert!(!chief_chk_mcp.is_error, "chief MCP task_check supersede failed: {}", chief_chk_mcp.text);

    //    7h. Chief supersedes `m_chief_on_f1` via CLI `cf4 memory save --supersedes`.
    let (c, sup_cli_out, err) = host
        .run_cf4(
            &[
                "memory",
                "save",
                "--kind",
                "finding",
                "--topic",
                "risk",
                "--supersedes",
                &m_chief_on_f1,
                "--summary",
                "Chief superseded own F1 note via CLI",
            ],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 0, "{err}");
    let m_chief_sup_f1 = extract_memory_handle(&sup_cli_out);

    //    7i. Person withdraws own `m_owner` via CLI.
    let (c, _, err) = host.run_cf4(&["memory", "withdraw", &m_owner], &person_env, "").await;
    assert_eq!(c, 0, "{err}");

    // 8. State conflicts (CLI exit 1 & MCP `isError: true`):
    //    - Double withdraw (`m_owner` already withdrawn; `m_lead1_own_b` already withdrawn).
    let (c, _, e) = host.run_cf4(&["memory", "withdraw", &m_owner], &person_env, "").await;
    assert_eq!(c, 1, "double withdraw CLI must fail");
    assert!(e.contains("already been withdrawn"), "{e}");
    let r = chief_mcp.call("memory_withdraw", json!({"handle": m_lead1_own_b})).await;
    assert!(r.is_error && r.text.contains("already been withdrawn"), "{}", r.text);

    //    - Double supersede (`m_chief_on_f1` already superseded by `m_chief_sup_f1`).
    let (c, _, e) = host
        .run_cf4(
            &[
                "memory",
                "save",
                "--kind",
                "finding",
                "--topic",
                "risk",
                "--supersedes",
                &m_chief_on_f1,
                "--summary",
                "dup",
            ],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 1, "double supersede CLI must fail");
    assert!(e.contains("already been superseded"), "{e}");
    let r = chief_mcp
        .call("memory_save", json!({"kind": "finding", "topic": "risk", "supersedes": m_chief_on_f1, "summary": "dup"}))
        .await;
    assert!(r.is_error && r.text.contains("already been superseded"), "{}", r.text);

    //    - Supersede after withdraw (`m_w1_s1_b` was withdrawn by lead1).
    let (c, _, e) = host
        .run_cf4(
            &[
                "memory",
                "save",
                "--kind",
                "finding",
                "--topic",
                "test",
                "--supersedes",
                &m_w1_s1_b,
                "--summary",
                "after wd",
            ],
            &chief_env,
            "",
        )
        .await;
    assert_eq!(c, 1, "supersede-after-withdraw CLI must fail");
    assert!(e.contains("already been withdrawn"), "{e}");
    let r = chief_mcp
        .call(
            "memory_save",
            json!({"kind": "finding", "topic": "test", "supersedes": m_w1_s1_b, "summary": "after wd"}),
        )
        .await;
    assert!(r.is_error && r.text.contains("already been withdrawn"), "{}", r.text);

    //    - Withdraw after supersede (`m_lead2_f2` was superseded by Chief's MCP `task_check`).
    let (c, _, e) = host.run_cf4(&["memory", "withdraw", &m_lead2_f2], &chief_env, "").await;
    assert_eq!(c, 1, "withdraw-after-supersede CLI must fail");
    assert!(e.contains("already been superseded"), "{e}");
    let r = chief_mcp.call("memory_withdraw", json!({"handle": m_lead2_f2})).await;
    assert!(r.is_error && r.text.contains("already been superseded"), "{}", r.text);

    // 9. Verify withdrawn & superseded records stay hidden from default search and show actor identity in `--history`.
    let (c, def_json_str, err) = host.run_cf4(&["memory", "search", "--json", "--limit", "20"], &person_env, "").await;
    assert_eq!(c, 0, "{err}");
    let def_json: Value = serde_json::from_str(&def_json_str).unwrap();
    let default_handles: Vec<&str> =
        def_json["hits"].as_array().unwrap().iter().map(|h| h["record"]["handle"].as_str().unwrap()).collect();
    for hidden in [
        &m_owner,
        &m_lead1_own_a,
        &m_lead1_own_b,
        &m_w1_s1_a,
        &m_w1_s1_b,
        &m_w1_s1_c,
        &m_w1_s1_d,
        &m_lead1_sup_w1,
        &m_lead2_f2,
        &m_chief_on_f1,
    ] {
        assert!(
            !default_handles.contains(&hidden.as_str()),
            "{hidden} must be hidden from default search handles: {default_handles:?}"
        );
    }
    assert!(default_handles.contains(&m_chief_sup_f1.as_str()), "{default_handles:?}");

    let (c, hist_out, err) =
        host.run_cf4(&["memory", "search", "--history", "--id", &m_w1_s1_b], &person_env, "").await;
    assert_eq!(c, 0, "{err}");
    assert!(hist_out.contains("by w1 (worker)"), "{hist_out}");
    assert!(hist_out.contains("withdrawn: ") && hist_out.contains(" by lead1 (lead)"), "{hist_out}");

    let (c, sup_hist_out, err) =
        host.run_cf4(&["memory", "search", "--history", "--id", &m_lead2_f2], &person_env, "").await;
    assert_eq!(c, 0, "{err}");
    assert!(sup_hist_out.contains("by lead2 (lead)"), "{sup_hist_out}");
    assert!(sup_hist_out.contains("superseded by: ") && sup_hist_out.contains("(chief, chief)"), "{sup_hist_out}");

    drop(chief_mcp);
    drop(lead1_mcp);
    drop(lead2_mcp);
    drop(counsel_mcp);
    drop(w1_s1_mcp);
    drop(rev1_mcp);
    host.stop().await;
}

/// Capability gate (`[OE-11]`): a host that does NOT advertise `"project-memory"` causes
/// `cf4 memory withdraw M-1` to refuse locally BEFORE sending any `Board` request over the wire.
#[tokio::test]
async fn oe11_capability_gate_refuses_memory_withdraw_locally_without_project_memory() {
    use std::io::Cursor;
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader as TokioBufReader};
    use tokio::net::UnixListener;

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&proj).unwrap();
    let sock = home.join("no-memory-host.sock");

    let listener = UnixListener::bind(&sock).unwrap();
    let board_calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&board_calls);
    let server = tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let (rd, mut wr) = stream.into_split();
            let mut lines = TokioBufReader::new(rd).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(cf_host::server::WireFrame::Request { id, req }) = serde_json::from_str(&line) else {
                    break;
                };
                let res = match req {
                    HostRequest::Hello { .. } => serde_json::from_value(json!({
                        "kind": "hello",
                        "protocol_version": cf_proto::PROTOCOL_VERSION,
                        "min_protocol": cf_proto::PROTOCOL_VERSION,
                        "max_protocol": cf_proto::PROTOCOL_VERSION,
                        "host_id": "legacy-host",
                        "boot_id": "legacy-boot",
                        "host_version": "4.0.0",
                        "host_pid": 1,
                        "capabilities": ["task-outcomes", "task-checks"],
                    }))
                    .unwrap(),
                    HostRequest::Board { .. } => {
                        seen.fetch_add(1, Ordering::SeqCst);
                        HostResponse::Board { reply: Box::new(BoardReply::Heard) }
                    }
                    other => HostResponse::Error { code: "unknown".to_owned(), message: format!("{other:?}") },
                };
                let out = serde_json::to_string(&cf_host::server::WireFrame::Response { id, res }).unwrap() + "\n";
                if wr.write_all(out.as_bytes()).await.is_err() {
                    break;
                }
            }
        }
    });

    let env = cf_base::env::Env::from_pairs([
        ("HOME", home.to_string_lossy().as_ref()),
        ("CONSENSFLOW4_HOME", home.to_string_lossy().as_ref()),
        ("CF4_SOCKET", sock.to_string_lossy().as_ref()),
        ("CF4_PROJECT", "demo"),
        ("PATH", "/usr/bin:/bin"),
    ]);
    let args = vec!["memory".to_owned(), "withdraw".to_owned(), "M-1".to_owned()];
    let (code, stdout, stderr) = tokio::task::spawn_blocking(move || {
        let mut input = Cursor::new(Vec::new());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = cf4::run(&args, &env, &proj, &mut input, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    })
    .await
    .unwrap();

    server.abort();
    assert_eq!(code, 1, "stdout={stdout} stderr={stderr}");
    assert!(
        stderr.contains("project memory") && stderr.contains("nothing was sent"),
        "expected local capability-gate refusal, got stderr={stderr:?}"
    );
    assert_eq!(
        board_calls.load(Ordering::SeqCst),
        0,
        "cf4 memory withdraw must NEVER send a Board request when host lacks project-memory capability"
    );

    // `cf4 memory withdraw` CLI parse errors MUST NEVER echo canary words on stderr (`T-1636` #1).
    const CANARY: &str = "VALUE_CANARY";
    for bad in [
        vec!["memory".to_owned(), "withdraw".to_owned(), "M-7".to_owned(), CANARY.to_owned()],
        vec!["memory".to_owned(), "withdraw".to_owned(), format!("--{CANARY}")],
        vec!["memory".to_owned(), "withdraw".to_owned(), "M-7".to_owned(), format!("--json={CANARY}")],
    ] {
        let mut input = Cursor::new(Vec::new());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let env = cf_base::env::Env::from_pairs([("PATH", "/usr/bin:/bin")]);
        let code = cf4::run(&bad, &env, tmp.path(), &mut input, &mut out, &mut err);
        let stdout = String::from_utf8(out).unwrap();
        let stderr = String::from_utf8(err).unwrap();
        assert_eq!(code, 2, "{bad:?}: stdout={stdout} stderr={stderr}");
        assert!(
            !stdout.contains(CANARY) && !stderr.contains(CANARY),
            "{bad:?} echoed canary! stdout={stdout:?} stderr={stderr:?}"
        );
    }
}
