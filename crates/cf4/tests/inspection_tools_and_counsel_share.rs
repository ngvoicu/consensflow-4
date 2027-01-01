#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Offline `ITCS-04` integration proof suite for `T-1353`
//! (`.specs/inspection-tools-and-counsel-share/SPEC.md`).
//!
//! **Evidence tier:** Offline fixture/host evidence ONLY (NOT live real-CLI evidence).
//! Exercises the real `HostServer`, real SQLite ledger, real `cf4` CLI binary, real
//! `cf4 mcp member` (verified peer-PID member MCP server spawned inside each member's
//! stand-in terminal PTY), and raw `HostClient` RPC against scripted stand-in harnesses.
//!
//! Covers all 7 `ITCS-04` proof scenarios:
//! 1. Compact `messages_log` size (~20x smaller across 50 multi-KB messages), single-line
//!    preview shape (~120 chars, ID, task, participants, kind, read/unread status), and
//!    `find` matching text past char 120 across CLI and MCP.
//! 2. Direct by-ID full message lookup without redundant `of` (`history --message`,
//!    `messages --all --message`, MCP `history` & `messages_log`), strict cross-Counsel
//!    isolation across CLI/MCP/raw RPC, and `NotAllowed` denial of `LogPage` for non-Counsel
//!    team members (Worker and Chief).
//! 3. Filtered `history` (`--participant`, `--dialogue`) and filtered `board_show`
//!    (`--active`, `--waiting`) with exact CLI/MCP parity.
//! 4. Explicit non-blank empty-search / empty-filter feedback across `messages_log`,
//!    `history`, and `board_show` on both CLI and MCP.
//! 5. Explicit user-only `BoardCall::CounselCopy` attribution, normal `Note` delivery,
//!    continued strict cross-Counsel isolation, and `NotAllowed` refusal for all member roles.
//! 6. Stage 1 mid-turn queue visibility (`say` queued-while-working vs idle wording on CLI
//!    and MCP; `read`/`unread` status in `history --message` and `messages --all`).
//! 7. Two consecutive mid-turn notes (`m-A`, `m-B`) with mid-turn re-read (`again: true`),
//!    multi-note `UnreadBeforeFinish` guidance intact, both notes in one read + same-turn
//!    re-read, second `UnreadBeforeFinish` block while a later `m-C` stays unread, clean turn end
//!    delivery of `m-C`, and final `task finish` success.
//!
//! And for `m-8191`: a member at work is told once that a new message waits, beside a reply of the
//! board's (CLI and MCP) or by the hook between tool calls.

use std::fs::File;
use std::io::{BufRead as _, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use cf_harness::{
    Conversation, DeliveryDoor, Flag, Harness, HarnessMeta, LaunchFile, LaunchSpec, McpServer, MemberLaunch, Named,
    StatusSource,
};
use cf_host::HostClient;
use cf_ledger::{Ledger, NewMessage, Party};
use cf_process::Program;
use cf_proto::{
    BoardCall, BoardReply, BoardView, HostResponse, MemberRole, MessageKind, ProgramState, TaskState, Tier,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout, Instant};

#[path = "common/mini_host.rs"]
mod mini_host;
use mini_host::{board_call, sh_meta, start_project, Hire, MiniHost};

const LIMIT: Duration = Duration::from_secs(30);

/// Minimal terminal stand-in script that emits OSC 7501 status transitions on command (`ctl`
/// pipe), captures bytes typed by `cf-host` (`keys` pipe), and spawns `cf4 mcp member` child
/// scripts (`child <n>`) directly inside the terminal PTY process tree so OS peer-PID
/// verification succeeds.
const STANDIN: &str = r#"io=$1
stty raw -echo 2>/dev/null
exec 3<&0 4<>"$io/ev"
cat -u <&3 3<&- 4>&- >"$io/keys" &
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
    conversation: Option<String>,
}

struct StandInHarness {
    id: &'static str,
    link: bool,
    scratch: PathBuf,
    counter: Arc<AtomicUsize>,
    launched: mpsc::UnboundedSender<LaunchInfo>,
}

impl Harness for StandInHarness {
    fn id(&self) -> &'static str {
        self.id
    }

    fn meta(&self) -> HarnessMeta {
        sh_meta(self.id, self.link)
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn board_link(&self) -> bool {
        self.link
    }

    fn record_at(
        &self,
        place: &cf_harness::record::RecordPlace<'_>,
        name: &str,
    ) -> Result<cf_harness::record::RecordAt, String> {
        Ok(cf_harness::record::RecordAt::File(place.env.home.join("records").join(format!("{name}.txt"))))
    }

    fn record_entries(&self, text: &str) -> Vec<cf_harness::record::Entry> {
        text.lines()
            .filter_map(|line| {
                let mut parts = line.splitn(3, '\t');
                let who = match parts.next()? {
                    "person" => cf_harness::record::Who::Person,
                    "agent" => cf_harness::record::Who::Agent,
                    "summary" => cf_harness::record::Who::Summary,
                    "tool" => cf_harness::record::Who::Tool,
                    "reasoning" => cf_harness::record::Who::Reasoning,
                    _ => return None,
                };
                let at_ms = parts.next()?.parse().ok();
                Some(cf_harness::record::Entry { who, text: parts.next()?.replace('\x1f', "\n"), at_ms })
            })
            .collect()
    }

    fn launch(&self, launch: &MemberLaunch<'_>) -> LaunchSpec {
        let io = self.scratch.join(format!("io{}", self.counter.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&io).unwrap();
        make_fifos(&io, &["ctl", "ev", "keys"]);
        let script = launch.launch_dir.join("standin.sh");
        let terminal = launch.launch_dir.file_name().unwrap().to_string_lossy().into_owned();
        let grant =
            launch.agent_env.iter().find(|(k, _)| k == "CF4_MEMBER").map(|(_, v)| v.clone()).unwrap_or_default();
        let (named, conversation) = match launch.conversation {
            Some(
                Conversation::New { name } | Conversation::TakeUp { name } | Conversation::TakeUpFile { name, .. },
            ) => (Named::AsAsked, Some(name.to_owned())),
            None => (Named::NotKept, None),
        };
        let _ =
            self.launched.send(LaunchInfo { terminal, io: io.clone(), grant, mcp: launch.mcp.cloned(), conversation });
        LaunchSpec {
            program: "sh".to_owned(),
            args: vec![script.to_string_lossy().into_owned(), io.to_string_lossy().into_owned()],
            env: launch.agent_env.to_vec(),
            files: vec![LaunchFile { path: script, contents: STANDIN.to_owned() }],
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

fn bytes_of_pipe(pipe: PathBuf) -> mpsc::UnboundedReceiver<u8> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let Ok(mut file) = File::open(pipe) else { return };
        let mut buf = [0u8; 256];
        while let Ok(n @ 1..) = file.read(&mut buf) {
            if buf[..n].iter().any(|&b| tx.send(b).is_err()) {
                return;
            }
        }
    });
    rx
}

async fn within<T>(what: &str, fut: impl std::future::Future<Output = T>) -> T {
    timeout(LIMIT, fut).await.unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

struct McpToolReply {
    is_error: bool,
    error_code: Option<String>,
    host_code: Option<String>,
    text: String,
}

impl McpToolReply {
    #[track_caller]
    fn ok_text(self) -> String {
        assert!(
            !self.is_error,
            "expected MCP success, got error: {:?} {:?} {}",
            self.error_code, self.host_code, self.text
        );
        self.text
    }

    #[track_caller]
    fn assert_board_refused(self, expected_host_code: &str) -> String {
        assert!(self.is_error, "expected MCP refusal ({expected_host_code}), got ok: {}", self.text);
        assert_eq!(self.error_code.as_deref(), Some("BOARD_REFUSED"), "unexpected errorCode: {}", self.text);
        assert_eq!(self.host_code.as_deref(), Some(expected_host_code), "unexpected hostCode: {}", self.text);
        self.text
    }
}

/// Live `cf4 mcp member` process running inside a member terminal's PTY process tree.
struct McpChild {
    say: std::sync::mpsc::Sender<String>,
    hear: mpsc::UnboundedReceiver<String>,
    next_id: i64,
}

impl McpChild {
    async fn call(&mut self, name: &str, arguments: Value) -> McpToolReply {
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
        McpToolReply { is_error, error_code, host_code, text }
    }
}

/// Controlled handle to one launched stand-in terminal pane.
struct Pane {
    launch: LaunchInfo,
    ctl: std::sync::mpsc::Sender<String>,
    _ev: mpsc::UnboundedReceiver<String>,
    keys: mpsc::UnboundedReceiver<u8>,
    child_seq: usize,
}

impl Pane {
    fn from_launch(launch: LaunchInfo) -> Self {
        let ctl = into_pipe(launch.io.join("ctl"));
        let ev = out_of_pipe(launch.io.join("ev"));
        let keys = bytes_of_pipe(launch.io.join("keys"));
        Self { launch, ctl, _ev: ev, keys, child_seq: 0 }
    }

    fn set_state(&self, state: &str) {
        self.ctl.send(format!("state {state}")).unwrap();
    }

    /// Spawns a real `cf4 mcp member` server inside this terminal PTY, runs the MCP handshake
    /// (`initialize` + `notifications/initialized` + `tools/list`), and verifies the board link is
    /// ready.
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

        let mut child = McpChild { say, hear, next_id: 1 };
        let init = json!({
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "itcs04", "version": "1" }
            }
        });
        child.say.send(init.to_string()).unwrap();
        let init_resp = within("MCP initialize reply", child.hear.recv()).await.unwrap();
        let init_val: Value = serde_json::from_str(&init_resp).unwrap();
        assert_eq!(init_val["id"], json!(0), "{init_val}");

        child.say.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string()).unwrap();
        let list_id = child.next_id;
        child.next_id += 1;
        child.say.send(json!({"jsonrpc": "2.0", "id": list_id, "method": "tools/list"}).to_string()).unwrap();
        let list_resp = within("MCP tools/list reply", child.hear.recv()).await.unwrap();
        let list_val: Value = serde_json::from_str(&list_resp).unwrap();
        assert_eq!(list_val["id"], json!(list_id), "{list_val}");
        assert!(list_val["result"]["tools"].is_array(), "{list_val}");
        child
    }

    /// Waits until `needle` appears in the bytes typed into this terminal by `cf-host`.
    async fn wait_typed(&mut self, stage: &str, needle: &str) -> String {
        let mut buf = Vec::new();
        let res = timeout(LIMIT, async {
            loop {
                let b = self.keys.recv().await.expect("keys pipe closed unexpectedly");
                buf.push(b);
                let text = String::from_utf8_lossy(&buf);
                if text.contains(needle) {
                    return text.into_owned();
                }
            }
        })
        .await;
        res.unwrap_or_else(|_| {
            panic!(
                "timed out at {stage} waiting for typed bytes containing {needle:?} on {}; got {:?}",
                self.launch.terminal,
                String::from_utf8_lossy(&buf)
            )
        })
    }
}

struct Lab {
    host: MiniHost,
    client: HostClient,
    slug: String,
    launched: mpsc::UnboundedReceiver<LaunchInfo>,
    panes: Vec<Pane>,
}

impl Lab {
    async fn start(members: &[Hire<'_>]) -> Self {
        // Short temp dir keeps the Unix socket path well below macOS SUN_LEN (104 bytes).
        let tmp = tempfile::Builder::new().prefix("i-").tempdir().unwrap();
        let scratch = tmp.path().join("io");
        std::fs::create_dir_all(&scratch).unwrap();
        let counter = Arc::new(AtomicUsize::new(0));
        let (tx, launched) = mpsc::unbounded_channel();
        let mk = |id: &'static str, link: bool| -> Arc<dyn Harness> {
            Arc::new(StandInHarness {
                id,
                link,
                scratch: scratch.clone(),
                counter: Arc::clone(&counter),
                launched: tx.clone(),
            })
        };
        let harnesses = vec![mk("mcp-standin", true), mk("mcp-standin-2", true), mk("cli-standin", false)];
        let host = MiniHost::start_with_lines(tmp, harnesses).await;
        let (client, _) = HostClient::connect(&host.socket, "itcs04-person").await.unwrap();
        let slug = start_project(&client, &host.project_dir, "ITCS04", members).await;
        let mut lab = Self { host, client, slug, launched, panes: Vec::new() };
        for &(name, role, ..) in members {
            if !role.takes_tasks() {
                board_call(&lab.client, None, Some(&lab.slug), BoardCall::MemberStart { name: name.to_owned() }).await;
                let pane = lab.wait_launch(name).await;
                pane.set_state("idle");
            }
        }
        lab
    }

    async fn wait_launch(&mut self, terminal: &str) -> &mut Pane {
        let deadline = Instant::now() + LIMIT;
        loop {
            if let Some(pos) = self.panes.iter().position(|p| p.launch.terminal == terminal) {
                return &mut self.panes[pos];
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let info = timeout(remaining, self.launched.recv())
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for launch of {terminal}"))
                .unwrap_or_else(|| panic!("launch channel closed waiting for {terminal}"));
            self.panes.push(Pane::from_launch(info));
        }
    }

    /// Waits for a fresh launch of `terminal` (e.g. after `team switch`), replacing any prior pane.
    async fn wait_relaunch(&mut self, terminal: &str) -> &mut Pane {
        self.panes.retain(|p| p.launch.terminal != terminal);
        self.wait_launch(terminal).await
    }

    fn pane(&self, terminal: &str) -> &Pane {
        self.panes.iter().find(|p| p.launch.terminal == terminal).unwrap_or_else(|| panic!("no pane {terminal}"))
    }

    fn pane_mut(&mut self, terminal: &str) -> &mut Pane {
        self.panes.iter_mut().find(|p| p.launch.terminal == terminal).unwrap_or_else(|| panic!("no pane {terminal}"))
    }

    fn grant(&self, terminal: &str) -> String {
        self.pane(terminal).launch.grant.clone()
    }

    fn ledger(&self) -> Ledger {
        Ledger::open_beside_its_host(&self.host.ledger_path).unwrap()
    }

    async fn board(&self) -> BoardView {
        let res = board_call(&self.client, None, Some(&self.slug), BoardCall::Show { tasks: None }).await;
        let HostResponse::Board { reply, .. } = res else { panic!("board show failed: {res:?}") };
        let BoardReply::Board { board } = *reply else { panic!("unexpected reply: {reply:?}") };
        board
    }

    async fn wait_member_state(&self, name: &str, want: ProgramState) {
        within(&format!("{name} status == {want:?}"), async {
            loop {
                let board = self.board().await;
                if board
                    .members
                    .iter()
                    .find(|m| m.name == name)
                    .and_then(|m| m.status.as_ref())
                    .is_some_and(|s| s.state == want)
                {
                    return;
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await;
    }

    /// Runs the real compiled `cf4` CLI binary with clean environment (no inherited `CF4_*`).
    async fn cli(&self, as_: Option<(&str, &str)>, args: &[&str]) -> (i32, String, String) {
        let bin = PathBuf::from(env!("CARGO_BIN_EXE_cf4"));
        let home = self.host.home.clone();
        let socket = self.host.socket.clone();
        let cwd = self.host.project_dir.clone();
        let slug = self.slug.clone();
        let member = as_.map(|(g, r)| (g.to_owned(), r.to_owned()));
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        tokio::task::spawn_blocking(move || {
            let mut cmd = Program::new(bin)
                .cwd(&cwd)
                .env("HOME", &home)
                .env("CONSENSFLOW4_HOME", &home)
                .env("CF4_SOCKET", &socket)
                .env("PATH", "/usr/bin:/bin");
            for (name, _) in cf_base::env::Env::from_process().iter() {
                if name.to_string_lossy().starts_with("CF4_") {
                    cmd = cmd.without(name);
                }
            }
            if let Some((grant, role)) = member {
                cmd = cmd.env("CF4_MEMBER", grant).env("CF4_ROLE", role);
            } else {
                cmd = cmd.args(["--project", &slug]);
            }
            let output = cmd.args(&args).output().expect("spawn cf4 binary");
            (
                output.code.unwrap_or(-1),
                String::from_utf8(output.stdout).unwrap(),
                String::from_utf8(output.stderr).unwrap(),
            )
        })
        .await
        .unwrap()
    }

    async fn cli_ok(&self, as_: Option<(&str, &str)>, args: &[&str]) -> String {
        let (code, out, err) = self.cli(as_, args).await;
        assert_eq!(code, 0, "cf4 {args:?} failed (code {code}): {err}");
        out
    }

    async fn raw_rpc(&self, member_grant: Option<&str>, call: BoardCall) -> HostResponse {
        board_call(&self.client, member_grant, Some(&self.slug), call).await
    }

    async fn stop(self) {
        drop(self.panes);
        self.host.stop().await;
    }
}

/// Extracts `m-<n>` from a `say` reply like `"m-7 is sent to w1..."` or `"m-7 is queued..."`.
fn sent_message_id(reply: &str) -> String {
    let id = reply.split_whitespace().next().unwrap_or_default();
    assert!(
        id.starts_with("m-") && id[2..].chars().all(|c| c.is_ascii_digit()),
        "expected leading m-<n> id in: {reply:?}"
    );
    id.to_owned()
}

/// 1. Compact `messages_log` size (~20x smaller across 50 multi-KB messages), single-line shape
/// (~120-char previews, ID, task, participants, kind, read/unread status), and `find` matching
/// text past char 120 across both CLI and `cf4 mcp member`.
#[tokio::test]
async fn itcs04_compact_messages_log_size_shape_and_find_past_preview() {
    let mut lab = Lab::start(&[
        ("chief", MemberRole::Chief, None, "mcp-standin"),
        ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-standin"),
        ("counsel1", MemberRole::Counsel, None, "mcp-standin"),
    ])
    .await;

    let mut c1_mcp = lab.pane_mut("counsel1").spawn_mcp_member().await;
    let chief_grant = lab.grant("chief");
    let c1_grant = lab.grant("counsel1");
    let chief_as = Some((chief_grant.as_str(), "chief"));
    let c1_as = Some((c1_grant.as_str(), "counsel"));

    // Create one task so task-scoped messages appear alongside general notes.
    lab.cli_ok(chief_as, &["task", "new", "Audit log", "--brief", "Inspect compact log sizing", "--tier", "standard"])
        .await;
    let w1_pane = lab.wait_launch("w1.T-1").await;
    w1_pane.set_state("idle");
    let w1_grant = lab.grant("w1.T-1");
    // Mark the task brief (m-1) read by w1 so we have both `read` and `unread` messages.
    lab.cli_ok(Some((w1_grant.as_str(), "worker")), &["inbox"]).await;

    // Seed 50 realistic multi-KB messages (~3.8 KB each, multi-line), placing a unique searchable
    // token past char 2000 on messages #17 and #42.
    let filler = "Detailed architecture audit findings, telemetry breakdown, and verification logs. ".repeat(48);
    assert!(filler.len() > 3600);
    let deep_marker = "DEEP_NEEDLE_PAST_CHAR_120_TOKEN";
    let mut marked_ids = Vec::new();
    for i in 1..=50 {
        let body = if i == 17 || i == 42 {
            format!("Report #{i} opening summary.\nSecond paragraph.\n{filler}\nTail marker: {deep_marker} #{i}")
        } else {
            format!("Report #{i} opening summary.\nSecond paragraph.\n{filler}")
        };
        let reply = if i % 5 == 0 {
            lab.cli_ok(chief_as, &["say", "w1", "--task", "T-1", &body]).await
        } else {
            lab.cli_ok(None, &["say", "chief", &body]).await
        };
        if i == 17 || i == 42 {
            marked_ids.push(sent_message_id(&reply));
        }
    }

    let full_cli = lab.cli_ok(c1_as, &["messages", "--all", "--limit", "50"]).await;
    let compact_cli = lab.cli_ok(c1_as, &["messages", "--all", "--compact", "--limit", "50"]).await;
    let full_mcp = c1_mcp.call("messages_log", json!({ "limit": 50 })).await.ok_text();
    let compact_mcp = c1_mcp.call("messages_log", json!({ "compact": true, "limit": 50 })).await.ok_text();

    // CLI and MCP outputs must match byte-for-byte.
    assert_eq!(full_cli, full_mcp, "CLI vs MCP full log drift");
    assert_eq!(compact_cli, compact_mcp, "CLI vs MCP compact log drift");

    // Size reduction: 50 multi-KB messages must be ~20x smaller in compact mode.
    let ratio = full_cli.len() as f64 / compact_cli.len() as f64;
    assert!(
        full_cli.len() > 180_000 && compact_cli.len() < 12_000 && ratio >= 18.0,
        "expected ~20x compact reduction: full={} bytes, compact={} bytes, ratio={ratio:.1}x",
        full_cli.len(),
        compact_cli.len(),
    );

    // Shape: one line per message (no `\n---\n` separators), footer preserved when `has_more`,
    // every line includes id, kind, participants, optional task, read/unread status, and <=120 char preview.
    assert!(!compact_cli.contains("\n---\n"), "compact must not use multi-line separators");
    let lines: Vec<&str> = compact_cli.lines().collect();
    assert_eq!(lines.len(), 51, "expected 50 compact rows + 1 older-messages footer:\n{}", lines.len());
    assert!(lines[50].starts_with("Older messages remain before m-"), "missing footer: {}", lines[50]);
    for row in &lines[..50] {
        let (header, preview) = row.split_once(": ").unwrap_or_else(|| panic!("bad compact row: {row}"));
        assert!(header.starts_with("m-"), "missing id: {header}");
        assert!(header.contains(" -> "), "missing participants: {header}");
        assert!(header.contains(" · note · ") || header.contains(" · task · "), "missing kind: {header}");
        assert!(header.ends_with(" · unread") || header.ends_with(" · read"), "missing status: {header}");
        assert!(preview.chars().count() <= 120, "preview exceeded 120 chars ({}): {preview}", preview.chars().count());
        assert!(preview.ends_with('…'), "long message preview must end with ellipsis: {preview}");
        assert!(!preview.contains('\n'), "compact preview must be single-line: {preview}");
    }
    assert!(lines[..50].iter().any(|r| r.contains(" · T-1 · ")), "expected task-scoped compact rows");

    // Unfiltered full log includes m-1 (`read`) when requesting limit 55, verifying both read and unread tags.
    let all_compact = c1_mcp.call("messages_log", json!({ "compact": true, "limit": 55 })).await.ok_text();
    assert!(all_compact.contains("m-1 · task · chief -> w1 · T-1 · read:"), "expected read tag on m-1:\n{all_compact}");
    assert!(all_compact.contains(" · unread: Report #1 opening summary."), "expected unread tag:\n{all_compact}");

    // `find` matches full message body past char 120 on BOTH CLI and MCP while still returning compact previews.
    let found_cli = lab.cli_ok(c1_as, &["messages", "--all", "--compact", "--find", deep_marker]).await;
    let found_mcp = c1_mcp.call("messages_log", json!({ "compact": true, "find": deep_marker })).await.ok_text();
    assert_eq!(found_cli, found_mcp);
    let found_lines: Vec<&str> = found_cli.lines().collect();
    assert_eq!(found_lines.len(), 2, "expected exactly 2 matches past char 120:\n{found_cli}");
    assert!(found_lines[0].starts_with(&format!("{} · ", marked_ids[0])), "{found_cli}");
    assert!(found_lines[1].starts_with(&format!("{} · ", marked_ids[1])), "{found_cli}");
    assert!(
        !found_cli.contains(deep_marker),
        "compact preview should stay truncated to ~120 chars even though `find` matched past char 120:\n{found_cli}"
    );

    drop(c1_mcp);
    lab.stop().await;
}

/// 2. Direct by-ID full message without redundant `of` (Counsel & Person across CLI and
/// `cf4 mcp member`), strict cross-Counsel isolation (CLI, MCP, raw RPC), and `NotAllowed`
/// denial of `LogPage` (including `message_id`) for Worker and Chief.
#[tokio::test]
async fn itcs04_direct_by_id_without_of_and_strict_cross_counsel_isolation() {
    let mut lab = Lab::start(&[
        ("chief", MemberRole::Chief, None, "mcp-standin"),
        ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-standin"),
        ("counsel1", MemberRole::Counsel, None, "mcp-standin"),
        ("counsel2", MemberRole::Counsel, None, "mcp-standin"),
    ])
    .await;

    let mut c1_mcp = lab.pane_mut("counsel1").spawn_mcp_member().await;
    let mut c2_mcp = lab.pane_mut("counsel2").spawn_mcp_member().await;

    let chief_grant = lab.grant("chief");
    let c1_grant = lab.grant("counsel1");
    let c2_grant = lab.grant("counsel2");
    let chief_as = Some((chief_grant.as_str(), "chief"));
    let c1_as = Some((c1_grant.as_str(), "counsel"));
    let c2_as = Some((c2_grant.as_str(), "counsel"));

    // Create a Chief -> worker message (`m-1`) and an extra long follow-up note (`m-2`) to w1.
    lab.cli_ok(chief_as, &["task", "new", "Build parser", "--brief", "Parse flags cleanly", "--tier", "standard"])
        .await;
    let w1_pane = lab.wait_launch("w1.T-1").await;
    w1_pane.set_state("idle");
    let w1_grant = lab.grant("w1.T-1");
    let w1_as = Some((w1_grant.as_str(), "worker"));
    // w1 reads m-1 so m-1 is `(read)`.
    lab.cli_ok(w1_as, &["inbox"]).await;

    let full_tail = "FULL_TAIL_BEYOND_120_CHARS_VERIFIED";
    let long_note = format!("Chief follow-up note for w1. {} {full_tail}", "detail ".repeat(40));
    let m2_reply = lab.cli_ok(chief_as, &["say", "w1", "--task", "T-1", &long_note]).await;
    let m2_id = sent_message_id(&m2_reply);

    // Counsel2 writes a private message to person AND a pending draft to chief (secret to counsel2).
    let c2_priv_secret = "COUNSEL2_PRIVATE_SECRET_ALPHA";
    let c2_draft_secret = "COUNSEL2_DRAFT_SECRET_BETA";
    let c2_priv_reply = c2_mcp.call("say", json!({ "to": "person", "body": c2_priv_secret })).await.ok_text();
    let c2_priv_id = sent_message_id(&c2_priv_reply);
    let c2_draft_reply = c2_mcp.call("say", json!({ "to": "chief", "body": c2_draft_secret })).await.ok_text();
    let c2_draft_id = sent_message_id(&c2_draft_reply);

    // A. Counsel1 reads Chief/worker messages directly by ID WITHOUT passing `--of` / `of`!
    // Unread message (`m2_id`): full body + `(unread)` / `· unread`.
    let hist_cli_unread = lab.cli_ok(c1_as, &["history", "--message", &m2_id]).await;
    let hist_mcp_unread = c1_mcp.call("history", json!({ "message_id": m2_id })).await.ok_text();
    assert_eq!(hist_cli_unread, hist_mcp_unread);
    assert!(hist_cli_unread.contains("(unread): ") && hist_cli_unread.contains(full_tail), "{hist_cli_unread}");

    let log_cli_unread = lab.cli_ok(c1_as, &["messages", "--all", "--message", &m2_id]).await;
    let log_mcp_unread = c1_mcp.call("messages_log", json!({ "message_id": m2_id })).await.ok_text();
    assert_eq!(log_cli_unread, log_mcp_unread);
    assert!(
        log_cli_unread.contains(&format!("{m2_id} · note from chief to w1 · T-1 · unread\n"))
            && log_cli_unread.contains(full_tail),
        "{log_cli_unread}"
    );

    // Already-read task brief (`m-1`): full body + `(read)` / `· read`, no `--of` needed.
    let hist_m1_cli = lab.cli_ok(c1_as, &["history", "--message", "m-1"]).await;
    let hist_m1_mcp = c1_mcp.call("history", json!({ "message_id": "m-1" })).await.ok_text();
    assert_eq!(hist_m1_cli, hist_m1_mcp);
    assert!(hist_m1_cli.contains("(read): ") && hist_m1_cli.contains("Parse flags cleanly"), "{hist_m1_cli}");

    let log_m1_cli = lab.cli_ok(c1_as, &["messages", "--all", "--message", "m-1"]).await;
    let log_m1_mcp = c1_mcp.call("messages_log", json!({ "message_id": "m-1" })).await.ok_text();
    assert_eq!(log_m1_cli, log_m1_mcp);
    assert!(
        log_m1_cli.contains("m-1 · task from chief to w1 · T-1 · read\n") && log_m1_cli.contains("Parse flags cleanly"),
        "{log_m1_cli}"
    );

    // Person can also fetch by ID directly without `--of`.
    let person_hist = lab.cli_ok(None, &["history", "--message", &m2_id]).await;
    assert_eq!(person_hist, hist_cli_unread);
    let person_log = lab.cli_ok(None, &["messages", "--all", "--message", &m2_id]).await;
    assert_eq!(person_log, log_cli_unread);

    // B. Strict cross-Counsel isolation: Counsel1 CANNOT read Counsel2's messages, drafts, or
    // history via CLI, MCP (`cf4 mcp member`), OR raw RPC.
    for secret_id in [&c2_priv_id, &c2_draft_id] {
        // CLI `history --message` & `messages --all --message`
        let (code, out, err) = lab.cli(c1_as, &["history", "--message", secret_id]).await;
        assert_ne!(code, 0, "counsel1 must not read sibling {secret_id}: {out}");
        assert!(!out.contains(c2_priv_secret) && !out.contains(c2_draft_secret), "{out}");
        assert!(err.contains("not in the project's history"), "{err}");

        let (code, out, err) = lab.cli(c1_as, &["messages", "--all", "--message", secret_id]).await;
        assert_ne!(code, 0, "counsel1 must not read sibling {secret_id} via messages_log: {out}");
        assert!(!out.contains(c2_priv_secret) && !out.contains(c2_draft_secret), "{out}");
        assert!(err.contains("not in the project's history"), "{err}");

        // MCP `history({ message_id })` & `messages_log({ message_id })` -> NotFound
        let err_txt =
            c1_mcp.call("history", json!({ "message_id": secret_id })).await.assert_board_refused("not-found");
        assert!(!err_txt.contains(c2_priv_secret) && !err_txt.contains(c2_draft_secret), "{err_txt}");

        let err_txt =
            c1_mcp.call("messages_log", json!({ "message_id": secret_id })).await.assert_board_refused("not-found");
        assert!(!err_txt.contains(c2_priv_secret) && !err_txt.contains(c2_draft_secret), "{err_txt}");

        // Raw RPC `History { message_id }` & `LogPage { message_id }` -> `not-found`
        let raw_hist = lab
            .raw_rpc(
                Some(&c1_grant),
                BoardCall::History {
                    message_id: Some(secret_id.clone()),
                    of: None,
                    page: None,
                    find: None,
                    tools: false,
                    before: None,
                    limit: None,
                    participant: None,
                    dialogue: false,
                },
            )
            .await;
        assert!(matches!(raw_hist, HostResponse::Error { ref code, .. } if code == "not-found"), "{raw_hist:?}");

        let raw_log = lab
            .raw_rpc(
                Some(&c1_grant),
                BoardCall::LogPage {
                    task_id: None,
                    before_id: None,
                    limit: None,
                    find: None,
                    compact: false,
                    message_id: Some(secret_id.clone()),
                },
            )
            .await;
        assert!(matches!(raw_log, HostResponse::Error { ref code, .. } if code == "not-found"), "{raw_log:?}");
    }

    // `of: "counsel2"` and `participant: "counsel2"` refused across CLI, MCP, and raw RPC.
    for args in [&["history", "--of", "counsel2"][..], &["history", "--of", "chief", "--participant", "counsel2"][..]] {
        let (code, out, err) = lab.cli(c1_as, args).await;
        assert_ne!(code, 0, "counsel1 must be refused {args:?}: {out}");
        assert!(err.contains("Counsel does not read another Counsel"), "{args:?}: {err}");
    }
    let mcp_of = c1_mcp.call("history", json!({ "of": "counsel2" })).await.assert_board_refused("refused");
    assert!(mcp_of.contains("Counsel does not read another Counsel"), "{mcp_of}");
    let mcp_part = c1_mcp
        .call("history", json!({ "of": "chief", "participant": "counsel2" }))
        .await
        .assert_board_refused("refused");
    assert!(mcp_part.contains("Counsel does not read another Counsel"), "{mcp_part}");

    let raw_of = lab
        .raw_rpc(
            Some(&c1_grant),
            BoardCall::History {
                message_id: None,
                of: Some("counsel2".to_owned()),
                page: None,
                find: None,
                tools: false,
                before: None,
                limit: None,
                participant: None,
                dialogue: false,
            },
        )
        .await;
    assert!(matches!(raw_of, HostResponse::Error { ref code, .. } if code == "refused"), "{raw_of:?}");

    let raw_part = lab
        .raw_rpc(
            Some(&c1_grant),
            BoardCall::History {
                message_id: None,
                of: Some("chief".to_owned()),
                page: None,
                find: None,
                tools: false,
                before: None,
                limit: None,
                participant: Some("counsel2".to_owned()),
                dialogue: false,
            },
        )
        .await;
    assert!(matches!(raw_part, HostResponse::Error { ref code, .. } if code == "refused"), "{raw_part:?}");

    // `LogPage { find }` searching for counsel2's secret returns empty/explicit no-match across CLI, MCP, raw RPC.
    for needle in [c2_priv_secret, c2_draft_secret] {
        let cli_find = lab.cli_ok(c1_as, &["messages", "--all", "--find", needle]).await;
        assert_eq!(cli_find, format!("No messages matched find \"{needle}\".\n"));
        let mcp_find = c1_mcp.call("messages_log", json!({ "find": needle })).await.ok_text();
        assert_eq!(mcp_find, cli_find);
        let raw_find = lab
            .raw_rpc(
                Some(&c1_grant),
                BoardCall::LogPage {
                    task_id: None,
                    before_id: None,
                    limit: None,
                    find: Some(needle.to_owned()),
                    compact: false,
                    message_id: None,
                },
            )
            .await;
        match raw_find {
            HostResponse::Board { reply, .. } => match *reply {
                BoardReply::LogPage { messages, has_more } => {
                    assert!(messages.is_empty() && !has_more, "{messages:?}");
                }
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
    }

    // Sanity check: Counsel2 CAN still read its own private message and draft.
    let c2_own = lab.cli_ok(c2_as, &["messages", "--all", "--message", &c2_draft_id]).await;
    assert!(c2_own.contains(c2_draft_secret) && c2_own.contains("pending approval"), "{c2_own}");

    // Both worker and Chief are denied full logs and individual lookups.
    for (label, grant, role_as) in [("worker", w1_grant.as_str(), w1_as), ("chief", chief_grant.as_str(), chief_as)] {
        for call in [
            BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: None,
                find: None,
                compact: false,
                message_id: None,
            },
            BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: None,
                find: None,
                compact: false,
                message_id: Some("m-1".to_owned()),
            },
        ] {
            let res = lab.raw_rpc(Some(grant), call.clone()).await;
            assert!(
                matches!(res, HostResponse::Error { ref code, .. } if code == "not-allowed"),
                "{label} must be denied {call:?} with not-allowed, got: {res:?}"
            );
        }
        let (code, _, err) = lab.cli(role_as, &["messages", "--all", "--message", "m-1"]).await;
        assert_ne!(code, 0, "{label} CLI must be denied messages --all --message");
        assert!(err.contains("only the user or Counsel"), "{label}: {err}");
    }

    drop(c1_mcp);
    drop(c2_mcp);
    lab.stop().await;
}

/// 3 & 4. Filtered `history` (`--participant`, `--dialogue`), filtered `board_show`
/// (`--active`, `--waiting`), and explicit non-blank empty-search / empty-filter feedback
/// across both CLI and `cf4 mcp member` with full parity.
#[tokio::test]
async fn itcs04_filtered_history_board_show_and_empty_search_feedback_parity() {
    let mut lab = Lab::start(&[
        ("chief", MemberRole::Chief, None, "mcp-standin"),
        ("d1", MemberRole::Designer, Some(Tier::Light), "cli-standin"),
        ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-standin"),
        ("w2", MemberRole::Worker, Some(Tier::Light), "cli-standin"),
        ("counsel1", MemberRole::Counsel, None, "mcp-standin"),
    ])
    .await;

    let mut c1_mcp = lab.pane_mut("counsel1").spawn_mcp_member().await;
    let c1_grant = lab.grant("counsel1");
    let c1_as = Some((c1_grant.as_str(), "counsel"));

    // Populate Chief's conversation record with user prompt, Chief reply, tool call, reasoning,
    // and compaction summary.
    let chief_conv = lab.pane("chief").launch.conversation.clone().expect("chief conversation name");
    let records_dir = lab.host.home.join("records");
    std::fs::create_dir_all(&records_dir).unwrap();
    let record_text = [
        "person\t1000\tUser terminal prompt: prioritize release alpha.34.",
        "reasoning\t1001\tHidden reasoning trace about priority ordering.",
        "tool\t1002\tbash cmd: cargo test --workspace",
        "summary\t1003\tCompacted summary of earlier architecture discussion.",
        "agent\t1004\tChief terminal reply: alpha.34 is top priority.",
    ]
    .join("\n")
        + "\n";
    std::fs::write(records_dir.join(format!("{chief_conv}.txt")), record_text).unwrap();

    // Seed board messages involving Chief:
    // - User <-> Chief board messages (SHOULD appear in `--participant user --dialogue`)
    // - Member chatter excluded by the user dialogue filter
    // - Board Handover + Nudge (MUST be excluded by `--dialogue`)
    let chief_grant_before = lab.grant("chief");
    let chief_as_before = Some((chief_grant_before.as_str(), "chief"));
    let user_note_reply = lab.cli_ok(None, &["say", "chief", "User board note: keep scope tight."]).await;
    let user_note_id: i64 = sent_message_id(&user_note_reply).strip_prefix("m-").unwrap().parse().unwrap();
    // Mark the incoming user note read so Chief legitimately received it before switching (`T-1380`).
    lab.ledger().mark_read(&[user_note_id], 1_500).unwrap();
    lab.cli_ok(chief_as_before, &["say", "person", "Chief board note: scope is locked."]).await;
    lab.cli_ok(chief_as_before, &["say", "counsel1", "Chief to Counsel chatter: review plan."]).await;
    lab.cli_ok(c1_as, &["say", "chief", "Counsel draft: starting now."]).await;

    // Create T-1 on w1, have w1 send worker board chatter to Chief, finish, and accept (`Finished`).
    lab.cli_ok(chief_as_before, &["task", "new", "Finished job", "--brief", "done soon", "--tier", "standard"]).await;
    let w1_t1 = lab.wait_launch("w1.T-1").await;
    w1_t1.set_state("idle");
    let w1_t1_grant = lab.grant("w1.T-1");
    lab.cli_ok(Some((w1_t1_grant.as_str(), "worker")), &["inbox"]).await;
    lab.cli_ok(Some((w1_t1_grant.as_str(), "worker")), &["say", "chief", "Worker chatter to chief: building."]).await;
    lab.cli_ok(Some((w1_t1_grant.as_str(), "worker")), &["task", "finish", "Finished T-1"]).await;
    lab.cli_ok(chief_as_before, &["task", "accept", "T-1"]).await;

    // Trigger a real board Handover via `team switch chief --harness mcp-standin-2 --now`.
    lab.cli_ok(None, &["team", "switch", "chief", "--harness", "mcp-standin-2", "--now"]).await;
    let chief_pane = lab.wait_relaunch("chief").await;
    chief_pane.set_state("idle");
    let mut chief_mcp = chief_pane.spawn_mcp_member().await;
    let chief_grant = lab.grant("chief");
    let chief_as = Some((chief_grant.as_str(), "chief"));
    // Both read what waits for them, so that no notice of it stands beside a reply compared below.
    chief_mcp.call("inbox_read", json!({})).await.ok_text();
    c1_mcp.call("inbox_read", json!({})).await.ok_text();

    // Insert a read `MessageKind::Nudge` from `Party::Board` to Chief in the SQLite ledger so
    // board nudges are also verified to be excluded by `--dialogue`.
    {
        let store = lab.ledger();
        let proj = store.project_by_slug(&lab.slug).unwrap().unwrap();
        let chief_row = store.member_by_name(proj.id, "chief").unwrap().unwrap();
        let nudge = store
            .message_add(
                &NewMessage {
                    project_id: proj.id,
                    to: Party::Member(chief_row.id),
                    from: Party::Board,
                    task_id: None,
                    kind: MessageKind::Nudge,
                    body: "Board reminder nudge marker.",
                    reply_to: None,
                    subject_member_id: Some(chief_row.id),
                },
                2_000,
            )
            .unwrap();
        store.mark_read(&[nudge.id], 2_001).unwrap();
    }

    // Verify `history --of chief --participant user --dialogue` (CLI & MCP parity for Counsel
    // and Chief self-inspection).
    let cli_c1 = lab.cli_ok(c1_as, &["history", "--of", "chief", "--participant", "user", "--dialogue"]).await;
    let mcp_c1 =
        c1_mcp.call("history", json!({ "of": "chief", "participant": "user", "dialogue": true })).await.ok_text();
    let cli_chief = lab.cli_ok(chief_as, &["history", "--participant", "user", "--dialogue"]).await;
    let mcp_chief = chief_mcp.call("history", json!({ "participant": "user", "dialogue": true })).await.ok_text();

    assert_eq!(cli_c1, mcp_c1, "Counsel CLI vs MCP filtered history drift");
    assert_eq!(cli_chief, mcp_chief, "Chief CLI vs MCP filtered history drift");
    assert_eq!(cli_c1, cli_chief, "Counsel vs Chief filtered history drift");

    for must_have in [
        "User terminal prompt: prioritize release alpha.34.",
        "Chief terminal reply: alpha.34 is top priority.",
        "User board note: keep scope tight.",
        "Chief board note: scope is locked.",
    ] {
        assert!(cli_c1.contains(must_have), "missing expected user-Chief dialogue {must_have:?}:\n{cli_c1}");
    }
    for must_exclude in [
        "Chief to Counsel chatter",
        "Counsel draft",
        "Worker chatter to chief",
        "Hidden reasoning trace",
        "cargo test --workspace",
        "Compacted summary",
        "You are the Chief now",
        "Board reminder nudge marker",
        "tool call",
    ] {
        assert!(!cli_c1.contains(must_exclude), "noise {must_exclude:?} leaked into dialogue:\n{cli_c1}");
    }

    // Create remaining tasks in distinct states to verify `board --active` and `board --waiting`:
    // - T-1: Finished (neither active nor waiting)
    // - T-2: Working on w1 (active only, NOT waiting)
    // - T-3: Lined behind w1 (both active AND waiting)
    // - T-4: Backlog (both active AND waiting)
    // - T-5: Waiting for an answer on w2 (active and waiting)
    lab.cli_ok(chief_as, &["task", "new", "Active working job", "--brief", "stay working", "--tier", "standard"]).await;
    let w1_t2 = lab.wait_launch("w1.T-2").await;
    w1_t2.set_state("idle");
    let w1_t2_grant = lab.grant("w1.T-2");
    lab.cli_ok(Some((w1_t2_grant.as_str(), "worker")), &["inbox"]).await;

    lab.cli_ok(chief_as, &["task", "new", "Lined waiting job", "--brief", "in line", "--tier", "standard"]).await;
    lab.cli_ok(chief_as, &["task", "new", "Backlog waiting job", "--brief", "backlog"]).await;

    lab.cli_ok(chief_as, &["task", "new", "Question waiting job", "--brief", "ask first", "--tier", "light"]).await;
    let w2_t5 = lab.wait_launch("w2.T-5").await;
    w2_t5.set_state("idle");
    let w2_t5_grant = lab.grant("w2.T-5");
    lab.cli_ok(Some((w2_t5_grant.as_str(), "worker")), &["inbox"]).await;
    lab.cli_ok(Some((w2_t5_grant.as_str(), "worker")), &["ask", "Need confirmation?"]).await;

    let active_cli = lab.cli_ok(c1_as, &["board", "--active"]).await;
    let active_mcp = c1_mcp.call("board_show", json!({ "tasks": "active" })).await.ok_text();
    assert_eq!(active_cli, active_mcp, "CLI vs MCP board --active drift");
    assert!(!active_cli.contains("Finished job"), "finished task must be excluded by --active:\n{active_cli}");
    for expected in ["Active working job", "Lined waiting job", "Backlog waiting job", "Question waiting job"] {
        assert!(active_cli.contains(expected), "missing {expected:?} in board --active:\n{active_cli}");
    }

    let waiting_cli = lab.cli_ok(c1_as, &["board", "--waiting"]).await;
    let waiting_mcp = c1_mcp.call("board_show", json!({ "tasks": "waiting" })).await.ok_text();
    assert_eq!(waiting_cli, waiting_mcp, "CLI vs MCP board --waiting drift");
    assert!(!waiting_cli.contains("Finished job"), "finished task excluded by --waiting:\n{waiting_cli}");
    assert!(!waiting_cli.contains("Active working job"), "working task excluded by --waiting:\n{waiting_cli}");
    for expected in ["Lined waiting job", "Backlog waiting job", "Question waiting job"] {
        assert!(waiting_cli.contains(expected), "missing {expected:?} in board --waiting:\n{waiting_cli}");
    }

    // 4. Explicit non-blank empty-search / empty-filter feedback (CLI & MCP parity).
    // a) messages_log --find & --task
    let empty_find_cli = lab.cli_ok(c1_as, &["messages", "--all", "--find", "no_such_needle_xyz"]).await;
    let empty_find_mcp = c1_mcp.call("messages_log", json!({ "find": "no_such_needle_xyz" })).await.ok_text();
    assert_eq!(empty_find_cli, "No messages matched find \"no_such_needle_xyz\".\n");
    assert_eq!(empty_find_cli, empty_find_mcp);

    let empty_task_cli = lab.cli_ok(c1_as, &["messages", "--all", "--task", "T-999"]).await;
    let empty_task_mcp = c1_mcp.call("messages_log", json!({ "task_id": "T-999" })).await.ok_text();
    assert_eq!(empty_task_cli, "No messages matched task T-999.\n");
    assert_eq!(empty_task_cli, empty_task_mcp);

    // b) history --find, --participant (alone), and --participant + --dialogue
    let hist_empty_find_cli = lab.cli_ok(c1_as, &["history", "--of", "chief", "--find", "no_such_word_xyz"]).await;
    let hist_empty_find_mcp =
        c1_mcp.call("history", json!({ "of": "chief", "find": "no_such_word_xyz" })).await.ok_text();
    assert_eq!(hist_empty_find_cli, "Nothing in the Chief's history says \"no_such_word_xyz\".\n");
    assert_eq!(hist_empty_find_cli, hist_empty_find_mcp);

    let hist_empty_d1_cli = lab.cli_ok(c1_as, &["history", "--of", "chief", "--participant", "d1"]).await;
    let hist_empty_d1_mcp = c1_mcp.call("history", json!({ "of": "chief", "participant": "d1" })).await.ok_text();
    assert_eq!(hist_empty_d1_cli, "No history entries matched your filters for the Chief (participant=@d1).\n");
    assert_eq!(hist_empty_d1_cli, hist_empty_d1_mcp);

    let hist_empty_part_cli =
        lab.cli_ok(c1_as, &["history", "--of", "chief", "--participant", "board", "--dialogue"]).await;
    let hist_empty_part_mcp =
        c1_mcp.call("history", json!({ "of": "chief", "participant": "board", "dialogue": true })).await.ok_text();
    assert_eq!(
        hist_empty_part_cli,
        "No history entries matched your filters for the Chief (participant=board, dialogue).\n"
    );
    assert_eq!(hist_empty_part_cli, hist_empty_part_mcp);

    // c) board --waiting empty (cancel T-3, T-4, T-5 so only Finished T-1 and Working T-2 remain)
    lab.cli_ok(chief_as, &["task", "cancel", "T-3"]).await;
    lab.cli_ok(chief_as, &["task", "cancel", "T-4"]).await;
    lab.cli_ok(chief_as, &["task", "cancel", "T-5"]).await;
    let empty_waiting_cli = lab.cli_ok(c1_as, &["board", "--waiting"]).await;
    let empty_waiting_mcp = c1_mcp.call("board_show", json!({ "tasks": "waiting" })).await.ok_text();
    assert_eq!(empty_waiting_cli, empty_waiting_mcp);
    assert!(empty_waiting_cli.contains("Tasks\n  No waiting tasks match.\n"), "{empty_waiting_cli}");
    assert!(!empty_waiting_cli.contains("  none yet\n"), "{empty_waiting_cli}");

    // d) board --active empty (cancel T-2 so only Finished/Cancelled tasks remain)
    lab.cli_ok(chief_as, &["task", "cancel", "T-2"]).await;
    let empty_active_cli = lab.cli_ok(c1_as, &["board", "--active"]).await;
    let empty_active_mcp = c1_mcp.call("board_show", json!({ "tasks": "active" })).await.ok_text();
    assert_eq!(empty_active_cli, empty_active_mcp);
    assert!(empty_active_cli.contains("Tasks\n  No active tasks match.\n"), "{empty_active_cli}");
    assert!(!empty_active_cli.contains("  none yet\n"), "{empty_active_cli}");

    drop(chief_mcp);
    drop(c1_mcp);
    lab.stop().await;
}

/// 5. Explicit user-only `BoardCall::CounselCopy`: verified person sends an attributed copy to
/// `counsel2` delivered as a normal `Note` from `you` with `[Copy shared by the user ...]`
/// header, `counsel2` still has ZERO access to `counsel1`'s history/messages/drafts, and raw
/// Counsel, Chief and Worker are denied `CounselCopy`.
#[tokio::test]
async fn itcs04_explicit_user_only_counsel_copy_and_isolation() {
    let mut lab = Lab::start(&[
        ("chief", MemberRole::Chief, None, "mcp-standin"),
        ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-standin"),
        ("counsel1", MemberRole::Counsel, None, "mcp-standin"),
        ("counsel2", MemberRole::Counsel, None, "mcp-standin"),
    ])
    .await;

    let mut c1_mcp = lab.pane_mut("counsel1").spawn_mcp_member().await;
    let mut c2_mcp = lab.pane_mut("counsel2").spawn_mcp_member().await;
    let chief_grant = lab.grant("chief");
    let c1_grant = lab.grant("counsel1");
    let c2_grant = lab.grant("counsel2");
    let c2_as = Some((c2_grant.as_str(), "counsel"));

    // Give w1 a task so we have a live worker grant to test `CounselCopy` denial from a worker.
    lab.cli_ok(Some((chief_grant.as_str(), "chief")), &["task", "new", "Work", "--brief", "do", "--tier", "standard"])
        .await;
    let w1_pane = lab.wait_launch("w1.T-1").await;
    w1_pane.set_state("idle");
    let w1_grant = lab.grant("w1.T-1");

    // Seed private material on counsel1 (private message to person + pending draft to chief).
    let c1_priv_secret = "COUNSEL1_PRIVATE_SECRET_NEVER_SHARED";
    let c1_draft_secret = "COUNSEL1_DRAFT_SECRET_NEVER_SHARED";
    let c1_priv_id =
        sent_message_id(&c1_mcp.call("say", json!({ "to": "person", "body": c1_priv_secret })).await.ok_text());
    let c1_draft_id =
        sent_message_id(&c1_mcp.call("say", json!({ "to": "chief", "body": c1_draft_secret })).await.ok_text());

    // Verified `Caller::Person` sends `BoardCall::CounselCopy` to `counsel2`.
    let copy_res = lab
        .raw_rpc(
            None,
            BoardCall::CounselCopy {
                to: "counsel2".to_owned(),
                body: "Agreed direction: keep Stage 1 in alpha.34.".to_owned(),
                source: Some("counsel1 discussion".to_owned()),
            },
        )
        .await;
    let copy_msg = match copy_res {
        HostResponse::Board { reply, .. } => match *reply {
            BoardReply::Message { message, queued_while_working, .. } => {
                assert!(!queued_while_working, "counsel2 is idle");
                message
            }
            other => panic!("unexpected reply: {other:?}"),
        },
        other => panic!("person CounselCopy failed: {other:?}"),
    };
    assert_eq!(copy_msg.kind, MessageKind::Note);
    assert_eq!(copy_msg.from, "you");
    assert_eq!(copy_msg.to, "counsel2");
    assert!(copy_msg.withheld.is_none());
    assert!(
        copy_msg.body.starts_with("[Copy shared by the user — counsel1 discussion]\n\n")
            && copy_msg.body.contains("Agreed direction: keep Stage 1 in alpha.34."),
        "{}",
        copy_msg.body
    );

    // Counsel2 reads the delivered copy cleanly via `cf4 mcp member` `inbox_read`.
    let c2_inbox = c2_mcp.call("inbox_read", json!({})).await.ok_text();
    assert!(
        c2_inbox.contains("[Copy shared by the user — counsel1 discussion]")
            && c2_inbox.contains("Agreed direction: keep Stage 1 in alpha.34."),
        "{c2_inbox}"
    );

    // Isolation remains airtight: Counsel2 STILL has zero access to Counsel1's history, messages, or drafts.
    let err = c2_mcp.call("history", json!({ "of": "counsel1" })).await.assert_board_refused("refused");
    assert!(err.contains("Counsel does not read another Counsel"), "{err}");
    for secret_id in [&c1_priv_id, &c1_draft_id] {
        c2_mcp.call("history", json!({ "message_id": secret_id })).await.assert_board_refused("not-found");
        c2_mcp.call("messages_log", json!({ "message_id": secret_id })).await.assert_board_refused("not-found");
    }
    let find_secret = c2_mcp.call("messages_log", json!({ "find": c1_priv_secret })).await.ok_text();
    assert_eq!(find_secret, format!("No messages matched find \"{c1_priv_secret}\".\n"));
    let c2_log = lab.cli_ok(c2_as, &["messages", "--all"]).await;
    assert!(!c2_log.contains(c1_priv_secret) && !c2_log.contains(c1_draft_secret), "{c2_log}");

    // Raw `BoardCall::CounselCopy` from EVERY non-person role fails with `not-allowed`.
    for (role_name, grant) in [
        ("counsel1", c1_grant.as_str()),
        ("chief", chief_grant.as_str()),
        ("counsel2", c2_grant.as_str()),
        ("w1", w1_grant.as_str()),
    ] {
        let res = lab
            .raw_rpc(
                Some(grant),
                BoardCall::CounselCopy {
                    to: "counsel2".to_owned(),
                    body: "Unauthorized copy attempt".to_owned(),
                    source: Some("spoofed".to_owned()),
                },
            )
            .await;
        assert!(
            matches!(res, HostResponse::Error { ref code, .. } if code == "not-allowed"),
            "{role_name} must be denied CounselCopy with not-allowed, got: {res:?}"
        );
    }

    drop(c1_mcp);
    drop(c2_mcp);
    lab.stop().await;
}

/// 6 & 7. Stage 1 mid-turn queue visibility (`say` queued-while-working vs idle on CLI & MCP,
/// `read`/`unread` in `history --message` & `messages --all`) AND two consecutive mid-turn
/// notes (`m-A`, `m-B`) with mid-turn re-read (`again: true`), multi-note `UnreadBeforeFinish`
/// guidance intact, both notes in one read + same-turn re-read, second `UnreadBeforeFinish` block
/// for a later `m-C`, clean turn end delivery of `m-C`, and final `task finish` success.
#[tokio::test]
async fn itcs04_mid_turn_queue_visibility_and_two_consecutive_notes() {
    let mut lab = Lab::start(&[
        ("chief", MemberRole::Chief, None, "mcp-standin"),
        ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-standin"),
        ("counsel1", MemberRole::Counsel, None, "mcp-standin"),
    ])
    .await;

    let mut chief_mcp = lab.pane_mut("chief").spawn_mcp_member().await;
    let mut c1_mcp = lab.pane_mut("counsel1").spawn_mcp_member().await;
    let chief_grant = lab.grant("chief");
    let c1_grant = lab.grant("counsel1");
    let chief_as = Some((chief_grant.as_str(), "chief"));
    let c1_as = Some((c1_grant.as_str(), "counsel"));

    let ptr = format!("{}\r", cf_engine::text::POINTER);

    // Chief creates T-1 for w1; w1 starts idle, receives the board pointer, enters Turn 1 (`Working`),
    // and reads `m-1`.
    lab.cli_ok(chief_as, &["task", "new", "Implement widget", "--brief", "Build the widget", "--tier", "standard"])
        .await;
    {
        let w1_pane = lab.wait_launch("w1.T-1").await;
        w1_pane.set_state("idle");
        w1_pane.wait_typed("turn-1 task pointer", &ptr).await;
        w1_pane.set_state("working");
    }
    lab.wait_member_state("w1", ProgramState::Working).await;

    let w1_grant = lab.grant("w1.T-1");
    let w1_as = Some((w1_grant.as_str(), "worker"));

    // Helper to invoke `cf4 --json inbox` as w1 and decode `BoardReply::Inbox`.
    async fn w1_inbox_json(lab: &Lab, w1_as: Option<(&str, &str)>) -> (Vec<cf_proto::MessageView>, u32, bool) {
        let out = lab.cli_ok(w1_as, &["--json", "inbox"]).await;
        match serde_json::from_str::<BoardReply>(&out).unwrap() {
            BoardReply::Inbox { messages, more, again, .. } => (messages, more, again),
            other => panic!("expected Inbox reply, got {other:?}"),
        }
    }

    let (first_msgs, first_more, first_again) = w1_inbox_json(&lab, w1_as).await;
    assert_eq!(first_msgs.len(), 1);
    assert_eq!((first_msgs[0].id.as_str(), first_more, first_again), ("m-1", 0, false));

    // While w1 is mid-turn (`Working`), chief sends two consecutive mid-turn notes:
    // `m-A` via CLI and `m-B` via MCP (`cf4 mcp member`). BOTH must report queued-while-working!
    let say_a_cli = lab.cli_ok(chief_as, &["say", "w1", "--task", "T-1", "Note A: add input validation."]).await;
    let m_a = sent_message_id(&say_a_cli);
    assert_eq!(
        say_a_cli,
        format!(
            "{m_a} is sent to w1 (queued while working — delivered when its current turn ends or before finish).\n"
        )
    );

    let say_b_mcp = chief_mcp
        .call("say", json!({ "to": "w1", "task_id": "T-1", "body": "Note B: update docs too." }))
        .await
        .ok_text();
    let m_b = sent_message_id(&say_b_mcp);
    assert_eq!(
        say_b_mcp,
        format!(
            "{m_b} is sent to w1 (queued while working — delivered when its current turn ends or before finish).\n"
        )
    );

    // Before inbox read: BOTH `history --message` and `messages --all` show `unread` for m-A and m-B.
    for id in [&m_a, &m_b] {
        let h_cli = lab.cli_ok(c1_as, &["history", "--message", id]).await;
        let h_mcp = c1_mcp.call("history", json!({ "message_id": id })).await.ok_text();
        assert_eq!(h_cli, h_mcp);
        assert!(h_cli.contains("(unread): "), "expected (unread) for {id}:\n{h_cli}");
    }
    let log_before = lab.cli_ok(c1_as, &["messages", "--all", "--task", "T-1"]).await;
    assert!(log_before.contains(&format!("{m_a} · note from chief to w1 · T-1 · unread\n")), "{log_before}");
    assert!(log_before.contains(&format!("{m_b} · note from chief to w1 · T-1 · unread\n")), "{log_before}");

    // Step 7a: Worker calls `inbox` mid-turn BEFORE `task finish` -> `again: true, more: 2`,
    // replaying `m-1` ONLY; neither `m-A` nor `m-B` is marked read.
    let (mid_msgs, mid_more, mid_again) = w1_inbox_json(&lab, w1_as).await;
    assert_eq!(mid_msgs.len(), 1);
    assert_eq!((mid_msgs[0].id.as_str(), mid_more, mid_again), ("m-1", 2, true));
    assert!(lab.cli_ok(c1_as, &["history", "--message", &m_a]).await.contains("(unread): "));
    assert!(lab.cli_ok(c1_as, &["history", "--message", &m_b]).await.contains("(unread): "));

    // Step 7b: Worker calls `task finish` #1 -> fails with `UnreadBeforeFinish` containing the
    // multi-note guidance naming both `m-A` and `m-B`.
    let (code1, _, err1) = lab.cli(w1_as, &["task", "finish", "Attempt 1 before reading notes"]).await;
    assert_ne!(code1, 0, "task finish #1 must be blocked by UnreadBeforeFinish");
    for expected in [
        "T-1 has 2 unread messages",
        m_a.as_str(),
        m_b.as_str(),
        "Notes about one task arrive together",
        "end your turn without calling task finish",
    ] {
        assert!(err1.contains(expected), "missing {expected:?} in UnreadBeforeFinish #1:\n{err1}");
    }

    // Step 7c: Worker calls `inbox` #1 (same turn) -> `again: false, more: 0`, and `m-A` and `m-B`
    // come together.
    let (pop1_msgs, pop1_more, pop1_again) = w1_inbox_json(&lab, w1_as).await;
    assert_eq!(pop1_msgs.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), [m_a.as_str(), m_b.as_str()]);
    assert_eq!((pop1_more, pop1_again), (0, false));
    assert!(pop1_msgs[0].body.contains("Note A: add input validation."));
    assert!(pop1_msgs[1].body.contains("Note B: update docs too."));

    // Step 7d: a third note, `m-C`, comes in the same turn. `inbox` #2 -> `again: true, more: 1`
    // (re-reads `m-A` and `m-B` ONLY; `m-C` stays unread!).
    let say_c_cli = lab.cli_ok(chief_as, &["say", "w1", "--task", "T-1", "Note C: add a changelog line."]).await;
    let m_c = sent_message_id(&say_c_cli);
    let (reread_msgs, reread_more, reread_again) = w1_inbox_json(&lab, w1_as).await;
    assert_eq!(reread_msgs.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), [m_a.as_str(), m_b.as_str()]);
    assert_eq!((reread_more, reread_again), (1, true));

    // `m-A` and `m-B` are now `read` while `m-C` remains `unread` in both `history --message` and
    // `messages --all`.
    let log_mid = lab.cli_ok(c1_as, &["messages", "--all", "--task", "T-1"]).await;
    for (id, state) in [(&m_a, "read"), (&m_b, "read"), (&m_c, "unread")] {
        assert!(lab.cli_ok(c1_as, &["history", "--message", id]).await.contains(&format!("({state}): ")), "{id}");
        assert!(log_mid.contains(&format!("{id} · note from chief to w1 · T-1 · {state}\n")), "{log_mid}");
    }

    // Blocker 1 (`T-1380`): While `m-C` is STILL unread, worker self-history (`text`, `items`,
    // `find`, and `--participant chief --dialogue`) MUST NOT leak `m-C`, while `Person` and
    // `Counsel1` still see `m-C` cleanly. Also verify NB-1: non-Counsel MCP `history({ of })`
    // is refused by the host instead of silently returning self-history.
    let w1_hist_dlg = lab.cli_ok(w1_as, &["history", "--participant", "chief", "--dialogue"]).await;
    assert!(w1_hist_dlg.contains("Note A: add input validation."), "{w1_hist_dlg}");
    assert!(
        !w1_hist_dlg.contains("Note C: add a changelog line."),
        "unread m-C leaked in worker history:\n{w1_hist_dlg}"
    );
    let w1_hist_json = lab.cli_ok(w1_as, &["--json", "history", "--participant", "chief", "--dialogue"]).await;
    let BoardReply::History { text: w1_jtext, items: w1_jitems, .. } = serde_json::from_str(&w1_hist_json).unwrap()
    else {
        panic!("expected History JSON");
    };
    assert!(!w1_jtext.contains("Note C: add a changelog line."), "{w1_jtext}");
    assert!(!w1_jitems.iter().any(|i| i.text.contains("Note C: add a changelog line.")), "{w1_jitems:?}");
    let w1_find_c = lab.cli_ok(w1_as, &["history", "--find", "add a changelog line"]).await;
    assert!(w1_find_c.contains("Nothing in w1's history says"), "unread m-C matched worker find:\n{w1_find_c}");
    assert!(lab
        .cli_ok(None, &["history", "--of", "w1", "--participant", "chief", "--dialogue"])
        .await
        .contains("Note C: add a changelog line."));
    assert!(c1_mcp
        .call("history", json!({ "of": "w1", "participant": "chief", "dialogue": true }))
        .await
        .ok_text()
        .contains("Note C: add a changelog line."));
    let denied = chief_mcp.call("history", json!({"of":"w1"})).await.assert_board_refused("refused");
    assert!(denied.contains("a team member reads only its own history"), "{denied}");

    // Step 7e: Worker calls `task finish` #2 while `m-C` is still unread -> `UnreadBeforeFinish`
    // STILL blocks finishing (intact!), naming `m-C`.
    let (code2, _, err2) = lab.cli(w1_as, &["task", "finish", "Attempt 2 while m-C unread"]).await;
    assert_ne!(code2, 0, "task finish #2 must STILL be blocked by UnreadBeforeFinish");
    assert!(err2.contains("T-1 has 1 unread message") && err2.contains(&m_c), "{err2}");

    // Step 7f: Clean turn end (`state done`) -> host delivers `m-C` pointer -> worker starts
    // Turn 2 (`state working`) and reads `m-C` (`again: false, more: 0`).
    {
        let w1_pane = lab.pane_mut("w1.T-1");
        w1_pane.set_state("done");
        w1_pane.wait_typed("turn-2 m-C pointer", &ptr).await;
        w1_pane.set_state("working");
    }
    lab.wait_member_state("w1", ProgramState::Working).await;

    let (pop2_msgs, pop2_more, pop2_again) = w1_inbox_json(&lab, w1_as).await;
    assert_eq!(pop2_msgs.len(), 1);
    assert_eq!((pop2_msgs[0].id.as_str(), pop2_more, pop2_again), (m_c.as_str(), 0, false));
    assert!(pop2_msgs[0].body.contains("Note C: add a changelog line."));

    // Once `m-C` is read via inbox, worker self-history now includes `m-C` cleanly.
    let w1_hist_after = lab.cli_ok(w1_as, &["history", "--participant", "chief", "--dialogue"]).await;
    assert!(w1_hist_after.contains("Note C: add a changelog line."), "{w1_hist_after}");

    // `m-C` is now `(read)` in `history --message` and `read` in `messages --all` (CLI & MCP).
    let h_c_cli = lab.cli_ok(c1_as, &["history", "--message", &m_c]).await;
    let h_c_mcp = c1_mcp.call("history", json!({ "message_id": m_c })).await.ok_text();
    assert_eq!(h_c_cli, h_c_mcp);
    assert!(h_c_cli.contains("(read): "), "{h_c_cli}");
    let log_after = c1_mcp.call("messages_log", json!({ "task_id": "T-1", "compact": true })).await.ok_text();
    assert!(log_after.contains(&format!("{m_c} · note · chief -> w1 · T-1 · read:")), "{log_after}");

    // Step 6 (idle transition): when worker goes idle (`state done`), `say` uses the normal sent
    // wording (NO `"queued while working"`) on both CLI and MCP!
    lab.pane("w1.T-1").set_state("done");
    lab.wait_member_state("w1", ProgramState::Done).await;
    let idle_cli = lab.cli_ok(chief_as, &["say", "w1", "--task", "T-1", "Idle check note."]).await;
    let m_idle = sent_message_id(&idle_cli);
    assert_eq!(idle_cli, format!("{m_idle} is sent to w1.\n"), "idle CLI say must not say queued while working");

    // Idle MCP delivery to a standing seat also skips the queued indicator.
    let idle_mcp = chief_mcp.call("say", json!({"to":"counsel1","body":"Review this update."})).await.ok_text();
    let idle_id = sent_message_id(&idle_mcp);
    assert_eq!(idle_mcp, format!("{idle_id} is sent to counsel1.\n"));

    // Worker reads the idle note and finishes T-1 cleanly (`task finish` succeeds!).
    {
        let w1_pane = lab.pane_mut("w1.T-1");
        w1_pane.wait_typed("turn-3 idle note pointer", &ptr).await;
        w1_pane.set_state("working");
    }
    let (idle_msgs, idle_more, idle_again) = w1_inbox_json(&lab, w1_as).await;
    assert_eq!(idle_msgs.len(), 1);
    assert_eq!((idle_msgs[0].id.as_str(), idle_more, idle_again), (m_idle.as_str(), 0, false));

    let finished = lab.cli_ok(w1_as, &["task", "finish", "All notes incorporated and verified."]).await;
    assert!(finished.contains("T-1  done  w1"), "{finished}");
    let board = lab.board().await;
    assert_eq!(board.tasks.iter().find(|t| t.id == "T-1").unwrap().state, TaskState::Done);

    drop(chief_mcp);
    drop(c1_mcp);
    lab.stop().await;
}

/// A member at work, whose harness runs no hook of the board's, is told beside the reply to its
/// next call that a message waits, on the command line and by its tools, once for each new one; the
/// same host answers `cf4 session-role --mid-turn`, which shares what was told. The message stays
/// unread, and is brought to it as its turn ends.
#[tokio::test]
async fn a_member_at_work_is_told_once_that_a_new_message_waits() {
    const ONE: &str = "\n---\n1 new message waits for you. End your turn at the next safe step, even in the middle of your work: the board then brings it to you, and you go on.\n";
    const TWO: &str =
        "2 new messages wait for you. End your turn at the next safe step, even in the middle of your work: the board then brings them to you, and you go on.";
    let mut lab = Lab::start(&[
        ("chief", MemberRole::Chief, None, "mcp-standin"),
        ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-standin"),
        ("w2", MemberRole::Worker, Some(Tier::Standard), "mcp-standin"),
    ])
    .await;
    let chief_grant = lab.grant("chief");
    let chief_as = Some((chief_grant.as_str(), "chief"));
    // The board's line, and the Enter it presses after it.
    let entered = "\r";
    for (task, member) in [("T-1", "w1"), ("T-2", "w2")] {
        lab.cli_ok(chief_as, &["task", "new", task, "--brief", "Build it", "--tier", "standard"]).await;
        let pane = lab.wait_launch(&format!("{member}.{task}")).await;
        pane.set_state("idle");
        pane.wait_typed("the task", entered).await;
        pane.set_state("working");
        lab.wait_member_state(member, ProgramState::Working).await;
    }
    let grant = lab.grant("w1.T-1");
    let w1 = Some((grant.as_str(), "worker"));
    let mut w2 = lab.pane_mut("w2.T-2").spawn_mcp_member().await;

    // Told to read its inbox and about to: no word of what waits there.
    let shown = lab.cli_ok(w1, &["task", "show"]).await;
    assert!(!shown.contains("waits for you"), "{shown}");
    lab.cli_ok(w1, &["inbox"]).await;
    w2.call("inbox_read", json!({})).await.ok_text();

    for task in ["T-1", "T-2"] {
        lab.cli_ok(chief_as, &["say", task, "Use tabs."]).await;
    }
    let shown = [lab.cli_ok(w1, &["task", "show"]).await, w2.call("task_show", json!({})).await.ok_text()];
    let after = [lab.cli_ok(w1, &["task", "show"]).await, w2.call("task_show", json!({})).await.ok_text()];
    for (shown, after) in shown.iter().zip(&after) {
        assert_eq!(*shown, format!("{}{ONE}", after.trim_end()));
    }

    let hook = async || {
        let env = [("CF4_MEMBER", grant.as_str()), ("CF4_ROLE", "worker")];
        let event = r#"{"hook_event_name":"PostToolUse","session_id":"s-1","tool_name":"Bash"}"#;
        let (code, out, err) = lab.host.run_cf4(&["session-role", "--mid-turn"], &env, event).await;
        assert_eq!((code, err.as_str()), (0, ""));
        out
    };
    assert_eq!(hook().await, "", "told already");
    lab.cli_ok(chief_as, &["say", "T-1", "And a test."]).await;
    assert!(hook().await.contains(TWO));
    assert_eq!(hook().await, "");
    // Its hook has asked: that alone tells of the next.
    lab.cli_ok(chief_as, &["say", "T-1", "And one more."]).await;
    let shown = lab.cli_ok(w1, &["task", "show"]).await;
    assert!(!shown.contains("waits for you") && !shown.contains("wait for you"), "{shown}");
    assert!(hook().await.contains("3 new messages wait for you."));

    lab.pane("w1.T-1").set_state("idle");
    lab.pane_mut("w1.T-1").wait_typed("the notes", entered).await;
    let read = lab.cli_ok(w1, &["inbox"]).await;
    assert!(read.contains("Use tabs.") && read.contains("And a test."), "{read}");
    drop(w2);
    lab.stop().await;
}

/// The Chief too, at its standing terminal: what comes in the middle of a long turn is told at its
/// next tool call. A turn that read nothing yet reads it there; another is brought it as it ends.
#[tokio::test]
async fn the_chief_at_work_is_told_that_a_new_message_waits() {
    let mut lab = Lab::start(&[("chief", MemberRole::Chief, None, "cli-standin")]).await;
    let grant = lab.grant("chief");
    let chief = Some((grant.as_str(), "chief"));
    lab.pane("chief").set_state("working");
    lab.wait_member_state("chief", ProgramState::Working).await;
    let hook = async || {
        let env = [("CF4_MEMBER", grant.as_str()), ("CF4_ROLE", "chief")];
        let event = r#"{"hook_event_name":"PostToolUse","session_id":"s-1","tool_name":"exec_command"}"#;
        let (code, out, err) = lab.host.run_cf4(&["session-role", "--mid-turn"], &env, event).await;
        assert_eq!((code, err.as_str()), (0, ""));
        out
    };

    assert_eq!(hook().await, "");
    lab.cli_ok(None, &["say", "chief", "Change of plan."]).await;
    assert!(hook().await.contains("1 new message waits for you."));
    assert_eq!(hook().await, "");
    let read = lab.cli_ok(chief, &["inbox"]).await;
    assert!(read.contains("Change of plan."), "{read}");

    lab.cli_ok(None, &["say", "chief", "And a test."]).await;
    assert!(hook().await.contains("1 new message waits for you."));
    let again = lab.cli_ok(chief, &["inbox"]).await;
    assert!(again.contains("1 more waits for you: end your turn") && !again.contains("And a test."), "{again}");
    lab.pane("chief").set_state("idle");
    lab.pane_mut("chief").wait_typed("the message", "\r").await;
    let read = lab.cli_ok(chief, &["inbox"]).await;
    assert!(read.contains("And a test."), "{read}");
    lab.stop().await;
}
