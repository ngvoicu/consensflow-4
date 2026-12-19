#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `[BCU-09]`, `eval-bcu-05`: a team member's `desktop` tool call, from the built `cf4 mcp member`
//! inside the member's own terminal, reaches a real `HostServer`'s desktop dispatch.
//!
//! The host keeps the client name `cf4 mcp member` for the member's bound board connection: every
//! frame after such a hello goes to that bound line, which takes no desktop call. So the desktop
//! call goes on an unbound connection of its own, under another name, as `cf4 desktop` sends its
//! own. What is made up is the harness alone: a shell in the terminal that, when told, reports a
//! turn under way, runs `cf4 mcp member` as its launch says (with Computer Use added: see
//! [`StandIn`]), or speaks raw frames to the host.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use cf_harness::{DeliveryDoor, Flag, Harness, HarnessMeta, LaunchFile, LaunchSpec, MemberLaunch, Named, StatusSource};
use cf_host::server::WireFrame;
use cf_host::session::{HelloOptions, HostSession};
use cf_host::HostClient;
use cf_proto::{BoardCall, CapabilityMode, HostRequest, HostResponse, MemberRole, Tier, PROTOCOL_VERSION};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout, Instant};

#[path = "common/mini_host.rs"]
mod mini_host;
use mini_host::{board_call, sh_meta, start_project, MiniHost};

const LIMIT: Duration = Duration::from_secs(30);

/// The name the host keeps for a member's bound board connection.
const BOUND_CLIENT: &str = "cf4 mcp member";
/// The name `cf4 mcp member` gives a desktop call's own connection.
const DESKTOP_CLIENT: &str = "cf4-desktop-mcp";

/// The terminal: `working` reports a turn under way; `mcp <n>` runs `mcp.sh` (the launch's MCP
/// server) on `in.<n>`; `raw <n>` sends each line of `in.<n>` to the host and keeps its one answer.
/// Each run's output shows as `out.<n>` once it is complete.
const STANDIN: &str = r#"dir=$1
printf '\033]7501;state=idle\007'
mkfifo "$dir/cmd.fifo"
exec 4<>"$dir/cmd.fifo"
: > "$dir/ready"
while read -r what tag <&4; do
  case $what in
    working) printf '\033]7501;state=working:app=standin\007' ;;
    mcp)
      sh "$dir/mcp.sh" <"$dir/in.$tag" >"$dir/out.$tag.tmp" 2>"$dir/err.$tag"
      mv "$dir/out.$tag.tmp" "$dir/out.$tag" ;;
    raw)
      perl -MIO::Socket::UNIX -e '
        my $host = IO::Socket::UNIX->new(Peer => $ENV{CF4_SOCKET}) or die "no host: $!";
        open my $in, "<", $ARGV[0] or die; open my $out, ">", $ARGV[1] or die;
        while (my $line = <$in>) { print $host $line; my $answer = <$host>; last unless defined $answer; print $out $answer; }
      ' "$dir/in.$tag" "$dir/out.$tag.tmp" 2>"$dir/err.$tag"
      mv "$dir/out.$tag.tmp" "$dir/out.$tag" ;;
  esac
done
"#;

/// A member's terminal as it was launched: its name, where it runs, and its pass.
struct Launched {
    terminal: String,
    dir: PathBuf,
    grant: String,
}

/// The harness: [`STANDIN`] in each terminal, with the launch's MCP server written beside it as
/// `mcp.sh`, Computer Use added.
struct StandIn {
    launched: mpsc::UnboundedSender<Launched>,
}

impl Harness for StandIn {
    fn id(&self) -> &'static str {
        "standin"
    }

    fn meta(&self) -> HarnessMeta {
        sh_meta("standin", true)
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn board_link(&self) -> bool {
        true
    }

    fn launch(&self, launch: &MemberLaunch<'_>) -> LaunchSpec {
        let dir = launch.launch_dir.to_path_buf();
        let mcp = launch.mcp.expect("a board-linked launch has its MCP server");
        let grant =
            launch.agent_env.iter().find(|(k, _)| k == "CF4_MEMBER").map(|(_, v)| v.clone()).unwrap_or_default();
        // No desktop engine is installed for a test host, so it never launches a terminal with
        // Computer Use: the variable lets `cf4 mcp member` offer and send its desktop call, and
        // the host still decides.
        let computer_use = ("CF4_COMPUTER_USE".to_owned(), "consensflow".to_owned());
        let mut mcp_script: Vec<String> =
            mcp.env.iter().chain([&computer_use]).map(|(k, v)| format!("export {k}={}", quoted(v))).collect();
        let args: Vec<String> = mcp.args.iter().map(|arg| quoted(arg)).collect();
        mcp_script.push(format!("exec {} {}", quoted(&mcp.command), args.join(" ")));
        let script = dir.join("standin.sh");
        let terminal = dir.file_name().unwrap().to_string_lossy().into_owned();
        let _ = self.launched.send(Launched { terminal, dir: dir.clone(), grant });
        LaunchSpec {
            program: "sh".to_owned(),
            args: vec![script.to_string_lossy().into_owned(), dir.to_string_lossy().into_owned()],
            env: launch.agent_env.to_vec(),
            files: vec![
                LaunchFile { path: script, contents: STANDIN.to_owned() },
                LaunchFile { path: dir.join("mcp.sh"), contents: mcp_script.join("\n") + "\n" },
            ],
            door: DeliveryDoor::TypedLine { enter_after_ms: 40 },
            status: StatusSource { settle_ms: 50, first_turn_within_ms: 0, passive_permission_block: None },
            briefed: true,
            conversation: Named::NotKept,
        }
    }
}

fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// A launched terminal, ready to be told what to run.
struct Terminal {
    launched: Launched,
    runs: usize,
}

impl Terminal {
    async fn next(launches: &mut mpsc::UnboundedReceiver<Launched>, wanted: &str) -> Self {
        let deadline = Instant::now() + LIMIT;
        loop {
            let launched = timeout(deadline.saturating_duration_since(Instant::now()), launches.recv())
                .await
                .unwrap_or_else(|_| panic!("no launch of {wanted}"))
                .unwrap_or_else(|| panic!("launches ended before {wanted}"));
            if launched.terminal == wanted {
                let ready = launched.dir.join("ready");
                appears(&ready).await;
                return Self { launched, runs: 0 };
            }
        }
    }

    async fn tell(&self, command: String) {
        let fifo = self.launched.dir.join("cmd.fifo");
        tokio::task::spawn_blocking(move || {
            let mut fifo = std::fs::OpenOptions::new().write(true).open(fifo).unwrap();
            fifo.write_all(format!("{command}\n").as_bytes()).unwrap();
        })
        .await
        .unwrap();
    }

    /// Runs `how` (`mcp` or `raw`) in the terminal on `lines`, and comes back with what it wrote.
    async fn run(&mut self, how: &str, lines: &[String]) -> Vec<Value> {
        self.runs += 1;
        let n = self.runs;
        std::fs::write(
            self.launched.dir.join(format!("in.{n}")),
            lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
        )
        .unwrap();
        self.tell(format!("{how} {n}")).await;
        let out = self.launched.dir.join(format!("out.{n}"));
        appears(&out).await;
        let err = std::fs::read_to_string(self.launched.dir.join(format!("err.{n}"))).unwrap_or_default();
        let written = std::fs::read_to_string(&out).unwrap();
        written
            .lines()
            .map(|line| {
                serde_json::from_str(line).unwrap_or_else(|e| panic!("{how} wrote {line:?} ({e}); stderr: {err}"))
            })
            .collect()
    }
}

async fn appears(path: &Path) {
    let deadline = Instant::now() + LIMIT;
    while !path.exists() {
        assert!(Instant::now() < deadline, "{} did not appear", path.display());
        sleep(Duration::from_millis(20)).await;
    }
}

/// Waits until the host's desktop dispatch has the terminal whose pass is `grant` in a turn, as
/// it checks before anything else: asked on a desktop connection from outside that terminal, it
/// then refuses only for that. Comes back with that refusal's code and words.
async fn in_turn(socket: &Path, grant: &str) -> (String, String) {
    let (outside, _) = HostSession::connect_local(socket, HelloOptions::local(DESKTOP_CLIENT)).await.unwrap();
    let deadline = Instant::now() + LIMIT;
    loop {
        let res = outside.request(desktop_status(grant)).await.unwrap();
        let (code, message) = refusal(&res);
        if !message.contains("not in an active turn") {
            outside.close();
            return (code.to_owned(), message.to_owned());
        }
        assert!(Instant::now() < deadline, "the terminal never began a turn: {message}");
        sleep(Duration::from_millis(20)).await;
    }
}

fn frame(id: u64, req: HostRequest) -> String {
    serde_json::to_string(&WireFrame::Request { id, req }).unwrap()
}

fn hello(client_name: &str) -> HostRequest {
    HostRequest::Hello {
        protocol_version: PROTOCOL_VERSION,
        client_name: client_name.to_owned(),
        min_protocol: None,
        max_protocol: None,
        client_version: None,
        session_mode: Some(cf_proto::SessionMode::Local),
        subscribe_events: None,
    }
}

fn desktop_status(grant: &str) -> HostRequest {
    HostRequest::Board {
        member: Some(grant.to_owned()),
        project: None,
        call: BoardCall::DesktopStatus,
        session: None,
        op_id: None,
    }
}

fn answer(written: &Value) -> HostResponse {
    let frame: WireFrame = serde_json::from_value(written.clone()).unwrap();
    let WireFrame::Response { res, .. } = frame else { panic!("not an answer: {written}") };
    res
}

fn refusal(res: &HostResponse) -> (&str, &str) {
    match res {
        HostResponse::Error { code, message } => (code, message),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// The MCP answer with `id`, from what `cf4 mcp member` wrote.
fn by_id(answers: &[Value], id: i64) -> &Value {
    answers.iter().find(|a| a["id"] == json!(id)).unwrap_or_else(|| panic!("no answer {id}: {answers:?}"))
}

fn mcp_lines(calls: &[Value]) -> Vec<String> {
    let opening = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    ];
    opening.iter().chain(calls).map(Value::to_string).collect()
}

fn tool(id: i64, name: &str, arguments: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}})
}

/// `eval-bcu-05`: a member's `desktop {op: "status"}` from the built `cf4 mcp member`, in a turn,
/// reaches the real host's desktop dispatch, as its `cf4 desktop` would; its board calls still go
/// on its bound connection. The reserved name never reaches desktop dispatch: a bound, Ready
/// member line refuses a desktop call, and a connection greeted with that name and not bound takes
/// nothing but its bind.
#[tokio::test]
async fn member_mcp_desktop_call_reaches_real_host_desktop_dispatch() {
    // A short socket path: macOS caps a Unix socket's path at 104 bytes.
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let (launched, mut launches) = mpsc::unbounded_channel();
    let host = MiniHost::start_with_lines(tmp, vec![Arc::new(StandIn { launched }) as Arc<dyn Harness>]).await;
    let (person, _) = HostClient::connect(&host.socket, "person").await.unwrap();
    let set = person
        .request(HostRequest::HostCapabilitiesSet {
            browser_use: None,
            computer_use: Some(CapabilityMode::ConsensFlow),
        })
        .await
        .unwrap();
    assert!(matches!(set, HostResponse::HostCapabilities { .. }), "{set:?}");

    let slug = start_project(
        &person,
        &host.project_dir,
        "desktop-ipc",
        &[("chief", MemberRole::Chief, None, "standin"), ("w1", MemberRole::Worker, Some(Tier::Standard), "standin")],
    )
    .await;
    let mut chief = Terminal::next(&mut launches, "chief").await;
    let task = BoardCall::TaskNew {
        title: "look".into(),
        brief: "a task for a terminal of its own".into(),
        assignee: None,
        role: Some(MemberRole::Worker),
        tier: Some(Tier::Standard),
        after: None,
        needs: None,
        for_feature: None,
        checks: None,
        blind: false,
    };
    let given = board_call(&person, Some(&chief.launched.grant), Some(&slug), task).await;
    assert!(matches!(given, HostResponse::Board { .. }), "{given:?}");
    let mut worker = Terminal::next(&mut launches, "w1.T-1").await;

    // 1. `cf4 mcp member` in the Chief's terminal, in a turn: its desktop call reaches the host's
    //    desktop dispatch, which finds it inside the Chief's terminal, in its turn, with its pass,
    //    and refuses it only because the terminal was not launched with Computer Use. Its board
    //    call still goes on its bound line.
    chief.tell("working".to_owned()).await;
    let (code, message) = in_turn(&host.socket, &chief.launched.grant).await;
    // From outside the Chief's terminal, the desktop name reaches desktop dispatch, which finds
    // the caller outside that terminal.
    assert_eq!(code, "not-allowed", "{message}");
    assert!(message.contains("is not inside @chief's live terminal pane"), "{message}");
    let screenshot = json!({"op": "screenshot", "windowHandle": "win-1"});
    let answers = chief
        .run(
            "mcp",
            &mcp_lines(&[
                tool(3, "desktop", json!({"op": "status"})),
                tool(4, "inbox_read", json!({})),
                tool(5, "desktop", screenshot),
            ]),
        )
        .await;
    let names: Vec<&str> =
        by_id(&answers, 2)["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"desktop"), "{names:?}");
    let status = &by_id(&answers, 3)["result"];
    assert_ne!(status["_meta"]["errorCode"], "LINK_NOT_READY", "{status}");
    let said = status["content"][0]["text"].as_str().unwrap_or_default();
    assert!(said.contains("ConsensFlow Computer Use is not enabled for this terminal session"), "{status}");
    let inbox = &by_id(&answers, 4)["result"];
    assert_ne!(inbox["isError"], json!(true), "the bound line's call was refused: {inbox}");
    // `T-1929` §4.1: an extended action goes too, its own connection having heard the host
    // advertise `computer-use-v2`: it is the host that refuses it, for the same reason.
    let extended = &by_id(&answers, 5)["result"];
    assert_ne!(extended["_meta"]["errorCode"], "HOST_UNSUPPORTED", "{extended}");
    let said = extended["content"][0]["text"].as_str().unwrap_or_default();
    assert!(said.contains("ConsensFlow Computer Use is not enabled for this terminal session"), "{extended}");

    // 2. Raw frames from inside the worker's terminal: once bound and Ready under the reserved
    //    name, its line refuses a desktop call; under the desktop name, unbound, the same call is
    //    answered by desktop dispatch (the worker is not in a turn, so it refuses it for that).
    let grant = worker.launched.grant.clone();
    let bound = worker
        .run(
            "raw",
            &[
                frame(1, hello(BOUND_CLIENT)),
                frame(
                    2,
                    HostRequest::MemberMcpBind {
                        member: Some(grant.clone()),
                        role: Some(MemberRole::Worker),
                        prior: None,
                    },
                ),
                frame(3, HostRequest::MemberMcpReady),
                frame(4, desktop_status(&grant)),
            ],
        )
        .await;
    assert!(matches!(answer(&bound[1]), HostResponse::MemberMcpBound { .. }), "{bound:?}");
    assert_eq!(answer(&bound[2]), HostResponse::Ok, "{bound:?}");
    let on_bound = answer(&bound[3]);
    let (code, message) = refusal(&on_bound);
    assert_eq!(code, "not-allowed", "{message}");
    assert!(message.contains("isolated from the member MCP connection"), "{message}");

    let unbound = worker.run("raw", &[frame(1, hello(DESKTOP_CLIENT)), frame(2, desktop_status(&grant))]).await;
    assert!(matches!(answer(&unbound[0]), HostResponse::Hello { .. }), "{unbound:?}");
    let on_unbound = answer(&unbound[1]);
    let (code, message) = refusal(&on_unbound);
    assert!(message.contains("not in an active turn: desktop call refused"), "{code}: {message}");

    // 3. From outside any terminal, with the Chief's pass (its turn under way): the reserved name,
    //    unbound, is refused before any dispatch.
    let (reserved, _) = HostSession::connect_local(&host.socket, HelloOptions::local(BOUND_CLIENT)).await.unwrap();
    let res = reserved.request(desktop_status(&chief.launched.grant)).await.unwrap();
    assert_eq!(refusal(&res).0, "link-not-ready", "{res:?}");
    reserved.close();

    host.stop().await;
}
