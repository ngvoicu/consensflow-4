#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! A team member's own board connection, end to end (`board-connection` BC-14): a real
//! `HostServer`, and under each of its terminals the built `cf4 mcp member`, kept running and
//! spoken to over its standard input and output as a harness does. It talks to the host's own
//! socket, with nothing in between, so the host proves the peer by its real process.
//!
//! What is made up is the harness alone: a shell script in the terminal ([`STANDIN`]) that
//! reports its state (OSC 7501), hands on each byte typed into it, and starts a board server
//! when the test says so. No identity, grant, link state, clock or result is put in, and the
//! ledger is only read.
//!
//! **The connection.** Each child reaches the socket by a name of its own ([`Child::cut_off`]).
//! With that name taken away it cannot connect again, so a call that is answered went on the
//! connection it had. One child's connection is ended by shutting the host's own end of it
//! ([`Scene::cut_line`]): the host then finds a client gone, as it finds any other, and the
//! child a line that ended.
//!
//! **What was typed.** Each byte is accounted for: a test takes what it expects
//! ([`Pane::told`]), and [`Pane::quiet`] fails for anything else typed until then. It puts a
//! mark of its own in among them, by the same way the board's go in, and reads up to that.
//!
//! **What was not done.** Nothing here sleeps or looks again and again. That the board held back
//! is said only past an event that shows its time had come: another worker, most often on a
//! harness with no board link ([`Control`]), that came to the same point later and for which the
//! board did it, or the host's own notice. Each wait is bounded ([`LIMIT`]); no time is put in. The exact
//! milliseconds belong to the host's own tests of the same cases (`*_ms` and others in
//! `cf-host`'s `board/tests/delivery.rs`), and so do the three minutes after which a connection
//! that was never proven is given up on, a lost connection's wake, and BC-A30's variants L and E.
//!
//! That a call made again carries the same `op_id`, and the new connection the older one's link,
//! is not seen here: `cf4`'s own tests of a member line read the frames
//! (`a_member_line_made_anew_is_bound_with_its_prior_and_ready_before_the_call_goes_again`).
//! Nor is BC-A09's refusal during a sibling's turn, which needs a worker with two open tasks. The
//! board gives a worker its next task only once it holds none, so it stays with the host's own
//! test of it (`inbox_on_member_line_requires_bound_grant`).

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead as _, BufReader, Read, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use cf_engine::text::POINTER_MCP;
use cf_engine::Hold;
use cf_harness::{DeliveryDoor, Harness, HarnessMeta, LaunchFile, LaunchSpec, McpServer, MemberLaunch, StatusSource};
use cf_host::server::WireFrame;
use cf_host::HostClient;
use cf_ledger::{Ledger, Member, Message, Party, Task};
use cf_process::{Finished, Program};
use cf_proto::{
    BoardCall, BoardLinkAction, BoardLinkState, BoardReply, BoardView, HostEvent, HostRequest, HostResponse,
    MemberRole, MessageKind, ProgramState, TaskState, TerminalView, Tier, MAX_FRAME_BYTES, PROTOCOL_VERSION,
};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc};
use tokio::time::timeout;

#[path = "common/codex.rs"]
mod codex;
#[path = "common/mini_host.rs"]
mod mini_host;
use mini_host::{board_call, sh_meta, MiniHost};

/// How long any one thing waited for may take. It bounds a failure; nothing is timed by it.
const LIMIT: Duration = Duration::from_secs(60);

/// How long the host leaves a lost connection before its notice.
const LOST_SETTLES: Duration = Duration::from_secs(2);

/// What a lost reply adds to a call that may have changed the board.
const NOT_KNOWN: &str = "Whether the call was done is not known";

/// The whole answer to a call larger than the host takes.
const TOO_LARGE: &str = "[HOST_PROTOCOL] the request is larger than the host takes, so it did not take this attempt.";

/// A terminal's report that it has the focus: handed on to the harness in its place among what is
/// typed, and by the board taken for nobody's typing ([`cf_engine::is_report`]).
const MARK: &[u8] = b"\x1b[I";

/// The harness in the terminal. `$1` is the folder of its pipes: each line of `ctl` is one thing
/// to do, each line of `ev` one thing that happened, and `keys` is each byte typed, as it comes.
/// It ends once `ctl` is closed, and with it its terminal, so it never outlives the test that
/// drives it.
const STANDIN: &str = r#"io=$1
stty raw -echo
exec 3<&0 4<>"$io/ev"
cat -u <&3 3<&- 4>&- >"$io/keys" &
while read -r what which words; do
  case $what in
    state) printf '\033]7501;state=%s:app=standin%s\007' "$which" "${words:+:msg=$words}" ;;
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

/// The harness's own command for handing a line in. It says what it was given, holds `busy` for as
/// long as it runs, and ends with the code it is sent by `queue`: until then it hangs.
const QUEUE: &str = r#"printf 'queued %s|%s\n' "$2" "$3" >"$1/ev"
exec 5>"$1/busy"
read -r code <"$1/queue"
exit "$code"
"#;

/// One launch, as the host made it.
struct Launch {
    /// The launch's own name: its member, and its task.
    terminal: String,
    io: PathBuf,
    /// The board server the host gave the harness to start.
    mcp: McpServer,
}

impl Launch {
    fn given(&self, name: &str) -> Option<&str> {
        self.mcp.env.iter().find(|(n, _)| n == name).map(|(_, value)| value.as_str())
    }

    fn pass(&self) -> &str {
        self.given("CF4_MEMBER").unwrap()
    }
}

/// How a stand-in is told of its messages.
#[derive(Clone, Copy)]
enum Door {
    /// Typed, and entered this many milliseconds later.
    Typed(u64),
    /// Handed in by a command of its own ([`QUEUE`]), once its session is known.
    Queue,
}

/// Entered at once, for a test that is not about the time between; and late enough for one that
/// is to do something in between.
const SOON: Door = Door::Typed(50);
const LATE: Door = Door::Typed(1_000);

/// How long a stand-in stays at its prompt, in milliseconds, before the board takes it to be at
/// rest: next to no time, and long enough to do something in before it is told of what waits.
const AT_ONCE: u64 = 50;
const A_WHILE: u64 = 10_000;

/// A stand-in harness. With `link` its terminals' board links are verified, as no real one's are
/// yet.
struct StandIn {
    id: &'static str,
    link: bool,
    door: Door,
    settle_ms: u64,
    scratch: PathBuf,
    launches: Arc<AtomicUsize>,
    launched: mpsc::UnboundedSender<Launch>,
}

impl Harness for StandIn {
    fn id(&self) -> &'static str {
        self.id
    }

    fn meta(&self) -> HarnessMeta {
        sh_meta(self.id(), true)
    }

    fn flags(&self) -> &'static [cf_harness::Flag] {
        &[]
    }

    fn board_link(&self) -> bool {
        self.link
    }

    fn launch(&self, launch: &MemberLaunch<'_>) -> LaunchSpec {
        // Not in the launch's own folder: the host makes that one anew after this.
        let io = self.scratch.join(format!("io{}", self.launches.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&io).unwrap();
        pipes(&io, &["ctl", "ev", "keys", "busy", "queue"]);
        let words = |path: &Path| path.to_string_lossy().into_owned();
        let [script, queue] = ["standin.sh", "queue.sh"].map(|name| launch.launch_dir.join(name));
        let terminal = launch.launch_dir.file_name().unwrap().to_string_lossy().into_owned();
        let _ = self.launched.send(Launch { terminal, io: io.clone(), mcp: launch.mcp.unwrap().clone() });
        LaunchSpec {
            program: "sh".to_owned(),
            args: vec![words(&script), words(&io)],
            env: launch.agent_env.to_vec(),
            door: match self.door {
                Door::Typed(enter_after_ms) => DeliveryDoor::TypedLine { enter_after_ms },
                Door::Queue => DeliveryDoor::Command {
                    program: "sh".to_owned(),
                    args: vec![words(&queue), words(&io), "{session}".to_owned(), "{line}".to_owned()],
                    enter_after_ms: 50,
                    taken_within_ms: 60_000,
                },
            },
            files: vec![
                LaunchFile { path: script, contents: STANDIN.to_owned() },
                LaunchFile { path: queue, contents: QUEUE.to_owned() },
            ],
            status: StatusSource { settle_ms: self.settle_ms, first_turn_within_ms: 0, passive_permission_block: None },
            briefed: true,
            conversation: cf_harness::Named::NotKept,
        }
    }
}

fn pipes(folder: &Path, names: &[&str]) {
    let made = Program::new("mkfifo").args(names.iter().map(|name| folder.join(name))).output().unwrap();
    assert!(made.success(), "{made:?}");
}

/// Writes each line sent to it into a pipe, opened on a thread of its own: opening one waits for
/// its reader. The pipe closes as the sender is dropped.
fn into_pipe(pipe: PathBuf) -> std::sync::mpsc::Sender<String> {
    let (tell, lines) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut pipe = File::create(pipe).unwrap();
        while let Ok(line) = lines.recv() {
            if writeln!(pipe, "{line}").is_err() {
                return;
            }
        }
    });
    tell
}

/// Each line of `from`, until it ends.
fn forward(from: impl Read, to: &mpsc::UnboundedSender<String>) {
    for line in BufReader::new(from).lines() {
        let Ok(line) = line else { return };
        if to.send(line).is_err() {
            return;
        }
    }
}

/// Each line that comes out of a pipe, then none once every process that holds it is gone.
fn out_of_pipe(pipe: PathBuf) -> mpsc::UnboundedReceiver<String> {
    let (tell, lines) = mpsc::unbounded_channel();
    std::thread::spawn(move || forward(File::open(pipe).unwrap(), &tell));
    lines
}

/// Each byte that comes out of a pipe, as it comes.
fn bytes_of_pipe(pipe: PathBuf) -> mpsc::UnboundedReceiver<u8> {
    let (tell, bytes) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let mut pipe = File::open(pipe).unwrap();
        let mut some = [0; 256];
        while let Ok(n @ 1..) = pipe.read(&mut some) {
            if some[..n].iter().any(|byte| tell.send(*byte).is_err()) {
                return;
            }
        }
    });
    bytes
}

/// What comes next of `what`, or a failure once [`LIMIT`] is over.
async fn within<T>(what: &str, next: impl std::future::Future<Output = T>) -> T {
    timeout(LIMIT, next).await.unwrap_or_else(|_| panic!("waited too long for {what}"))
}

/// What a child is given for one variable, in place of what the host handed its terminal.
#[derive(Debug, Clone, Copy)]
enum Given<'a> {
    Nothing,
    Word(&'a str),
    /// A byte that is no Unicode text.
    NoText,
}

fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// Writes a script in `launch`'s folder, for its harness to start by `number`: `streams`, then
/// what the launch hands a board server, with `alias` for its socket, but for `given`; then `cf4`.
fn scripted(
    launch: &Launch,
    number: usize,
    streams: &str,
    alias: &Path,
    given: &[(&str, Given<'_>)],
    args: &[String],
) -> PathBuf {
    let script = launch.io.join(format!("child.{number}"));
    let mut lines = vec![format!("exec {streams}")];
    lines.extend(launch.mcp.env.iter().map(|(name, value)| format!("export {name}={}", quoted(value))));
    lines.push(format!("export CF4_SOCKET={}", quoted(&alias.to_string_lossy())));
    lines.extend(given.iter().map(|(name, value)| match value {
        Given::Nothing => format!("unset {name}"),
        Given::Word(word) => format!("export {name}={}", quoted(word)),
        Given::NoText => format!("export {name}=\"$(printf '\\377')\""),
    }));
    lines.push(format!("exec {} {}", quoted(&launch.mcp.command), args.join(" ")));
    std::fs::write(&script, lines.join("\n") + "\n").unwrap();
    script
}

/// A tool call's answer.
#[derive(Debug)]
struct Answer {
    error: bool,
    code: String,
    host_code: String,
    text: String,
}

impl Answer {
    #[track_caller]
    fn done(self) -> String {
        assert!(!self.error, "{self:?}");
        self.text
    }

    /// Refused as `code`, with no code of the host's own.
    #[track_caller]
    fn failed(self, code: &str) -> String {
        assert_eq!((self.error, self.code.as_str(), self.host_code.as_str()), (true, code, ""), "{self:?}");
        self.text
    }

    /// The board's own refusal, as `host_code`.
    #[track_caller]
    fn refused(self, host_code: &str) {
        let got = (self.error, self.code.as_str(), self.host_code.as_str());
        assert_eq!(got, (true, "BOARD_REFUSED", host_code), "{self:?}");
    }
}

/// One running `cf4 mcp member`, as its harness has it.
struct Child {
    number: usize,
    say: std::sync::mpsc::Sender<String>,
    hear: mpsc::UnboundedReceiver<String>,
    asked: i64,
    /// How often it was asked for its inbox, whatever came of it.
    reads: usize,
    /// Its process, where a terminal's harness started it.
    pid: Option<u32>,
    /// Its own name for the host's socket.
    alias: PathBuf,
    errors: PathBuf,
}

impl Child {
    /// Writes its script in `launch`'s folder, and opens its pipes: it is started by whoever
    /// runs the script. `alias` is its `CF4_SOCKET`, and the launch gives the rest, but for
    /// `given`.
    fn prepared(launch: &Launch, number: usize, alias: PathBuf, given: &[(&str, Given<'_>)]) -> (Self, PathBuf) {
        let [input, output, errors] = ["in", "out", "err"].map(|name| launch.io.join(format!("{name}.{number}")));
        pipes(&launch.io, &[&format!("in.{number}"), &format!("out.{number}")]);
        let [i, o, e] = [&input, &output, &errors].map(|path| quoted(&path.to_string_lossy()));
        let script = scripted(launch, number, &format!("<{i} >{o} 2>{e}"), &alias, given, &launch.mcp.args);
        let (say, hear) = (into_pipe(input), out_of_pipe(output));
        (Self { number, say, hear, asked: 0, reads: 0, pid: None, alias, errors }, script)
    }

    fn notify(&self, method: &str) {
        self.say.send(json!({ "jsonrpc": "2.0", "method": method }).to_string()).unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.asked += 1;
        let id = self.asked;
        self.say.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()).unwrap();
        let line = within(method, self.hear.recv()).await.expect("the board server ended");
        let mut answer: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["id"], id, "{answer}");
        assert!(answer.get("error").is_none(), "{answer}");
        answer["result"].take()
    }

    /// Comes back once everything it was sent before this is done with: it takes one line at a
    /// time, and a step of its connection with the line that asks for it.
    async fn settled(&mut self) {
        self.request("ping", json!({})).await;
    }

    /// Its client's first request, which has it bind.
    async fn initialize(&mut self) {
        let params = json!({
            "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "standin", "version": "1" },
        });
        self.request("initialize", params).await;
        self.settled().await;
    }

    /// Its client ready, which has it say that it is Ready.
    async fn initialized(&mut self) {
        self.notify("notifications/initialized");
        self.settled().await;
    }

    async fn call(&mut self, tool: &str, arguments: Value) -> Answer {
        self.reads += usize::from(tool == "inbox_read");
        let result = self.request("tools/call", json!({ "name": tool, "arguments": arguments })).await;
        let word = |key: &str| result["_meta"][key].as_str().unwrap_or_default().to_owned();
        Answer {
            error: result["isError"].as_bool().unwrap(),
            code: word("errorCode"),
            host_code: word("hostCode"),
            text: result["content"][0]["text"].as_str().unwrap().to_owned(),
        }
    }

    async fn read(&mut self) -> Answer {
        self.call("inbox_read", json!({})).await
    }

    async fn ask(&mut self) -> Answer {
        self.call("ask", json!({ "question": "Which colour?" })).await
    }

    /// A call that changes nothing, and is nobody's receipt.
    async fn looks(&mut self) -> String {
        self.call("role_read", json!({})).await.done()
    }

    /// Takes its name for the socket away: it cannot connect again. The connection it has, the
    /// host and everybody else are left as they were.
    fn cut_off(&self) {
        std::fs::remove_file(&self.alias).unwrap();
    }

    fn let_back(&self, host: &Path) {
        std::os::unix::fs::symlink(host, &self.alias).unwrap();
    }

    /// Its client gone: its input closed, its output read to its end, and nothing said on its
    /// error stream.
    async fn leave(self) {
        drop(self.say);
        let mut hear = self.hear;
        assert_eq!(within("its output to end", hear.recv()).await, None);
        assert_eq!(std::fs::read_to_string(&self.errors).unwrap(), "");
    }
}

/// One terminal of the host's, with the stand-in in it.
struct Pane {
    launch: Launch,
    ctl: std::sync::mpsc::Sender<String>,
    ev: mpsc::UnboundedReceiver<String>,
    /// What happened that nobody has asked for yet.
    kept: VecDeque<String>,
    keys: mpsc::UnboundedReceiver<u8>,
    /// How often the board's line was typed into it and entered.
    pointers: usize,
}

impl Pane {
    fn over(launch: Launch) -> Self {
        let (ctl, ev) = (into_pipe(launch.io.join("ctl")), out_of_pipe(launch.io.join("ev")));
        let keys = bytes_of_pipe(launch.io.join("keys"));
        Self { launch, ctl, ev, kept: VecDeque::new(), keys, pointers: 0 }
    }

    /// The rest of the next line that begins with `first`.
    async fn event(&mut self, first: &str) -> String {
        if let Some(at) = self.kept.iter().position(|line| line.starts_with(first)) {
            return self.kept.remove(at).unwrap().split_off(first.len());
        }
        loop {
            let line = within(first, self.ev.recv()).await.expect("the terminal ended");
            if let Some(rest) = line.strip_prefix(first) {
                return rest.to_owned();
            }
            self.kept.push_back(line);
        }
    }

    /// The next bytes typed into it are these.
    async fn typed(&mut self, expected: &[u8]) {
        let mut typed = Vec::new();
        while typed.len() < expected.len() {
            let byte = within("what is typed", self.keys.recv()).await.expect("the terminal ended");
            typed.push(byte);
            let so_far = String::from_utf8_lossy(&typed);
            assert!(expected.starts_with(&typed), "{}: typed {so_far:?}", self.launch.terminal);
        }
    }

    /// The board's line, not entered yet.
    async fn line(&mut self) {
        self.typed(POINTER_MCP.as_bytes()).await;
    }

    async fn entered(&mut self) {
        self.typed(b"\r").await;
        self.pointers += 1;
    }

    /// The board's line, and the Enter after it.
    async fn told(&mut self) {
        self.line().await;
        self.entered().await;
    }

    /// Nothing was typed into it until now but what was asked for.
    async fn quiet(&mut self, scene: &Scene) {
        assert!(scene.types(self, MARK).await, "{} is gone", self.launch.terminal);
        self.typed(MARK).await;
    }

    /// As above, of a terminal that the board may be ending: then, nothing until its end.
    async fn quiet_or_gone(&mut self, scene: &Scene) {
        scene.types(self, MARK).await;
        let mut typed = Vec::new();
        while typed != MARK {
            let Some(byte) = within("what is typed", self.keys.recv()).await else { break };
            typed.push(byte);
            assert!(MARK.starts_with(&typed), "{}: typed {typed:?}", self.launch.terminal);
        }
    }

    fn report(&self, state: &str) {
        self.ctl.send(format!("state {state}")).unwrap();
    }

    /// Its harness at its prompt, and the board knows it: from now on it may be told.
    async fn idles(&mut self, scene: &mut Scene) {
        self.report("idle");
        let idle = |board: &BoardView| {
            let shown = terminal_of(board, &self.launch.terminal);
            shown.is_some_and(|shown| {
                let reported = shown.status.as_ref().is_some_and(|status| status.state == ProgramState::Idle);
                reported && !shown.held.as_ref().is_some_and(|why| why.contains(Hold::Starting.reason()))
            })
        };
        scene.until_shown("it to be idle", idle).await;
    }

    /// Its harness's own command was run once, for `session` and with the board's line. It ends
    /// with `code`, or with none hangs until the host is done with it.
    async fn handed_in(&mut self, session: &str, code: Option<&str>) {
        assert_eq!(self.event("queued ").await, format!("{session}|{POINTER_MCP}"));
        let mut busy = out_of_pipe(self.launch.io.join("busy"));
        let queue = into_pipe(self.launch.io.join("queue"));
        if let Some(code) = code {
            queue.send(code.to_owned()).unwrap();
        }
        assert_eq!(within("its command to end", busy.recv()).await, None);
    }

    /// A board server started under this terminal, its client not heard yet.
    async fn child(&mut self, scene: &mut Scene, given: &[(&str, Given<'_>)]) -> Child {
        let (number, alias) = scene.alias();
        let (mut child, _) = Child::prepared(&self.launch, number, alias, given);
        self.ctl.send(format!("child {number}")).unwrap();
        let pid = self.event(&format!("child {number} ")).await.parse().unwrap();
        assert!(cf_process::tree::known(pid).is_some(), "it does not run");
        child.pid = Some(pid);
        child
    }

    /// One whose client is ready, and so its connection too, where the host takes it.
    async fn ready_child(&mut self, scene: &mut Scene, given: &[(&str, Given<'_>)]) -> Child {
        let mut child = self.child(scene, given).await;
        child.initialize().await;
        child.initialized().await;
        child
    }

    /// A turn of the person's own in the root conversation `session`, in which nothing is asked of the
    /// board: the hook its harness runs as it takes the prompt up (`cf4 session-role --quiet`) proves
    /// the conversation (`CID-06`, `Proof::Prompt`).
    async fn turn_in(&mut self, scene: &mut Scene, member: i64, session: &str) {
        let event = codex::prompt_taken_in(&scene.host.home, &scene.host.project_dir, session);
        self.turn_of_its_own(scene, member).await;
        self.runs_on(scene, &["session-role", "--quiet"], &event).await;
        self.turn_ends(scene, member).await;
    }

    /// Runs this build's `cf4` in this terminal, under its own grant, to its end.
    async fn runs(&mut self, scene: &mut Scene, args: &[&str]) {
        self.runs_on(scene, args, "").await;
    }

    /// As above, with `input` to read.
    async fn runs_on(&mut self, scene: &mut Scene, args: &[&str], input: &str) {
        // Wait for `start_pane` to install the live slot (launch-time calls before `slot.live`
        // exists only hear the session and never prove it under CID-06). `start_pane_as` does not
        // emit `BoardChanged` on success, so check `scene.board()` directly until `running`.
        let terminal = self.launch.terminal.clone();
        within("terminal live", async {
            while !terminal_of(&scene.board().await, &terminal).is_some_and(|shown| shown.running) {
                tokio::task::yield_now().await;
            }
        })
        .await;
        let (number, alias) = scene.alias();
        let [read, said] = ["read", "said"].map(|name| self.launch.io.join(format!("{name}.{number}")));
        std::fs::write(&read, input).unwrap();
        let streams = format!("<{} >{} 2>&1", quoted(&read.to_string_lossy()), quoted(&said.to_string_lossy()));
        let args: Vec<_> = args.iter().map(|arg| quoted(arg)).collect();
        scripted(&self.launch, number, &streams, &alias, &[], &args);
        self.ctl.send(format!("child {number}")).unwrap();
        let code = self.event(&format!("ended {number} ")).await;
        assert_eq!(code, "0", "{}", std::fs::read_to_string(said).unwrap());
    }

    /// `child`'s client gone, and it with it: well, and collected by whoever started it.
    async fn end(&mut self, child: Child) {
        let number = child.number;
        child.leave().await;
        assert_eq!(self.event(&format!("ended {number} ")).await, "0");
    }

    /// A turn begins that nobody here was told to make.
    async fn turn_of_its_own(&mut self, scene: &mut Scene, member: i64) {
        self.report("working");
        scene.until("the turn to begin", |ledger| ledger.turn_under_way(member).unwrap().is_some()).await;
    }

    /// The line that tells it to read is in its prompt and entered, and its turn has begun.
    async fn turn_begins(&mut self, scene: &mut Scene, member: i64) {
        self.told().await;
        self.turn_of_its_own(scene, member).await;
    }

    async fn turn_ends(&mut self, scene: &mut Scene, member: i64) {
        self.report("done");
        scene.until("the turn to end", |ledger| ledger.turn_under_way(member).unwrap().is_none()).await;
    }

    /// As above, and its harness hands over the agent's last words, if it had any.
    async fn turn_ends_saying(&mut self, scene: &mut Scene, member: i64, words: Option<&str>) {
        self.report(&format!("done {}", words.map(|words| STANDARD.encode(words)).unwrap_or_default()));
        scene.until("the turn to end", |ledger| ledger.turn_under_way(member).unwrap().is_none()).await;
    }

    /// Everything that ran in this terminal is gone: whatever is left would hold a pipe. Its
    /// harness's own command was run for it no oftener than was asked for.
    async fn gone(mut self) {
        while let Some(line) = within("the terminal to end", self.ev.recv()).await {
            self.kept.push_back(line);
        }
        while within("its keys to end", self.keys.recv()).await.is_some() {}
        assert!(!self.kept.iter().any(|line| line.starts_with("queued ")), "{:?}", self.kept);
    }
}

/// A worker whose harness has no board link: what the board does in its terminal is what it does
/// in any. One that comes to a point after another terminal, and for which the board then acts,
/// shows that the board has looked at that other one at that point too.
struct Control {
    pane: Pane,
    member: i64,
}

impl Control {
    /// Its turn ends with nothing read, and it is told again: the board has done with a turn that
    /// ended later than any before this, and has told whoever was to be told again.
    async fn told_again(&mut self, scene: &mut Scene) {
        self.pane.turn_of_its_own(scene, self.member).await;
        self.pane.turn_ends(scene, self.member).await;
        self.pane.told().await;
    }

    /// Its line started no turn, and is entered once more.
    async fn entered_again(&mut self) {
        self.pane.typed(b"\r").await;
    }
}

/// A board server that no terminal of the host's started: the test's own child, with the
/// environment its script sets and no other.
struct Outsider {
    child: Child,
    ended: tokio::task::JoinHandle<Finished>,
}

impl Outsider {
    /// With everything that `launch` was handed.
    async fn ready(scene: &mut Scene, launch: &Launch) -> Self {
        let (number, alias) = scene.alias();
        let (mut child, script) = Child::prepared(launch, number, alias, &[]);
        let ended = tokio::task::spawn_blocking(move || {
            Program::new("env").args(["-i", "PATH=/usr/bin:/bin", "sh"]).arg(script).output().unwrap()
        });
        child.initialize().await;
        child.initialized().await;
        Self { child, ended }
    }

    async fn end(self) {
        self.child.leave().await;
        let finished = within("the outsider to end", self.ended).await.unwrap();
        assert!(finished.success(), "{finished:?}");
    }
}

/// Everything the board keeps that a connection could touch, but for the notices of its loss
/// ([`Scene::notices`]), which the host sends in its own time.
#[derive(Debug, Clone, PartialEq)]
struct Kept {
    messages: Vec<Message>,
    tasks: Vec<Task>,
    members: Vec<Member>,
    turns: Vec<Option<(u64, Option<i64>, i64)>>,
    conversations: Vec<Option<(String, String)>>,
}

/// A host with a project, the person's connection to it, and its ledger to look in.
struct Scene {
    host: MiniHost,
    scratch: PathBuf,
    person: HostClient,
    changed: broadcast::Receiver<HostEvent>,
    ledger: Ledger,
    project: i64,
    launches: mpsc::UnboundedReceiver<Launch>,
    aliases: usize,
}

impl Scene {
    async fn new() -> Self {
        let (mut scene, _chief, _pane) = Self::with_chief("plain", "chief").await;
        scene.person(&["team", "stop", "chief"]).await;
        scene
            .until_shown("chief stopped", |board| {
                board.members.iter().find(|m| m.name == "chief").is_some_and(|m| !m.running && m.stopped)
            })
            .await;
        scene
    }

    async fn with_chief(harness: &str, name: &str) -> (Self, i64, Pane) {
        let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let scratch = tmp.path().to_path_buf();
        let (launched, launches) = mpsc::unbounded_channel();
        let count = Arc::new(AtomicUsize::new(0));
        let harnesses = [
            ("linked", true, SOON, AT_ONCE),
            ("linked-late", true, LATE, AT_ONCE),
            ("linked-queue", true, Door::Queue, AT_ONCE),
            ("linked-settles", true, SOON, A_WHILE),
            ("plain", false, SOON, AT_ONCE),
            ("plain-late", false, LATE, AT_ONCE),
            ("plain-queue", false, Door::Queue, AT_ONCE),
        ]
        .map(|(id, link, door, settle_ms)| {
            let (scratch, launches, launched) = (scratch.clone(), Arc::clone(&count), launched.clone());
            Arc::new(StandIn { id, link, door, settle_ms, scratch, launches, launched }) as Arc<dyn Harness>
        });
        let host = MiniHost::start_with_lines(tmp, harnesses.to_vec()).await;
        let (person, _) = HostClient::connect(&host.socket, "person").await.unwrap();
        let changed = person.subscribe();
        let ledger = Ledger::open_beside_its_host(&host.ledger_path).unwrap();
        let mut scene = Self { host, scratch, person, changed, ledger, project: 0, launches, aliases: 0 };
        scene.person(&["project", "add", ".", "--name", "demo", "--harness", harness, "--chief-name", name]).await;
        scene.project = scene.ledger.project_by_slug("demo").unwrap().unwrap().id;
        let chief = scene.ledger.member_by_name(scene.project, name).unwrap().unwrap().id;
        let pane = scene.terminal(name, "chief").await;
        (scene, chief, pane)
    }

    /// Runs `cf4` as the person.
    async fn person(&self, args: &[&str]) {
        let (code, out, err) = self.host.run_cf4(args, &[], "").await;
        assert_eq!(code, 0, "{args:?}: {out}{err}");
    }

    /// Writes `body` to `member`, about its task.
    async fn note(&self, member: &str, task: &str, body: &str) {
        self.person(&["say", member, "--task", task, body]).await;
    }

    /// A worker with a task from the person, and the task's terminal. Nothing is reported in it
    /// yet, so nothing is typed in it.
    async fn worker(&mut self, name: &str, task: &str, brief: &str) -> (i64, Pane) {
        self.worker_on("linked", name, task, brief).await
    }

    async fn worker_on(&mut self, harness: &str, name: &str, task: &str, brief: &str) -> (i64, Pane) {
        self.worker_of(Tier::Standard, harness, name, task, brief).await
    }

    async fn worker_of(&mut self, tier: Tier, harness: &str, name: &str, task: &str, brief: &str) -> (i64, Pane) {
        let id = self.member(harness, name, MemberRole::Worker, Some(tier)).await;
        self.person(&["task", "new", "Paint it", "--brief", brief, "--to", name]).await;
        (id, self.launched(name, task).await)
    }

    async fn member(&self, harness: &str, name: &str, role: MemberRole, tier: Option<Tier>) -> i64 {
        let add = BoardCall::MemberAdd {
            session_id: None,
            name: name.to_owned(),
            role,
            tier,
            harness: harness.to_owned(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            is_consensus_coordinator: false,
            in_consensus: false,
        };
        let added = board_call(&self.person, None, Some("demo"), add).await;
        assert!(matches!(added, HostResponse::Board { .. }), "{added:?}");
        self.ledger.member_by_name(self.project, name).unwrap().unwrap().id
    }

    /// The next terminal the host starts: `name`'s, for `task`.
    async fn launched(&mut self, name: &str, task: &str) -> Pane {
        self.terminal(&format!("{name}.{task}"), "worker").await
    }

    /// The next terminal the host starts, handed the board server that this build's `cf4` is,
    /// the host's own socket and a pass of its own.
    async fn terminal(&mut self, name: &str, role: &str) -> Pane {
        let launch = within("a launch", self.launches.recv()).await.unwrap();
        assert_eq!(launch.terminal, name);
        assert_eq!(launch.mcp.command, env!("CARGO_BIN_EXE_cf4"));
        assert_eq!(launch.given("CF4_SOCKET"), self.host.socket.to_str());
        assert_eq!(launch.given("CF4_ROLE"), Some(role));
        assert!(launch.pass().starts_with("rg-"));
        Pane::over(launch)
    }

    /// A worker with no board link, started, told and its line entered: the board has gone past
    /// every terminal that was idle before this.
    async fn control(&mut self) -> Control {
        self.control_on("plain").await
    }

    async fn control_on(&mut self, harness: &str) -> Control {
        let number = self.ledger.tasks(self.project).unwrap().iter().map(|task| task.id).max().unwrap_or(0) + 1;
        let (name, task) = (format!("c{number}"), format!("T-{number}"));
        // Of a tier of its own: one takes only so many.
        let (member, mut pane) = self.worker_of(Tier::Light, harness, &name, &task, "").await;
        assert_eq!(pane.launch.mcp.args, ["mcp"]);
        pane.idles(self).await;
        pane.told().await;
        Control { pane, member }
    }

    /// The next child's number, and its own name for the host's socket.
    fn alias(&mut self) -> (usize, PathBuf) {
        self.aliases += 1;
        let alias = self.scratch.join(format!("s{}", self.aliases));
        std::os::unix::fs::symlink(&self.host.socket, &alias).unwrap();
        (self.aliases, alias)
    }

    /// Writes into `pane`'s terminal as the person's window does. Gives whether it is there.
    async fn types(&self, pane: &Pane, bytes: &[u8]) -> bool {
        let board = self.board().await;
        let Some(shown) = terminal_of(&board, &pane.launch.terminal) else { return false };
        let input = HostRequest::PaneInput { pane_id: shown.pane_id.clone(), data_base64: STANDARD.encode(bytes) };
        matches!(self.person.request(input).await.unwrap(), HostResponse::Ok)
    }

    /// Comes back once `holds` does. The host says of each change to a board once it is
    /// written, so it is looked at again then and at no other time.
    async fn until(&mut self, what: &str, holds: impl Fn(&Ledger) -> bool) {
        let comes = async {
            while !holds(&self.ledger) {
                next_change(&mut self.changed).await;
            }
        };
        within(what, comes).await;
    }

    /// As above, of the board as the host shows it.
    async fn until_shown(&mut self, what: &str, holds: impl Fn(&BoardView) -> bool) {
        let comes = async {
            while !holds(&self.board().await) {
                next_change(&mut self.changed).await;
            }
        };
        within(what, comes).await;
    }

    fn kept(&self) -> Kept {
        let tasks = self.ledger.tasks(self.project).unwrap();
        let members = self.ledger.members(self.project).unwrap();
        let mut messages = self.ledger.messages_of(self.project).unwrap();
        let is_stopped_chief_alert = |message: &cf_ledger::Message| {
            message.from == Party::Board
                && message.to == Party::Person
                && message.body.starts_with("The Chief (chief) has not read")
        };
        messages.retain(|message| !is_link_notice(message) && !is_stopped_chief_alert(message));
        Kept {
            messages,
            turns: members.iter().map(|member| self.ledger.turn_under_way(member.id).unwrap()).collect(),
            conversations: tasks
                .iter()
                .filter_map(|task| Some((task.assignee?, task.id)))
                .map(|(member, task)| self.ledger.conversation_of(member, Some(task)).unwrap())
                .collect(),
            tasks,
            members,
        }
    }

    async fn board(&self) -> BoardView {
        let shown = board_call(&self.person, None, Some("demo"), BoardCall::Show { tasks: None }).await;
        let HostResponse::Board { reply, .. } = shown else { panic!("{shown:?}") };
        let BoardReply::Board { board } = *reply else { panic!("{reply:?}") };
        board
    }

    /// The board as the host shows it to the person, its terminals' own state with it. Left out
    /// is what is the connection's own to change: how it stands, and the count of changes told.
    async fn shown(&self) -> BoardView {
        let mut board = self.board().await;
        board.change = 0;
        for member in &mut board.members {
            member.board_links = None;
        }
        board
    }

    /// Breaks the connection `child` has to the host, and nothing else: the child is asked
    /// nothing. Comes back once the host has cleaned up after it and let it go.
    async fn cut_line(&self, child: &Child) {
        let cut = self.host.lines.as_ref().unwrap().cut(child.pid.unwrap());
        assert!(within("the host to let the line go", cut).await, "it had no one line open");
    }

    /// Each terminal whose board link the board has something to say of, and how it stands.
    async fn links(&self) -> Vec<(String, BoardLinkState)> {
        self.links_to_do().await.into_iter().map(|(terminal, state, _)| (terminal, state)).collect()
    }

    /// As above, and what is to be done about it.
    async fn links_to_do(&self) -> Vec<(String, BoardLinkState, BoardLinkAction)> {
        let of = |name: &str, task: Option<String>| task.map_or(name.to_owned(), |task| format!("{name} {task}"));
        let members = self.board().await.members.into_iter();
        members
            .flat_map(|member| {
                let links = member.board_links.unwrap_or_default().into_iter();
                links.map(move |link| (of(&member.name, link.task), link.state, link.action)).collect::<Vec<_>>()
            })
            .collect()
    }

    /// The tasks whose terminals' board links the host shows as lost.
    async fn lost(&self) -> Vec<String> {
        let links = self.board().await.members.into_iter().flat_map(|member| member.board_links.unwrap_or_default());
        links.filter(|link| link.state == BoardLinkState::Lost).filter_map(|link| link.task).collect()
    }

    /// What waits for `member`, in the order it is brought.
    fn unread(&self, member: i64) -> Vec<String> {
        self.ledger.unread_for_member(member).unwrap().into_iter().map(|message| message.body).collect()
    }

    /// The same, by their numbers, each with its task's.
    fn unread_ids(&self, member: i64) -> Vec<(i64, Option<i64>)> {
        let unread = self.ledger.unread_for_member(member).unwrap();
        unread.into_iter().map(|message| (message.id, message.task_id)).collect()
    }

    /// What the board itself wrote to the Chief about `task` (`T-<n>`): its notices of the board
    /// link, and everything else (not read, silent, refused, ended).
    fn board_said(&self, task: &str) -> (Vec<String>, Vec<String>) {
        let task = task.strip_prefix("T-").unwrap().parse().unwrap();
        let chief = self.ledger.chief(self.project).unwrap().unwrap().id;
        let said = self.ledger.messages_of(self.project).unwrap().into_iter();
        let (links, others): (Vec<_>, Vec<_>) = said
            .filter(|said| (said.from, said.to, said.task_id) == (Party::Board, Party::Member(chief), Some(task)))
            .partition(is_link_notice);
        (links.into_iter().map(|said| said.body).collect(), others.into_iter().map(|said| said.body).collect())
    }

    fn notices(&self, task: &str) -> usize {
        self.board_said(task).0.len()
    }

    /// The host has told the person of `task`'s board link, `count` times in all.
    async fn until_noticed(&mut self, task: &str, count: usize) {
        let (project, id) = (self.project, task.strip_prefix("T-").unwrap().parse().ok());
        let told = |ledger: &Ledger| {
            let said = ledger.messages_of(project).unwrap();
            said.iter().filter(|said| said.task_id == id && is_link_notice(said)).count()
        };
        self.until("the notice", |ledger| told(ledger) >= count).await;
        assert_eq!(self.notices(task), count, "{task}");
    }

    /// `task` is its worker's as it was given, and open, and the board has made nothing of its
    /// connection: no reminder, nobody told, no rest and no move of it to anybody.
    async fn nobody_blamed(&self, member: i64, task: &str) {
        let id = task.strip_prefix("T-").unwrap().parse().unwrap();
        let held = self.ledger.task(id).unwrap().unwrap();
        assert!(held.assignee == Some(member) && !held.nudged && !held.told, "{held:?}");
        assert!(matches!(held.state, TaskState::Queued | TaskState::Working | TaskState::Waiting), "{held:?}");
        assert_eq!(self.board_said(task).1, Vec::<String>::new());
        assert!(self.ledger.pending_handoff_get(id).unwrap().is_none());
        let messages = self.ledger.messages_of(self.project).unwrap();
        assert!(messages
            .iter()
            .filter(|said| said.task_id == Some(id) && said.to == Party::Member(member))
            .all(|said| !said.said_unreached));
        assert!(messages.iter().filter(|said| said.task_id == Some(id)).all(|said| said.kind != MessageKind::Nudge));
        let name = self.ledger.member(member).unwrap().unwrap().name;
        let shown = self.board().await.members.into_iter().find(|shown| shown.name == name).unwrap();
        assert!(!shown.stopped && shown.switching_to.is_none(), "{shown:?}");
        match shown.availability {
            cf_proto::Availability::Available => {}
            cf_proto::Availability::Stopping { task: Some(stopping), to: None } => assert_eq!(stopping, task),
            status => panic!("a lost board link must not cause a block, rest or transfer: {status:?}"),
        }
    }

    /// The host ended, and with it everything that ran in its terminals. It started no terminal
    /// that its test did not ask for.
    async fn end(mut self, panes: impl IntoIterator<Item = Pane>) {
        assert!(self.launches.try_recv().is_err(), "a terminal was started that nobody asked for");
        self.end_as_it_is(panes).await;
    }

    /// As above, for a test that ends where the board may start a terminal again.
    async fn end_as_it_is(self, panes: impl IntoIterator<Item = Pane>) {
        self.host.stop().await;
        for pane in panes {
            pane.gone().await;
        }
    }
}

/// A terminal as `board` shows it, by its launch's name: its member, and its task.
fn terminal_of<'a>(board: &'a BoardView, terminal: &str) -> Option<&'a TerminalView> {
    let (name, task) = terminal.split_once('.').map_or((terminal, None), |(name, task)| (name, Some(task)));
    let member = board.members.iter().find(|member| member.name == name)?;
    member.terminals.iter().find(|shown| shown.task.as_deref() == task)
}

/// Waits for the host to say of a change. One that fell behind has only to look again.
async fn next_change(changed: &mut broadcast::Receiver<HostEvent>) {
    let heard = changed.recv().await;
    assert!(!matches!(heard, Err(broadcast::error::RecvError::Closed)), "the host ended");
}

/// The host's one notice of a board link that is lost, or was never proven.
fn is_link_notice(message: &Message) -> bool {
    let of_a_link = ["lost its board connection", "board tools have not connected"];
    message.from == Party::Board && of_a_link.iter().any(|words| message.body.contains(words))
}

/// BC-A11: the handshake changes nothing the board keeps or shows, and a call before its end is
/// not sent. Then the board's calls go, as this terminal's member and for its task.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bind_and_ready_change_nothing() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker("w1", "T-1", "the first words").await;
    scene.note("w1", "T-1", "the second words").await;
    let before = (scene.kept(), scene.shown().await);
    assert_eq!(scene.unread(w1).len(), 2);

    let mut child = pane.child(&mut scene, &[]).await;
    child.initialize().await;
    for answer in [child.read().await, child.ask().await] {
        answer.failed("LINK_NOT_READY");
    }
    assert_eq!((scene.kept(), scene.shown().await), before, "after its bind");
    child.initialized().await;
    assert_eq!((scene.kept(), scene.shown().await), before, "after it is Ready");

    // Ready: its place on the board is its own, and only a read takes a message.
    child.cut_off();
    assert!(child.call("role_read", json!({})).await.done().contains("w1"));
    assert!(child.call("task_show", json!({})).await.done().contains("the first words"));
    assert_eq!(scene.unread(w1).len(), 2);
    pane.report("idle");
    pane.turn_begins(&mut scene, w1).await;
    assert!(child.read().await.done().contains("the first words"));
    assert_eq!(scene.unread(w1), ["the second words"]);

    pane.end(child).await;
    scene.end([pane]).await;
}

/// BC-A06: a terminal whose own board server was started without its pass. It is told so, for
/// good, and sends nothing; its sibling is not touched, and a server started whole under the
/// same terminal then works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_member_context_under_pane() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker("w1", "T-1", "for the first").await;
    let (w2, mut other) = scene.worker("w2", "T-2", "for the second").await;
    let mut sibling = other.ready_child(&mut scene, &[]).await;
    sibling.cut_off();
    let before = scene.kept();

    let mut child = pane.ready_child(&mut scene, &[("CF4_MEMBER", Given::Nothing)]).await;
    for answer in [child.read().await, child.ask().await, child.read().await] {
        assert!(answer.failed("MEMBER_CONTEXT_MISSING").contains("CF4_MEMBER is not set"));
    }
    assert_eq!(scene.kept(), before);
    let lost = [("w1 T-1".to_owned(), BoardLinkState::Lost)];
    assert_eq!(scene.links().await, lost);

    // Both may be told from here on, and only the sibling is: the board takes the first before
    // it each time.
    pane.idles(&mut scene).await;
    other.idles(&mut scene).await;
    other.turn_begins(&mut scene, w2).await;
    assert!(sibling.read().await.done().contains("for the second"));
    pane.quiet(&scene).await;
    // In a turn of its own, it is not one to be started again.
    pane.turn_of_its_own(&mut scene, w1).await;
    scene.until_noticed("T-1", 1).await;
    pane.quiet(&scene).await;
    assert_eq!((scene.links().await, scene.notices("T-2")), (lost.into(), 0));
    assert_eq!(scene.unread(w1), ["T-1: Paint it\n\nfor the first"]);
    scene.nobody_blamed(w1, "T-1").await;

    let mut whole = pane.ready_child(&mut scene, &[]).await;
    assert!(scene.links().await.is_empty());
    assert!(whole.read().await.done().contains("for the first"));
    assert!(scene.unread(w1).is_empty() && scene.unread(w2).is_empty());
    // The one that failed stays so, whatever came after it.
    child.read().await.failed("MEMBER_CONTEXT_MISSING");
    assert_eq!(scene.notices("T-1"), 1);

    pane.end(child).await;
    pane.end(whole).await;
    other.end(sibling).await;
    scene.end([pane, other]).await;
}

/// BC-A06: whatever else a terminal's board server lacks or has wrong, it is refused by a type
/// of its own, and never makes a call as the person. The host hears of each of these, but for the
/// socket ([`no_socket_is_silence_to_the_host`]), and takes it for that terminal's loss.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_context_never_person() {
    use Given::{NoText, Nothing, Word};
    let mut scene = Scene::new().await;
    let missing = "MEMBER_CONTEXT_MISSING";
    // Each in a terminal of its own, where nothing was the matter before it.
    let mut panes = Vec::new();
    let mut lost = Vec::new();
    for (at, (name, given, code, words)) in [
        ("CF4_MEMBER", Word(""), missing, "CF4_MEMBER is empty"),
        ("CF4_MEMBER", Word(" \t"), missing, "CF4_MEMBER is blank"),
        ("CF4_MEMBER", NoText, missing, "CF4_MEMBER is not Unicode text"),
        ("CF4_MEMBER", Word("rg-of-nobody"), "GRANT_INVALID", ""),
        ("CF4_ROLE", Nothing, missing, "CF4_ROLE is not set"),
        ("CF4_ROLE", Word(""), missing, "CF4_ROLE is empty"),
        ("CF4_ROLE", Word("wizard"), missing, "CF4_ROLE names no team role"),
        ("CF4_ROLE", NoText, missing, "CF4_ROLE is not Unicode text"),
        ("CF4_ROLE", Word("chief"), "SCOPE_MISMATCH", ""),
    ]
    .into_iter()
    .enumerate()
    {
        let (worker, task) = (format!("w{}", at + 1), format!("T-{}", at + 1));
        // One tier takes only so many.
        let tier = if at < 5 { Tier::Standard } else { Tier::Complex };
        let (member, mut pane) = scene.worker_of(tier, "linked", &worker, &task, "for this one").await;
        let before = scene.kept();
        assert_eq!(scene.links().await, lost, "{name} {given:?}");
        let mut child = pane.ready_child(&mut scene, &[(name, given)]).await;
        for answer in [child.read().await, child.ask().await] {
            let said = answer.failed(code);
            assert!(said.contains(words), "{name} {given:?}: {said}");
        }
        lost.push((format!("{worker} {task}"), BoardLinkState::Lost));
        assert_eq!(scene.links().await, lost, "{name} {given:?}");
        assert_eq!(scene.kept(), before, "{name} {given:?}");
        pane.end(child).await;
        panes.push((member, task, pane));
    }
    for (member, task, pane) in &mut panes {
        scene.until_noticed(task, 1).await;
        pane.quiet(&scene).await;
        assert_eq!(pane.pointers, 0, "{task}");
        scene.nobody_blamed(*member, task).await;
    }

    let (w1, _, pane) = &mut panes[0];
    let mut whole = pane.ready_child(&mut scene, &[]).await;
    pane.report("idle");
    pane.turn_begins(&mut scene, *w1).await;
    assert!(whole.read().await.done().contains("for this one"));
    assert_eq!((pane.pointers, scene.notices("T-1")), (1, 1));
    pane.end(whole).await;
    scene.end(panes.into_iter().map(|(_, _, pane)| pane)).await;

    no_socket_is_silence_to_the_host().await;
}

/// BC-A06 with no socket named, absent or empty: the board server says so by itself, and goes to
/// no host at all. The host has only its silence, which is no loss: the worker is one that has
/// not connected yet (BC-A10), with the one first attempt that any has once it may be told.
async fn no_socket_is_silence_to_the_host() {
    let mut scene = Scene::new().await;
    let mut workers = Vec::new();
    for (at, (given, words)) in
        [(Given::Nothing, "CF4_SOCKET is not set"), (Given::Word(""), "CF4_SOCKET is empty")].into_iter().enumerate()
    {
        let (name, task) = (format!("w{}", at + 1), format!("T-{}", at + 1));
        let (member, mut pane) = scene.worker(&name, &task, "for this one").await;
        let (before, change) = (scene.kept(), scene.board().await.change);
        let mut child = pane.ready_child(&mut scene, &[("CF4_SOCKET", given)]).await;
        for answer in [child.read().await, child.ask().await] {
            let said = answer.failed("MEMBER_CONTEXT_MISSING");
            assert!(said.contains(words), "{said}");
        }
        let cut = scene.host.lines.as_ref().unwrap().cut(child.pid.unwrap());
        assert!(!within("the host to look", cut).await, "{words}: it has a line to the host");
        assert!(scene.links().await.is_empty(), "{words}");
        assert_eq!((scene.kept(), scene.board().await.change), (before, change), "{words}");
        pane.quiet(&scene).await;
        workers.push((member, task, pane, child));
    }

    for (member, _, pane, _) in &mut workers {
        pane.idles(&mut scene).await;
        pane.turn_begins(&mut scene, *member).await;
        pane.turn_ends(&mut scene, *member).await;
    }
    let mut control = scene.control().await;
    control.told_again(&mut scene).await;
    let names = ["w1 T-1", "w2 T-2"];
    assert_eq!(scene.links().await, names.map(|name| (name.to_owned(), BoardLinkState::Connecting)));
    for (member, task, pane, child) in &mut workers {
        pane.quiet(&scene).await;
        assert_eq!((pane.pointers, scene.notices(task)), (1, 0), "{task}");
        assert_eq!(scene.unread(*member), [format!("{task}: Paint it\n\nfor this one")]);
        scene.nobody_blamed(*member, task).await;
        child.read().await.failed("MEMBER_CONTEXT_MISSING");
    }

    let mut panes = vec![control.pane];
    for (member, _, mut pane, child) in workers {
        let mut whole = pane.ready_child(&mut scene, &[]).await;
        pane.turn_of_its_own(&mut scene, member).await;
        assert!(whole.read().await.done().contains("for this one"));
        pane.end(child).await;
        pane.end(whole).await;
        panes.push(pane);
    }
    scene.end(panes).await;
}

/// BC-A09: what the board itself refuses is answered as the board's refusal, and leaves the
/// connection as it was: the calls after it go on the same one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn genuine_refusals_keep_link() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker("w1", "T-1", "for the first").await;
    let mut child = pane.ready_child(&mut scene, &[]).await;
    child.cut_off();
    pane.report("idle");
    pane.turn_begins(&mut scene, w1).await;
    child.read().await.done();
    scene.note("w1", "T-1", "one more thing").await;
    let before = scene.kept();

    child.call("task_show", json!({ "task_id": "T-999" })).await.refused("not-found");
    child.call("task_finish", json!({ "result": "It is painted" })).await.refused("refused");
    assert_eq!(scene.kept(), before);
    assert!(scene.links().await.is_empty());

    assert!(child.read().await.done().contains("one more thing"));
    child.call("task_finish", json!({ "result": "It is painted" })).await.done();
    let task = scene.ledger.task(1).unwrap().unwrap();
    assert_eq!(task.result.as_deref(), Some("It is painted"));
    pane.end(child).await;
    scene.end([pane]).await;
}

/// BC-01: a call larger than the host takes is answered as just that, and leaves the connection as
/// it was. Nothing of it reaches the host, so nothing changes, and its agent is not told that the
/// call may have been done. The child cannot connect again, so the calls after it go on the same
/// connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_too_large_for_the_host_keeps_link() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker("w1", "T-1", "for the first").await;
    let mut child = pane.ready_child(&mut scene, &[]).await;
    child.cut_off();
    pane.report("idle");
    pane.turn_begins(&mut scene, w1).await;
    child.read().await.done();
    scene.note("w1", "T-1", "one more thing").await;
    let before = (scene.kept(), scene.shown().await);

    // A long report: within the limit as it was written, and over it as it would be sent.
    let long = "The \"north\" wall is painted.\n".repeat(36_000);
    assert!(long.len() < MAX_FRAME_BYTES && serde_json::to_string(&long).unwrap().len() > MAX_FRAME_BYTES);
    for (tool, arguments) in [
        ("task_finish", json!({ "result": long })),
        ("ask", json!({ "question": long })),
        ("task_show", json!({ "task_id": long })),
    ] {
        let said = child.call(tool, arguments).await.failed("HOST_PROTOCOL");
        assert_eq!(said, TOO_LARGE, "{tool}");
        assert!(scene.lost().await.is_empty(), "{tool}");
        assert_eq!((scene.kept(), scene.shown().await), before, "{tool}");
    }

    // The board did not hear of that finish. A read gives what this turn already read, until a
    // finish that does reach the board is refused for the note that waits.
    assert!(child.read().await.done().contains("for the first"));
    assert_eq!(scene.kept(), before.0);
    child.call("task_finish", json!({ "result": "It is painted" })).await.refused("refused");
    assert!(child.read().await.done().contains("one more thing"));
    child.call("task_finish", json!({ "result": "It is painted" })).await.done();
    let task = scene.ledger.task(1).unwrap().unwrap();
    assert_eq!(task.result.as_deref(), Some("It is painted"));
    pane.end(child).await;
    scene.end([pane]).await;
}

/// A host from before a member's own connection: it greets one client as such a host does, and
/// answers nothing else. Gives each request it hears, then none once the client is gone.
fn old_host(socket: &Path) -> mpsc::UnboundedReceiver<String> {
    let listener = UnixListener::bind(socket).unwrap();
    let (tell, heard) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut first = String::new();
        lines.read_line(&mut first).unwrap();
        let WireFrame::Request { id, req: HostRequest::Hello { .. } } = serde_json::from_str(&first).unwrap() else {
            panic!("no hello: {first}");
        };
        let hello = json!({
            "kind": "hello", "protocol_version": PROTOCOL_VERSION, "min_protocol": PROTOCOL_VERSION,
            "max_protocol": PROTOCOL_VERSION, "host_id": "h", "boot_id": "b", "host_version": "4.0.0", "host_pid": 1,
            "capabilities": [],
        });
        let res = serde_json::from_value(hello).unwrap();
        writeln!(stream, "{}", serde_json::to_string(&WireFrame::Response { id, res }).unwrap()).unwrap();
        forward(lines, &tell);
    });
    heard
}

/// BC-A10: no host to reach, or one that does not take a member's own connection. Each is said
/// by its type and for good, an old host is asked nothing past its greeting, and the real host
/// and its board are as they were. The host has no word of it, and nothing to say of it until it
/// has told the worker something ([`never_binds_unverified_once`]).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_unreachable_or_old_host() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker("w1", "T-1", "for the first").await;
    let before = scene.kept();
    let (absent, silent, old) = (scene.scratch.join("no"), scene.scratch.join("dead"), scene.scratch.join("old"));
    drop(UnixListener::bind(&silent).unwrap());
    let mut heard = old_host(&old);

    for (socket, code) in [(&absent, "HOST_UNAVAILABLE"), (&silent, "HOST_UNAVAILABLE"), (&old, "HOST_UNSUPPORTED")] {
        let given = Given::Word(socket.to_str().unwrap());
        let mut child = pane.ready_child(&mut scene, &[("CF4_SOCKET", given)]).await;
        for answer in [child.read().await, child.ask().await] {
            assert!(answer.failed(code).contains("this call was not sent"));
        }
        if socket == &absent {
            // The host there after all: it was tried once, and is not tried again.
            std::os::unix::fs::symlink(&scene.host.socket, socket).unwrap();
            child.read().await.failed(code);
        }
        assert_eq!(scene.kept(), before, "{code}");
        assert!(scene.links().await.is_empty(), "{code}");
        pane.end(child).await;
    }
    assert_eq!(within("the old host's client to go", heard.recv()).await, None, "it was asked something");

    let mut whole = pane.ready_child(&mut scene, &[]).await;
    pane.report("idle");
    pane.turn_begins(&mut scene, w1).await;
    assert!(whole.read().await.done().contains("for the first"));
    pane.end(whole).await;
    scene.end([pane]).await;
}

/// BC-A21: a newer board server of the same terminal takes the connection over once it is Ready,
/// and not before. The older one's calls are then refused as replaced and change nothing, its
/// end takes nothing from the newer one, and it cannot come back.
///
/// All of it comes before the harness's first report ([`BoardView::change`] is counted): until
/// then nothing is typed and no turn begins, of which the board might still have a change to say.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn newer_connection_supersedes() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker("w1", "T-1", "the first words").await;
    let mut older = pane.ready_child(&mut scene, &[]).await;
    older.cut_off();

    // Refused, bound and gone before Ready, and bound and not Ready: the current one stays, and
    // the board has no change to say of.
    let change = scene.board().await.change;
    let mut refused = pane.ready_child(&mut scene, &[("CF4_ROLE", Given::Word("chief"))]).await;
    refused.read().await.failed("SCOPE_MISMATCH");
    let mut left = pane.child(&mut scene, &[]).await;
    left.initialize().await;
    pane.end(left).await;
    older.call("role_read", json!({})).await.done();
    let mut newer = pane.child(&mut scene, &[]).await;
    newer.initialize().await;
    newer.read().await.failed("LINK_NOT_READY");
    older.call("role_read", json!({})).await.done();
    assert_eq!(scene.board().await.change, change, "before the newer one is Ready");
    assert!(older.read().await.done().contains("the first words"));

    // Ready, this time by its client's first list of tools: it is the terminal's now.
    let change = scene.board().await.change;
    let tools = newer.request("tools/list", json!({})).await;
    assert!(tools["tools"].as_array().unwrap().iter().any(|tool| tool["name"] == "inbox_read"));
    newer.settled().await;
    newer.cut_off();
    newer.call("role_read", json!({})).await.done();
    assert_eq!(scene.board().await.change, change, "by the newer one's being Ready");
    scene.note("w1", "T-1", "the second words").await;
    let before = scene.kept();
    let change = scene.board().await.change;
    for answer in [older.read().await, older.ask().await] {
        let said = answer.failed("CONNECTION_REPLACED");
        assert!(!said.contains(NOT_KNOWN), "{said}");
    }
    assert_eq!(scene.kept(), before);

    // The older one's connection ends, and the terminal's is not lost by it. Its next is
    // refused, as it names a link that is over: one that named none would take over.
    scene.cut_line(&older).await;
    assert!(scene.links().await.is_empty());
    newer.call("role_read", json!({})).await.done();
    older.let_back(&scene.host.socket);
    for answer in [older.read().await, older.ask().await] {
        assert!(answer.failed("CONNECTION_REPLACED").contains("a new connection was refused"));
    }
    assert_eq!(scene.kept(), before);
    assert_eq!(scene.board().await.change, change, "by the older one's calls or its end");

    // The newer one is on the connection it had all along, and a read on it counts.
    pane.end(older).await;
    pane.quiet(&scene).await;
    pane.turn_of_its_own(&mut scene, w1).await;
    pane.turn_ends(&mut scene, w1).await;
    pane.turn_begins(&mut scene, w1).await;
    assert!(newer.read().await.done().contains("the second words"));
    assert!(scene.unread(w1).is_empty());
    pane.quiet(&scene).await;
    assert_eq!((pane.pointers, scene.notices("T-1")), (1, 0));

    pane.end(refused).await;
    pane.end(newer).await;
    scene.end([pane]).await;
}

/// BC-A22: a pass is good only from under the terminal it was given to. From outside every
/// terminal it is refused as a peer that cannot be told; under a sibling's, as a wrong pass.
/// Neither touches the pass's owner.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_peer_with_valid_grant() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker("w1", "T-1", "for the first").await;
    let (w2, mut other) = scene.worker("w2", "T-2", "for the second").await;
    let mut owner = pane.ready_child(&mut scene, &[]).await;
    owner.cut_off();
    let before = scene.kept();
    let change = scene.board().await.change;

    let mut outsider = Outsider::ready(&mut scene, &pane.launch).await;
    for answer in [outsider.child.read().await, outsider.child.ask().await] {
        answer.failed("PEER_UNVERIFIED");
    }
    assert!(scene.links().await.is_empty());
    assert_eq!(scene.board().await.change, change);
    let owners = pane.launch.pass().to_owned();
    let mut thief = other.ready_child(&mut scene, &[("CF4_MEMBER", Given::Word(&owners))]).await;
    for answer in [thief.read().await, thief.ask().await] {
        answer.failed("GRANT_INVALID");
    }
    assert_eq!(scene.kept(), before);
    assert_eq!(scene.links().await, [("w2 T-2".to_owned(), BoardLinkState::Lost)]);

    let mut whole = other.ready_child(&mut scene, &[]).await;
    for (member, pane, child, brief) in
        [(w1, &mut pane, &mut owner, "for the first"), (w2, &mut other, &mut whole, "for the second")]
    {
        pane.report("idle");
        pane.turn_begins(&mut scene, member).await;
        assert!(child.read().await.done().contains(brief));
    }

    outsider.end().await;
    pane.end(owner).await;
    other.end(thief).await;
    other.end(whole).await;
    scene.end([pane, other]).await;
}

/// What an ended run was handed, once everything that ran in its terminal is gone.
async fn over(pane: Pane, mut child: Child) -> Launch {
    assert_eq!(within("the ended run's child to end", child.hear.recv()).await, None);
    let over = Launch { terminal: String::new(), io: pane.launch.io.clone(), mcp: pane.launch.mcp.clone() };
    pane.gone().await;
    over
}

/// The pass of `over`, a run that has ended, is good nowhere: not outside every terminal, and
/// not under `pane`, the member's new one, whose connection is lost by it.
async fn the_old_pass_is_refused(scene: &mut Scene, over: &Launch, pane: &mut Pane) {
    let old = over.pass().to_owned();
    assert_ne!(pane.launch.pass(), old);
    assert!(scene.ledger.run_grant_lookup(&old).unwrap().unwrap().revoked_at_ms.is_some());
    let before = scene.kept();

    let mut outsider = Outsider::ready(scene, over).await;
    outsider.child.read().await.failed("PEER_UNVERIFIED");
    let mut stale = pane.ready_child(scene, &[("CF4_MEMBER", Given::Word(&old))]).await;
    stale.read().await.failed("GRANT_INVALID");
    assert_eq!(scene.kept(), before);
    outsider.end().await;
    pane.end(stale).await;
}

/// BC-A22, of a run that is over: the member stopped and started again has a new terminal and a
/// new pass, for the same task.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pass_of_an_ended_run_is_refused() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker("w1", "T-1", "for the first").await;
    let mut child = pane.ready_child(&mut scene, &[]).await;
    child.call("role_read", json!({})).await.done();
    scene.person(&["team", "stop", "w1"]).await;
    let over = over(pane, child).await;
    scene.person(&["team", "start", "w1"]).await;
    let mut pane = scene.launched("w1", "T-1").await;
    the_old_pass_is_refused(&mut scene, &over, &mut pane).await;
    let mut whole = pane.ready_child(&mut scene, &[]).await;
    pane.report("idle");
    pane.turn_begins(&mut scene, w1).await;
    assert!(whole.read().await.done().contains("for the first"));
    pane.end(whole).await;
    scene.end([pane]).await;
}

/// BC-A01: connected before the board may tell it anything, from its first moment. It is told
/// once, and reads; nothing of its connecting is taken for a delivery or a read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn early_start_delivers_once() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker("w1", "T-1", "the first words").await;
    // As its terminal is still being started, for all that is known here.
    let mut child = pane.ready_child(&mut scene, &[]).await;
    let before = scene.kept();
    pane.quiet(&scene).await;
    assert!(scene.links().await.is_empty());
    pane.idles(&mut scene).await;
    pane.told().await;
    assert_eq!(scene.kept(), before);
    pane.turn_of_its_own(&mut scene, w1).await;
    assert!(child.read().await.done().contains("the first words"));
    child.call("task_finish", json!({ "result": "It is painted" })).await.done();
    pane.turn_ends(&mut scene, w1).await;
    let control = scene.control().await;
    pane.quiet(&scene).await;
    assert_eq!((pane.pointers, scene.notices("T-1")), (1, 0));
    assert!(scene.links().await.is_empty());
    pane.end(child).await;
    scene.end([pane, control.pane]).await;
}

/// BC-A02: once its first task is accepted, the same worker's next one has a terminal, a pass
/// and a first delivery of its own. The first one's child ends with its terminal, which is no
/// loss to the second; its pass is good for nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn second_assignment_after_acceptance() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker("w1", "T-1", "the first task").await;
    let mut child = pane.ready_child(&mut scene, &[]).await;
    scene.person(&["task", "new", "Paint more", "--brief", "the second task", "--to", "w1"]).await;
    pane.idles(&mut scene).await;
    pane.turn_begins(&mut scene, w1).await;
    assert!(child.read().await.done().contains("the first task"));
    child.call("task_finish", json!({ "result": "It is painted" })).await.done();
    pane.turn_ends(&mut scene, w1).await;
    scene.person(&["task", "accept", "T-1"]).await;
    assert_eq!(pane.pointers, 1);
    let over = over(pane, child).await;

    // Nothing starts its board server until it was told: the second run's one first line goes.
    let mut pane = scene.launched("w1", "T-2").await;
    assert!(scene.links().await.is_empty());
    pane.idles(&mut scene).await;
    pane.told().await;
    scene.until_shown("the board to wait for it", link_is("T-2", BoardLinkState::Connecting)).await;
    let mut child = pane.ready_child(&mut scene, &[]).await;
    pane.turn_of_its_own(&mut scene, w1).await;
    assert!(child.read().await.done().contains("the second task"));
    let control = scene.control().await;
    pane.quiet(&scene).await;
    assert_eq!((pane.pointers, scene.notices("T-1"), scene.notices("T-2")), (1, 0, 0));
    assert!(scene.links().await.is_empty());
    the_old_pass_is_refused(&mut scene, &over, &mut pane).await;
    pane.end(child).await;
    scene.end([pane, control.pane]).await;
}

/// The board shows the board link of `task`'s terminal as `state`.
fn link_is(task: &str, state: BoardLinkState) -> impl Fn(&BoardView) -> bool + '_ {
    move |board| {
        let mut links = board.members.iter().flat_map(|member| member.board_links.iter().flatten());
        links.any(|link| link.task.as_deref() == Some(task) && link.state == state)
    }
}

/// BC-A03: the board server starts only in answer to the first line. One line and one Enter,
/// whether it is ready after the Enter or between the two, and nothing more until it has read.
/// A turn that ends before it is ready is blamed on nobody, and what is written meanwhile, or its
/// being ready at last, brings no second line. After the read it is told as any other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_demand_start_delivers_once() {
    use BoardLinkState::{AwaitingReceipt, Connecting};
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker("w1", "T-1", "for the first").await;
    let (w2, mut between) = scene.worker_on("linked-late", "w2", "T-2", "for the second").await;
    let (w3, mut unready) = scene.worker("w3", "T-3", "for the third").await;
    let link = |name: &str, state| (name.to_owned(), state);

    // Ready between the line and its Enter.
    between.idles(&mut scene).await;
    between.line().await;
    let mut early = between.ready_child(&mut scene, &[]).await;
    between.quiet(&scene).await;
    assert_eq!(scene.links().await, [link("w2 T-2", AwaitingReceipt)]);
    between.entered().await;
    between.turn_of_its_own(&mut scene, w2).await;
    assert!(early.read().await.done().contains("for the second"));
    assert!(scene.links().await.is_empty());

    // Ready in the turn its first line began.
    pane.idles(&mut scene).await;
    pane.told().await;
    scene.until_shown("the board to wait for it", link_is("T-1", Connecting)).await;
    pane.turn_of_its_own(&mut scene, w1).await;
    let mut child = pane.ready_child(&mut scene, &[]).await;
    assert_eq!(scene.links().await, [link("w1 T-1", AwaitingReceipt)]);
    assert!(child.read().await.done().contains("for the first"));
    assert!(scene.links().await.is_empty());

    // Not ready in that turn at all. A worker that ends its turn unread later is told again.
    let mut control = scene.control().await;
    unready.idles(&mut scene).await;
    unready.turn_begins(&mut scene, w3).await;
    unready.turn_ends_saying(&mut scene, w3, Some("words that nobody proved")).await;
    scene.note("w3", "T-3", "a second message").await;
    control.told_again(&mut scene).await;
    unready.quiet(&scene).await;
    assert_eq!(scene.links().await, [link("w3 T-3", Connecting)]);
    let mut late = unready.ready_child(&mut scene, &[]).await;
    assert_eq!(scene.links().await, [link("w3 T-3", AwaitingReceipt)]);
    scene.note("w3", "T-3", "a third message").await;
    let more = scene.control().await;
    unready.quiet(&scene).await;
    assert_eq!(scene.ledger.task(3).unwrap().unwrap().said, None);
    scene.nobody_blamed(w3, "T-3").await;
    assert_eq!(scene.unread(w3), ["T-3: Paint it\n\nfor the third", "a second message", "a third message"]);

    // It reads in a turn the board did not begin: that is its receipt, and the next is told.
    unready.turn_of_its_own(&mut scene, w3).await;
    assert!(late.read().await.done().contains("for the third"));
    assert!(scene.links().await.is_empty());
    unready.turn_ends(&mut scene, w3).await;
    unready.turn_begins(&mut scene, w3).await;
    assert!(late.read().await.done().contains("a second message"));

    for (at, pane) in [(1, &mut pane), (1, &mut between), (2, &mut unready)] {
        pane.quiet(&scene).await;
        assert_eq!(pane.pointers, at, "{}", pane.launch.terminal);
    }
    assert_eq!([1, 2, 3].map(|task| scene.notices(&format!("T-{task}"))), [0, 0, 0]);
    pane.end(child).await;
    between.end(early).await;
    unready.end(late).await;
    scene.end([pane, between, unready, control.pane, more.pane]).await;
}

/// BC-A04 + CID-06/CID-07: its root conversation proven in a turn of the person's, its harness's
/// own command hands the line in. It is run once and nothing is typed, whether it ends well, exits
/// nonzero or hangs (CID-I6: no typed fallback even on an unlinked worker). Connected later, it is
/// brought nothing until a fresh verified read commits (proving the session on the bound line and
/// removing the standing reminder); afterwards every worker continues using its command natively.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_demand_known_session_one_run() {
    let mut scene = Scene::new().await;
    let mut workers = Vec::new();
    // It is killed by the host where it neither ends well nor fails.
    for (at, code) in [Some("0"), Some("1"), None].into_iter().enumerate() {
        let (name, task, brief) = (format!("w{}", at + 1), format!("T-{}", at + 1), format!("brief {at}"));
        let (member, mut pane) = scene.worker_on("linked-queue", &name, &task, &brief).await;
        let session = format!("session-{at}");
        pane.turn_in(&mut scene, member, &session).await;
        pane.handed_in(&session, code).await;
        workers.push((member, pane, task, brief, session));
    }
    // An unlinked command-door worker whose command exits nonzero likewise never falls back to typing (CID-I6).
    let (plain_id, mut plain) = scene.worker_on("plain-queue", "p1", "T-4", "").await;
    plain.turn_in(&mut scene, plain_id, "session-plain").await;
    plain.handed_in("session-plain", Some("1")).await;
    plain.quiet(&scene).await;
    assert_eq!(plain.pointers, 0);
    assert!(scene.ledger.reminder_of(plain_id, Some(4)).unwrap().is_some());
    let shown: Vec<_> = ["w1 T-1", "w2 T-2", "w3 T-3"].map(|name| (name.to_owned(), BoardLinkState::Connecting)).into();
    assert_eq!(scene.links().await, shown);

    let mut children = Vec::new();
    for (_, pane, task, _, session) in &mut workers {
        pane.quiet(&scene).await;
        let given =
            [("CF4_SESSION_FROM", Given::Word("STANDIN_SESSION")), ("STANDIN_SESSION", Given::Word(session.as_str()))];
        children.push(pane.ready_child(&mut scene, &given).await);
        scene.note(&task.replace("T-", "w"), task, "a second message").await;
    }
    let control = scene.control().await;
    for ((member, pane, task, brief, session), mut child) in workers.iter_mut().zip(children) {
        pane.quiet(&scene).await;
        scene.nobody_blamed(*member, task).await;
        pane.turn_of_its_own(&mut scene, *member).await;
        assert!(child.read().await.done().contains(brief.as_str()));
        pane.turn_ends(&mut scene, *member).await;
        // Fresh verified read proved the session on the bound line and cleared the standing
        // reminder: every worker (including exit 1 and timeout) continues using the command door.
        pane.handed_in(session, Some("0")).await;
        pane.turn_of_its_own(&mut scene, *member).await;
        assert!(child.read().await.done().contains("a second message"));
        pane.quiet(&scene).await;
        assert_eq!((pane.pointers, scene.notices(task)), (0, 0));
        pane.end(child).await;
    }
    scene.end(workers.into_iter().map(|(_, pane, ..)| pane).chain([plain, control.pane])).await;
}

/// The root conversation a terminal is in, and a board server started there.
const ROOT: &str = "session-root";
const IN_ROOT: [(&str, Given<'static>); 2] =
    [("CF4_SESSION_FROM", Given::Word("STANDIN_SESSION")), ("STANDIN_SESSION", Given::Word(ROOT))];

/// CID-M06: a fresh run, nothing proven of its conversation and no key of the person's in it, has
/// its first line typed and entered, once. Its read proves the conversation, and what waits next
/// is told of by its harness's own command.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cid_m06_a_fresh_run_is_typed_its_first_line_and_then_told_by_command() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker_on("linked-queue", "w1", "T-1", "the brief").await;
    codex::prompt_taken_in(&scene.host.home, &scene.host.project_dir, ROOT);
    pane.idles(&mut scene).await;
    pane.turn_begins(&mut scene, w1).await;
    let mut child = pane.ready_child(&mut scene, &IN_ROOT).await;
    assert!(child.read().await.done().contains("the brief"));
    scene.note("w1", "T-1", "a second message").await;
    pane.quiet(&scene).await;
    pane.turn_ends(&mut scene, w1).await;
    pane.handed_in(ROOT, Some("0")).await;
    pane.turn_of_its_own(&mut scene, w1).await;
    assert!(child.read().await.done().contains("a second message"));
    pane.quiet(&scene).await;
    assert_eq!(pane.pointers, 1);
    scene.nobody_blamed(w1, "T-1").await;
    pane.end(child).await;
    scene.end([pane]).await;
}

/// A Chief whose harness's own command hands its messages in: its connection up, and its root
/// conversation proven by a call on it. It is not at its prompt yet, so it is told nothing until it is.
async fn proven_chief() -> (Scene, i64, Pane, Child) {
    let (mut scene, chief, mut pane) = Scene::with_chief("linked-queue", "boss").await;
    codex::prompt_taken_in(&scene.host.home, &scene.host.project_dir, ROOT);
    let mut child = pane.ready_child(&mut scene, &IN_ROOT).await;
    child.looks().await;
    (scene, chief, pane, child)
}

/// A worker on a task that the Chief in `boss` gives it, in a terminal of its own: what it writes
/// goes to the Chief.
async fn worker_for(scene: &mut Scene, boss: &mut Pane, name: &str, task: &str) -> Pane {
    scene.member("plain", name, MemberRole::Worker, Some(Tier::Standard)).await;
    boss.runs(scene, &["task", "new", &format!("Paint {task}"), "--brief", "Blue.", "--tier", "standard"]).await;
    scene.launched(name, task).await
}

/// The Chief comes to its prompt with five unread and is told of `turns`, what each read is to
/// bring: one reminder for each, by its harness's command alone, and only once the turn before it
/// is over. Gives how many are unread after each read, and ends the scene with `others` in it.
async fn told_turn_by_turn(
    mut scene: Scene,
    (chief, mut pane, mut child): (i64, Pane, Child),
    others: Vec<Pane>,
    turns: &[&[Message]],
) -> Vec<usize> {
    let mut waiting: Vec<_> = turns.iter().flat_map(|turn| turn.iter()).collect();
    assert_eq!((waiting.len(), scene.unread(chief).len()), (5, 5));
    let mut left = Vec::new();
    pane.idles(&mut scene).await;
    for &turn in turns {
        pane.handed_in(ROOT, Some("0")).await;
        let reminder = scene.ledger.reminder_of(chief, None).unwrap().unwrap();
        assert_eq!((reminder.head, reminder.thread.as_str()), (turn[0].id, ROOT));
        pane.turn_of_its_own(&mut scene, chief).await;

        let brought = child.read().await.done();
        waiting.drain(..turn.len());
        for Message { id, body, .. } in turn {
            assert!(brought.contains(&cf_proto::board::message_label(*id)) && brought.contains(body), "{brought}");
            assert!(scene.ledger.message(*id).unwrap().unwrap().read_at_ms.is_some());
        }
        assert!(!waiting.iter().any(|later| brought.contains(&later.body)), "{brought}");
        let mut unread: Vec<_> = scene.unread_ids(chief).into_iter().map(|(id, _)| id).collect();
        let mut rest: Vec<_> = waiting.iter().map(|later| later.id).collect();
        unread.sort_unstable();
        rest.sort_unstable();
        assert_eq!(unread, rest);
        assert_eq!(scene.ledger.reminder_of(chief, None).unwrap(), None, "its read is the receipt");
        left.push(unread.len());

        pane.quiet(&scene).await;
        pane.turn_ends(&mut scene, chief).await;
    }
    // All are read: what it would be told of next, past a terminal that came to its prompt later.
    let control = scene.control().await;
    pane.quiet(&scene).await;
    assert_eq!((pane.pointers, child.reads), (0, turns.len()));
    let said = scene.ledger.messages_of(scene.project).unwrap();
    assert!(!said.iter().any(|said| said.from == Party::Board), "nobody is told of a reminder: {said:?}");
    pane.end(child).await;
    scene.end(others.into_iter().chain([pane, control.pane])).await;
    left
}

/// CID-M07: five messages from five senders, the last of them the person's, which goes ahead.
/// Each is told of by one reminder of its own, and read by the real board server in one turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cid_m07_five_senders_five_reminders_five_reads() {
    let (mut scene, chief, mut pane, child) = proven_chief().await;
    let mut senders = Vec::new();
    for at in 1..=4 {
        let mut sender = worker_for(&mut scene, &mut pane, &format!("w{at}"), &format!("T-{at}")).await;
        sender.runs(&mut scene, &["say", "boss", &format!("words of worker {at}")]).await;
        senders.push(sender);
    }
    scene.person(&["say", "boss", "words of the person"]).await;
    let mut queue = scene.ledger.unread_for_member(chief).unwrap();
    queue.rotate_right(1);
    assert_eq!((queue[0].from, queue[0].body.as_str()), (Party::Person, "words of the person"));
    let mut from: Vec<_> = queue.iter().map(|message| format!("{:?}", message.from)).collect();
    from.sort();
    from.dedup();
    assert_eq!(from.len(), 5, "{from:?}");

    let turns: Vec<_> = queue.chunks(1).collect();
    assert_eq!(told_turn_by_turn(scene, (chief, pane, child), senders, &turns).await, [4, 3, 2, 1, 0]);
}

/// CID-M07, for a coordinator that is brought a worker's note and result together (`T-415`): one
/// reminder and one turn for the two.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cid_m07_a_note_and_its_result_take_one_reminder() {
    let (mut scene, chief, mut pane, child) = proven_chief().await;
    let mut senders = Vec::new();
    for at in 1..=3 {
        let mut sender = worker_for(&mut scene, &mut pane, &format!("w{at}"), &format!("T-{at}")).await;
        sender.runs(&mut scene, &["say", "boss", &format!("note of worker {at}")]).await;
        if at < 3 {
            sender.runs(&mut scene, &["task", "finish", &format!("result of worker {at}")]).await;
        }
        senders.push(sender);
    }
    let queue = scene.ledger.unread_for_member(chief).unwrap();
    let turns = [&queue[..2], &queue[2..4], &queue[4..]];
    assert_eq!(told_turn_by_turn(scene, (chief, pane, child), senders, &turns).await, [3, 1, 0]);
}

/// BC-A07: the board's line is in the prompt, and its Enter due a moment later, when the
/// connection is lost: by its end, or by a board server with another's pass. The Enter is not
/// pressed for as long as it is lost, and once it is back only that Enter is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loss_after_line_no_enter_no_retry() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker_on("linked-late", "w1", "T-1", "for the first").await;
    let (w2, mut other) = scene.worker_on("linked-late", "w2", "T-2", "for the second").await;
    pane.idles(&mut scene).await;
    pane.line().await;
    let mut child = pane.ready_child(&mut scene, &[]).await;
    child.cut_off();
    scene.cut_line(&child).await;
    pane.quiet(&scene).await;
    other.idles(&mut scene).await;
    other.line().await;
    let stolen = pane.launch.pass().to_owned();
    let mut thief = other.ready_child(&mut scene, &[("CF4_MEMBER", Given::Word(&stolen))]).await;
    thief.read().await.failed("GRANT_INVALID");
    other.quiet(&scene).await;
    let lost = ["w1 T-1", "w2 T-2"].map(|name| (name.to_owned(), BoardLinkState::Lost));
    assert_eq!(scene.links().await, lost);

    // A line typed later than theirs, as late to be entered, was entered.
    let control = scene.control_on("plain-late").await;
    for (task, pane) in [("T-1", &mut pane), ("T-2", &mut other)] {
        scene.until_noticed(task, 1).await;
        pane.quiet(&scene).await;
        assert_eq!(pane.pointers, 0, "{task}");
    }

    child.let_back(&scene.host.socket);
    child.looks().await;
    let mut whole = other.ready_child(&mut scene, &[]).await;
    for (member, pane, child, brief) in
        [(w1, &mut pane, &mut child, "for the first"), (w2, &mut other, &mut whole, "for the second")]
    {
        pane.entered().await;
        pane.turn_of_its_own(&mut scene, member).await;
        assert!(child.read().await.done().contains(brief));
        child.call("task_finish", json!({ "result": "It is painted" })).await.done();
        pane.turn_ends(&mut scene, member).await;
    }
    let more = scene.control().await;
    for (task, pane) in [("T-1", &mut pane), ("T-2", &mut other)] {
        pane.quiet(&scene).await;
        assert_eq!((pane.pointers, scene.notices(task)), (1, 1), "{task}");
    }
    assert!(scene.links().await.is_empty());
    pane.end(child).await;
    other.end(thief).await;
    other.end(whole).await;
    scene.end([pane, other, control.pane, more.pane]).await;
}

/// BC-A07 and BC-A08, after the first line was entered: no turn began, and the connection was
/// lost. It is not entered again, lost or back, though another's line that began no turn is. The
/// read is what ends that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loss_after_enter_no_retry() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker("w1", "T-1", "for the first").await;
    let (_, mut other) = scene.worker("w2", "T-2", "for the second").await;
    for pane in [&mut pane, &mut other] {
        pane.idles(&mut scene).await;
        pane.told().await;
    }
    let mut child = pane.ready_child(&mut scene, &[]).await;
    let mut still_lost = other.ready_child(&mut scene, &[]).await;
    for (child, pane) in [(&child, &mut pane), (&still_lost, &mut other)] {
        child.cut_off();
        scene.cut_line(child).await;
        pane.quiet(&scene).await;
    }
    child.let_back(&scene.host.socket);
    child.looks().await;
    let mut control = scene.control().await;
    control.entered_again().await;
    let states = [("w1 T-1", BoardLinkState::AwaitingReceipt), ("w2 T-2", BoardLinkState::Lost)];
    assert_eq!(scene.links().await, states.map(|(name, state)| (name.to_owned(), state)));
    pane.quiet(&scene).await;
    other.quiet(&scene).await;

    pane.turn_of_its_own(&mut scene, w1).await;
    assert!(child.read().await.done().contains("for the first"));
    still_lost.read().await.failed("HOST_UNAVAILABLE");
    assert_eq!((pane.pointers, other.pointers), (1, 1));
    assert_eq!(scene.links().await, [("w2 T-2".to_owned(), BoardLinkState::Lost)]);
    pane.end(child).await;
    other.end(still_lost).await;
    scene.end([pane, other, control.pane]).await;
}

/// BC-A07, the person at the first line. Their Enter sends it, and the board presses none. Their
/// key in it makes it theirs: the board says so, and never enters it, read or not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persons_keys_on_the_first_line() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker_on("linked-late", "w1", "T-1", "for the first").await;
    let (w2, mut other) = scene.worker_on("linked-late", "w2", "T-2", "for the second").await;
    for (pane, keys) in [(&mut pane, b"\r"), (&mut other, b"x")] {
        pane.idles(&mut scene).await;
        pane.line().await;
        assert!(scene.types(pane, keys).await);
        pane.typed(keys).await;
    }
    let states = [("w1 T-1", BoardLinkState::Connecting), ("w2 T-2", BoardLinkState::PromptHeld)];
    let shown = states.map(|(name, state)| (name.to_owned(), state));
    assert_eq!(scene.links().await, shown);
    let control = scene.control_on("plain-late").await;
    pane.quiet(&scene).await;
    other.quiet(&scene).await;
    assert_eq!(scene.links().await, shown);

    for (member, pane, brief) in [(w1, &mut pane, "for the first"), (w2, &mut other, "for the second")] {
        let mut child = pane.ready_child(&mut scene, &[]).await;
        pane.turn_of_its_own(&mut scene, member).await;
        assert!(child.read().await.done().contains(brief));
        pane.quiet(&scene).await;
        pane.end(child).await;
    }
    scene.end([pane, other, control.pane]).await;
}

/// BC-A08, with no first attempt outstanding: its board server exits in a turn, and another is
/// started in its place. The board tells it of what waited, each message once, one a turn and in
/// order. A read ends what was lost: a loss after it is told of anew.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnect_delivers_once_in_order() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker("w1", "T-1", "message one").await;
    let waiting = ["message two", "message three", "message four"];
    for body in waiting {
        scene.note("w1", "T-1", body).await;
    }
    let mut child = pane.ready_child(&mut scene, &[]).await;
    pane.idles(&mut scene).await;
    pane.turn_begins(&mut scene, w1).await;
    assert!(child.read().await.done().contains("message one"));
    for (at, body) in waiting.into_iter().enumerate() {
        // The first one's client is gone, and the board server with it.
        if at < 2 {
            pane.end(child).await;
            scene.until_shown("it to be lost", link_is("T-1", BoardLinkState::Lost)).await;
            scene.until_noticed("T-1", at + 1).await;
            child = pane.ready_child(&mut scene, &[]).await;
            assert!(scene.links().await.is_empty());
        }
        pane.quiet(&scene).await;
        assert_eq!(scene.unread(w1), waiting[at..]);
        pane.turn_ends(&mut scene, w1).await;
        pane.turn_begins(&mut scene, w1).await;
        assert!(child.read().await.done().contains(body));
    }
    assert!(scene.unread(w1).is_empty());
    pane.quiet(&scene).await;
    assert_eq!((pane.pointers, scene.notices("T-1")), (4, 2));
    scene.nobody_blamed(w1, "T-1").await;
    pane.end(child).await;
    scene.end([pane]).await;
}

/// BC-A11: its board server exits while its worker is at rest after a fresh read, with three
/// messages waiting. But for that it is told of the next of them once it has stayed at rest for a
/// while, as a second worker is, in the same state in all else. It is not: nothing is typed,
/// nothing is written but the one notice to whoever gave the task, and the three wait as they did.
///
/// The notice comes well before that while is over, its terminal still there. What the board does
/// with the terminal once it is over is BC-11's: it may end it then, and start it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eof_while_idle_holds_with_one_notice() {
    let mut scene = Scene::new().await;
    let waiting = ["message two", "message three", "message four"];
    let mut workers = Vec::new();
    for (name, task) in [("w1", "T-1"), ("w2", "T-2")] {
        let (member, mut pane) = scene.worker_on("linked-settles", name, task, "message one").await;
        let child = pane.ready_child(&mut scene, &[]).await;
        for body in waiting {
            scene.note(name, task, body).await;
        }
        pane.idles(&mut scene).await;
        workers.push((member, pane, child));
    }
    for (member, pane, child) in &mut workers {
        pane.turn_begins(&mut scene, *member).await;
        assert!(child.read().await.done().contains("message one"));
    }
    for (member, pane, _) in &mut workers {
        pane.turn_ends_saying(&mut scene, *member, Some("words of its turn")).await;
    }
    // It keeps a turn's words only once its late look at how the turn ended is over.
    let said = |ledger: &Ledger| ledger.tasks(1).unwrap().iter().all(|task| task.said.is_some());
    scene.until("the words of both turns", said).await;
    let [(w1, mut pane, mut child), (w2, mut other, mut sibling)] =
        <[_; 2]>::try_from(workers).unwrap_or_else(|_| panic!("two workers"));

    // Each has read, is at rest in no turn, and has a connection that answers; just the three
    // wait for it, in their order, and all that keeps it from being told is the while.
    let before = scene.kept();
    let ids = scene.unread_ids(w1);
    assert_eq!(scene.unread(w1), waiting);
    assert!(ids.iter().all(|(_, task)| *task == Some(1)), "{ids:?}");
    assert_eq!(before.turns, [None, None, None]);
    assert!(scene.links().await.is_empty());
    for (member, pane, child) in [(w1, &mut pane, &mut child), (w2, &mut other, &mut sibling)] {
        child.cut_off();
        child.looks().await;
        pane.quiet(&scene).await;
        let read = before.messages.iter().filter(|said| said.to == Party::Member(member) && said.read_at_ms.is_some());
        assert_eq!(read.count(), 1);
        let board = scene.board().await;
        let shown = terminal_of(&board, &pane.launch.terminal).unwrap();
        assert_eq!(shown.status.as_ref().map(|status| status.state), Some(ProgramState::Done));
        assert_eq!(shown.held.as_deref(), Some(Hold::Settling.reason()), "{}", pane.launch.terminal);
    }

    pane.end(child).await;
    scene.until_shown("it to be lost", link_is("T-1", BoardLinkState::Lost)).await;
    let lost = [("w1 T-1".to_owned(), BoardLinkState::Lost)];
    assert_eq!((scene.links().await, scene.kept()), (lost.to_vec(), before.clone()));
    scene.until_noticed("T-1", 1).await;
    pane.quiet(&scene).await;
    assert_eq!((scene.links().await, scene.kept()), (lost.to_vec(), before));
    assert_eq!(scene.notices("T-2"), 0);
    let (notices, _) = scene.board_said("T-1");
    assert!(notices[0].starts_with("@w1 lost its board connection on T-1."), "{notices:?}");

    // The while is over for the second, which was at rest after it.
    other.turn_begins(&mut scene, w2).await;
    assert!(sibling.read().await.done().contains(waiting[0]));
    pane.quiet_or_gone(&scene).await;
    assert_eq!((pane.pointers, other.pointers), (1, 2));
    assert_eq!(
        (scene.unread_ids(w1), scene.unread(w2)),
        (ids, waiting[1..].iter().map(|body| (*body).into()).collect())
    );
    assert_eq!(scene.notices("T-1"), 1);
    scene.nobody_blamed(w1, "T-1").await;
    scene.nobody_blamed(w2, "T-2").await;
    scene.end_as_it_is([pane, other]).await;
}

/// BC-A11, with the three messages written only after the loss, to a worker long at rest and due
/// to be told of each at once, as it was of one before. It is the loss alone that holds them:
/// another worker, in the same state and written to after it, is told while the loss has still to
/// settle, and so before its notice and before the board may end the terminal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eof_while_idle_holds_what_comes_after() {
    let mut scene = Scene::new().await;
    let mut workers = Vec::new();
    for (name, task) in [("w1", "T-1"), ("w2", "T-2")] {
        let (member, mut pane) = scene.worker(name, task, "for this one").await;
        let mut child = pane.ready_child(&mut scene, &[]).await;
        pane.idles(&mut scene).await;
        pane.turn_begins(&mut scene, member).await;
        assert!(child.read().await.done().contains("for this one"));
        // It waits for an answer, so the board has nothing to remind it of at the turn's end.
        child.ask().await.done();
        pane.turn_ends(&mut scene, member).await;
        // Waiting as it is, it is told of a message while its connection is well.
        scene.note(name, task, "message one").await;
        pane.turn_begins(&mut scene, member).await;
        assert!(child.read().await.done().contains("message one"));
        pane.turn_ends(&mut scene, member).await;
        workers.push((member, pane, child));
    }
    let [(w1, mut pane, child), (w2, mut other, mut sibling)] =
        <[_; 2]>::try_from(workers).unwrap_or_else(|_| panic!("two workers"));

    pane.end(child).await;
    scene.until_shown("it to be lost", link_is("T-1", BoardLinkState::Lost)).await;
    let waiting = ["message two", "message three", "message four"];
    for body in waiting {
        scene.note("w1", "T-1", body).await;
    }
    scene.note("w2", "T-2", "message two").await;
    other.told().await;
    pane.quiet(&scene).await;
    assert_eq!(scene.notices("T-1"), 0, "too slow to show a hold before the loss settled");

    scene.until_noticed("T-1", 1).await;
    // What the board does from here on is BC-11's: it may end the terminal to start it again.
    pane.quiet_or_gone(&scene).await;
    assert_eq!((pane.pointers, other.pointers), (2, 3));
    assert_eq!(scene.unread(w1), waiting);
    scene.nobody_blamed(w1, "T-1").await;
    other.turn_of_its_own(&mut scene, w2).await;
    assert!(sibling.read().await.done().contains("message two"));
    assert_eq!(scene.notices("T-2"), 0);
    scene.end_as_it_is([pane, other]).await;
}

/// BC-A17: a standing seat, here the Chief's, is told nothing while nothing waits for it, and
/// its board link is nobody's matter. Once something does, it has the one first attempt that a
/// worker has, and is told as any other after it has read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standing_seat_first_attempt_once() {
    let (mut scene, chief, mut pane) = Scene::with_chief("linked", "boss").await;
    pane.idles(&mut scene).await;
    let mut control = scene.control().await;
    pane.quiet(&scene).await;
    assert!(scene.links().await.is_empty());

    scene.person(&["say", "boss", "the first words"]).await;
    pane.turn_begins(&mut scene, chief).await;
    assert_eq!(scene.links().await, [("boss".to_owned(), BoardLinkState::Connecting)]);
    pane.turn_ends(&mut scene, chief).await;
    scene.person(&["say", "boss", "the second words"]).await;
    control.told_again(&mut scene).await;
    let mut child = pane.ready_child(&mut scene, &[]).await;
    let more = scene.control().await;
    pane.quiet(&scene).await;
    assert_eq!(scene.links().await, [("boss".to_owned(), BoardLinkState::AwaitingReceipt)]);
    assert_eq!(scene.unread(chief), ["the first words", "the second words"]);

    pane.turn_of_its_own(&mut scene, chief).await;
    assert!(child.read().await.done().contains("the first words"));
    assert!(scene.links().await.is_empty());
    pane.turn_ends(&mut scene, chief).await;
    pane.turn_begins(&mut scene, chief).await;
    assert!(child.read().await.done().contains("the second words"));
    pane.quiet(&scene).await;
    assert_eq!(pane.pointers, 2);
    let said = scene.ledger.messages_of(scene.project).unwrap();
    assert!(!said.iter().any(|said| said.from == Party::Board), "{said:?}");
    pane.end(child).await;
    scene.end([pane, control.pane, more.pane]).await;
}

/// BC-A28: once it has read on a connection of its own, ready before its first line or after it,
/// a worker is told as any other: a message unread at a turn's end is told once more, a line that
/// began no turn is entered once more, and each message is read once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verified_idle_delivery_ordinary() {
    let mut scene = Scene::new().await;
    let (w1, mut pane) = scene.worker("w1", "T-1", "message one").await;
    let (w2, mut other) = scene.worker("w2", "T-2", "message one").await;
    let mut first = pane.ready_child(&mut scene, &[]).await;
    for (member, pane) in [(w1, &mut pane), (w2, &mut other)] {
        pane.idles(&mut scene).await;
        pane.turn_begins(&mut scene, member).await;
    }
    let mut after = other.ready_child(&mut scene, &[]).await;
    for (member, task, pane, child) in [(w1, "T-1", &mut pane, &mut first), (w2, "T-2", &mut other, &mut after)] {
        assert!(child.read().await.done().contains("message one"));
        for body in ["message two", "message three"] {
            scene.note(&task.replace("T-", "w"), task, body).await;
        }
        pane.turn_ends(&mut scene, member).await;
        // Not read in this turn, and in the next one.
        pane.turn_begins(&mut scene, member).await;
        pane.turn_ends(&mut scene, member).await;
        pane.turn_begins(&mut scene, member).await;
        assert!(child.read().await.done().contains("message two"));
        pane.turn_ends(&mut scene, member).await;
        // Its first Enter begins no turn.
        pane.told().await;
        pane.typed(b"\r").await;
        pane.turn_of_its_own(&mut scene, member).await;
        assert!(child.read().await.done().contains("message three"));
        pane.quiet(&scene).await;
        assert_eq!((pane.pointers, scene.notices(task)), (4, 0), "{task}");
        assert!(scene.unread(member).is_empty());
        scene.nobody_blamed(member, task).await;
    }
    assert!(scene.links().await.is_empty());
    pane.end(first).await;
    other.end(after).await;
    scene.end([pane, other]).await;
}

/// BC-A30's case: a verified worker whose task has five messages, the first of them read in its
/// first turn, and its second turn begun by the line for the second. Its agent's words at the end
/// of the first turn are `said`. Beside it is a worker in a turn of its own, whose connection
/// cannot be made again: it would be seen at once if the one it has were touched.
struct Five {
    scene: Scene,
    w1: i64,
    pane: Pane,
    child: Child,
    sibling: (i64, Pane, Child),
    /// As its second turn began.
    before: Kept,
    said: Option<&'static str>,
}

const FIVE: [&str; 5] = ["message one", "message two", "message three", "message four", "message five"];

impl Five {
    async fn second_turn(said: Option<&'static str>) -> Self {
        let mut scene = Scene::new().await;
        let (w1, mut pane) = scene.worker("w1", "T-1", FIVE[0]).await;
        let (w2, mut other) = scene.worker("w2", "T-2", "for the sibling").await;
        let mut child = pane.ready_child(&mut scene, &[]).await;
        let sibling = other.ready_child(&mut scene, &[]).await;
        sibling.cut_off();
        for body in &FIVE[1..] {
            scene.note("w1", "T-1", body).await;
        }
        other.idles(&mut scene).await;
        other.turn_begins(&mut scene, w2).await;
        pane.idles(&mut scene).await;
        pane.turn_begins(&mut scene, w1).await;
        assert!(child.read().await.done().contains(FIVE[0]));
        pane.turn_ends_saying(&mut scene, w1, said).await;
        // Told of the second: the board has done with the first turn's end.
        pane.turn_begins(&mut scene, w1).await;
        let before = scene.kept();
        let five = Self { scene, w1, pane, child, sibling: (w2, other, sibling), before, said };
        five.as_before(1).await;
        assert!(five.scene.links().await.is_empty());
        five
    }

    /// `read` of the five are read, the others wait in their order, and nothing else came of it.
    async fn as_before(&self, read: usize) {
        assert_eq!(self.scene.unread(self.w1), FIVE[read..]);
        let receipts: Vec<_> = self.messages().into_iter().filter_map(|said| said.read_at_ms).collect();
        assert_eq!(receipts.len(), read);
        assert!(receipts.is_sorted(), "{receipts:?}");
        assert_eq!(self.scene.ledger.task(1).unwrap().unwrap().said.as_deref(), self.said);
        for (member, task) in [(self.w1, "T-1"), (self.sibling.0, "T-2")] {
            self.scene.nobody_blamed(member, task).await;
            assert!(self.scene.ledger.unanswered_questions_from(member).unwrap().is_empty());
        }
        assert_eq!(self.scene.notices("T-2"), 0);
    }

    fn messages(&self) -> Vec<Message> {
        let mut messages = self.scene.ledger.messages_of(self.scene.project).unwrap();
        messages.retain(|message| message.to == Party::Member(self.w1));
        messages
    }

    /// The host out of the child's reach, and then its line ended, before its read: the read, and
    /// the question after it, each fail, saying that the outcome is not known, and nothing comes
    /// of them. Then its turn ends, with words of its own. Gives when the line was still there.
    async fn second_read_fails(&mut self) -> Instant {
        let Self { scene, w1, pane, child, before, .. } = self;
        child.cut_off();
        let still_there = Instant::now();
        scene.cut_line(child).await;
        let lost = [("w1 T-1".to_owned(), BoardLinkState::Lost, BoardLinkAction::PersonInspect)];
        assert_eq!(scene.links_to_do().await, lost);
        for answer in [child.read().await, child.ask().await] {
            let said = answer.failed("HOST_UNAVAILABLE");
            assert!(said.contains(NOT_KNOWN), "{said}");
        }
        assert_eq!(scene.kept(), *before);
        pane.quiet(scene).await;
        pane.turn_ends_saying(scene, *w1, Some("words of the turn that failed")).await;
        let w1_at = before.members.iter().position(|member| member.id == *w1).unwrap();
        before.turns[w1_at] = None;
        assert_eq!(scene.kept(), *before);
        let (w2, _, sibling) = &mut self.sibling;
        assert!(sibling.looks().await.contains("w2"));
        assert_eq!(scene.unread(*w2), ["T-2: Paint it\n\nfor the sibling"]);
        still_there
    }

    /// The host within reach again: the same child connects anew as it only looks, within the
    /// time a loss has to settle, and everything after goes on that one connection.
    async fn back_before_it_settles(&mut self, still_there: Instant) {
        let Self { scene, pane, child, .. } = self;
        pane.quiet(scene).await;
        assert_eq!(scene.links().await, [("w1 T-1".to_owned(), BoardLinkState::Lost)]);
        child.let_back(&scene.host.socket);
        child.looks().await;
        let took = still_there.elapsed();
        assert!(took < LOST_SETTLES, "lost for up to {took:?}: too slow to show a loss that did not settle");
        child.cut_off();
        assert!(scene.links().await.is_empty());
        self.as_before(1).await;
        assert_eq!(self.scene.notices("T-1"), 0);
    }

    /// The line for the next message in its order (`FIVE[read]`) is typed, its turn begins, and
    /// the read is of that one.
    async fn next_is_read(&mut self, read: usize) -> String {
        self.pane.turn_begins(&mut self.scene, self.w1).await;
        self.as_before(read).await;
        let text = self.child.read().await.done();
        assert!(text.contains(FIVE[read]), "{text}");
        self.as_before(read + 1).await;
        text
    }

    /// The board's lines, the calls for the inbox, the messages read, the notices of the board
    /// link, and everything else the board told the person of it.
    async fn counts(&mut self) -> (usize, usize, usize, usize, usize) {
        self.pane.quiet_or_gone(&self.scene).await;
        let read = self.messages().iter().filter(|message| message.read_at_ms.is_some()).count();
        let (notices, others) = self.scene.board_said("T-1");
        (self.pane.pointers, self.child.reads, read, notices.len(), others.len())
    }

    async fn end(self) {
        self.end_with([]).await;
    }

    async fn end_with(self, more: impl IntoIterator<Item = Pane>) {
        let Self { scene, mut pane, child, sibling: (_, mut other, sibling), .. } = self;
        pane.end(child).await;
        other.end(sibling).await;
        scene.end([pane, other].into_iter().chain(more)).await;
    }
}

/// BC-A30 R, with or without words of the agent's in its first turn.
async fn failed_second_read_then_back(said: Option<&'static str>) {
    let mut five = Five::second_turn(said).await;
    let still_there = five.second_read_fails().await;
    five.back_before_it_settles(still_there).await;

    for (read, body) in FIVE.iter().enumerate().skip(1) {
        // The line for the second again is typed only once the board has done with the failed
        // turn's end: its words are kept nowhere, and nobody is blamed for it.
        let first = five.next_is_read(read).await;
        if read == 1 {
            let kept = five.scene.kept();
            let again = five.child.read().await.done();
            assert!(again.contains(body) && again.contains("given again"), "{again}");
            assert!(!first.contains("given again"), "{first}");
            assert_eq!(five.scene.kept(), kept);
            // Proven anew: its pass is nobody else's still.
            let mut outsider = Outsider::ready(&mut five.scene, &five.pane.launch).await;
            outsider.child.read().await.failed("PEER_UNVERIFIED");
            outsider.end().await;
        }
        if read + 1 < FIVE.len() {
            five.pane.turn_ends_saying(&mut five.scene, five.w1, Some("later words")).await;
            five.said = five.said.or(Some("later words"));
        }
    }
    assert_eq!(five.counts().await, (6, 7, 5, 0, 0));
    assert!(five.scene.links().await.is_empty());

    // Its sibling was told once, and reads what it was told of on the line it always had.
    let (w2, mut other, mut sibling) = five.sibling;
    other.quiet(&five.scene).await;
    assert_eq!(other.pointers, 1);
    assert!(sibling.read().await.done().contains("for the sibling"));
    assert!(five.scene.unread(w2).is_empty());
    // The question that failed was not kept for later: the one asked now is the only one.
    five.child.ask().await.done();
    assert_eq!(five.scene.ledger.unanswered_questions_from(five.w1).unwrap().len(), 1);
    Five { sibling: (w2, other, sibling), ..five }.end().await;
}

/// BC-A30 R: a verified worker's second read fails, and it is back before its loss settles. Its
/// board holds everything meanwhile, then brings it the four that wait, each once, one a turn and
/// in order. Nobody is told of anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_second_read_holds_then_delivers_once() {
    failed_second_read_then_back(Some("words of the first turn")).await;
}

/// BC-A30 R, where the first turn had no words: those of the turn that failed are not taken for
/// them, and a later turn's are.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_second_read_leaves_no_words() {
    failed_second_read_then_back(None).await;
}

/// BC-A30 N: still lost as the loss settles. One notice goes to whoever gave the task, and up to
/// then nothing is typed, though a worker whose turn ended later with nothing read was told again
/// meanwhile. What the board does after that (BC-11) is not looked at.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_second_read_still_lost_is_told_of_once() {
    let mut five = Five::second_turn(Some("words of the first turn")).await;
    let mut control = five.scene.control().await;
    five.before = five.scene.kept();
    five.second_read_fails().await;
    control.told_again(&mut five.scene).await;
    five.scene.until_noticed("T-1", 1).await;
    assert_eq!(five.counts().await, (2, 2, 1, 1, 0));
    five.as_before(1).await;
    let (notices, _) = five.scene.board_said("T-1");
    assert!(notices[0].starts_with("@w1 lost its board connection on T-1."), "{notices:?}");
    let Five { scene, pane, sibling: (_, other, _), .. } = five;
    scene.end_as_it_is([pane, other, control.pane]).await;
}

/// BC-A30 F: the line ends with the host in reach all along. The read is the first thing the
/// child is asked after that: it connects again by itself and takes its message once. The turn is
/// like any other, its agent's words too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_second_read_connects_again_by_itself() {
    let mut five = Five::second_turn(None).await;
    five.scene.cut_line(&five.child).await;
    assert_eq!(five.scene.links().await, [("w1 T-1".to_owned(), BoardLinkState::Lost)]);
    assert_eq!(five.scene.kept(), five.before);
    assert!(five.child.read().await.done().contains(FIVE[1]));
    assert!(five.scene.links().await.is_empty());
    five.child.cut_off();
    five.as_before(2).await;
    let kept = five.scene.kept();
    assert!(five.child.read().await.done().contains(FIVE[1]));
    assert_eq!(five.scene.kept(), kept);
    // The third call is that one, which brought nothing new.
    assert_eq!(five.counts().await, (2, 3, 2, 0, 0));

    five.pane.turn_ends_saying(&mut five.scene, five.w1, Some("words of the second turn")).await;
    five.said = Some("words of the second turn");
    five.next_is_read(2).await;
    assert_eq!(five.counts().await, (3, 4, 3, 0, 0));
    five.end().await;
}

/// How a worker comes to leave two messages of the board's lines unread.
#[derive(Clone, Copy)]
enum Misses {
    /// BC-A30 H: nothing happens to its connection.
    Plainly,
    /// BC-A30 S: a newer child has its terminal, and the older one is asked.
    AsReplaced,
    /// BC-A30 M: its second turn's read failed, and it is back since.
    OnceBack,
}

/// Two turns end with the second message unread: it is told again after the first, and whoever
/// gave the task is told once after the second, and once more as it is read after all.
async fn two_misses(how: Misses) -> (usize, usize, usize, usize, usize) {
    let mut five = Five::second_turn(Some("words of the first turn")).await;
    let mut older = None;
    match how {
        Misses::Plainly => {}
        Misses::AsReplaced => {
            let newer = replaced(&mut five).await;
            older = Some(std::mem::replace(&mut five.child, newer));
        }
        Misses::OnceBack => {
            let still_there = five.second_read_fails().await;
            five.back_before_it_settles(still_there).await;
            five.pane.turn_begins(&mut five.scene, five.w1).await;
        }
    }
    five.pane.turn_ends(&mut five.scene, five.w1).await;
    five.pane.turn_begins(&mut five.scene, five.w1).await;
    five.as_before(1).await;
    assert_eq!(five.scene.notices("T-1"), 0);
    five.pane.turn_ends(&mut five.scene, five.w1).await;
    let project = five.scene.project;
    let told = |ledger: &Ledger| ledger.messages_of(project).unwrap().iter().any(|said| said.said_unreached);
    five.scene.until("the person to be told", told).await;
    let control = five.scene.control().await;
    let counts = five.counts().await;
    let (_, others) = five.scene.board_said("T-1");
    assert!(others[0].contains(Hold::ToldNotRead.reason()), "{others:?}");

    five.pane.turn_of_its_own(&mut five.scene, five.w1).await;
    assert!(five.child.read().await.done().contains(FIVE[1]));
    assert_eq!(five.scene.unread(five.w1), FIVE[2..]);
    let (notices, others) = five.scene.board_said("T-1");
    assert_eq!((notices.len(), others.len()), (0, 2));
    assert!(others[1].contains("earlier alert is resolved"), "{others:?}");
    five.pane.quiet(&five.scene).await;
    if let Some(older) = older {
        five.pane.end(older).await;
    }
    five.end_with([control.pane]).await;
    counts
}

/// A newer child has `five`'s terminal, and the older one's calls are refused as just that: they
/// are no loss, and the board does not change. Gives the newer.
async fn replaced(five: &mut Five) -> Child {
    let Five { scene, pane, child: older, before, .. } = five;
    let mut newer = pane.child(scene, &[]).await;
    newer.initialize().await;
    newer.initialized().await;
    for answer in [older.read().await, older.ask().await] {
        let said = answer.failed("CONNECTION_REPLACED");
        assert!(!said.contains(NOT_KNOWN), "{said}");
    }
    scene.cut_line(older).await;
    assert!(scene.links().await.is_empty());
    assert_eq!(scene.kept(), *before);
    pane.quiet(scene).await;
    // The calls that count from here on are the newer one's.
    newer.reads = 1;
    newer
}

/// BC-A30 M: a turn whose read failed for the connection is not the first of two misses: one line
/// more than without it, and the read that failed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_second_read_is_no_miss() {
    assert_eq!(two_misses(Misses::OnceBack).await, (4, 2, 1, 0, 1));
}

/// BC-A30 H: what two misses are with nothing the matter.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_misses_are_told_of_once() {
    assert_eq!(two_misses(Misses::Plainly).await, (3, 1, 1, 0, 1));
}

/// BC-A30 S: they are no more and no less where an older child of the terminal was asked, and
/// refused as replaced.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_misses_of_a_replaced_child_are_told_of_once() {
    assert_eq!(two_misses(Misses::AsReplaced).await, (3, 1, 1, 0, 1));
}

/// BC-A30 H and S, read in time: in the turn it is told again for, and on the newer child.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_read_in_time_is_told_of_to_nobody() {
    let mut five = Five::second_turn(Some("words of the first turn")).await;
    five.pane.turn_ends(&mut five.scene, five.w1).await;
    five.next_is_read(1).await;
    assert_eq!(five.counts().await, (3, 2, 2, 0, 0));
    five.end().await;

    let mut five = Five::second_turn(Some("words of the first turn")).await;
    let newer = replaced(&mut five).await;
    let older = std::mem::replace(&mut five.child, newer);
    assert!(five.child.read().await.done().contains(FIVE[1]));
    five.as_before(2).await;
    five.pane.turn_ends(&mut five.scene, five.w1).await;
    five.next_is_read(2).await;
    assert_eq!(five.counts().await, (3, 3, 3, 0, 0));
    five.pane.end(older).await;
    five.end().await;
}

/// BC-A30 W: whoever gave the task writes to the worker while it is lost. Nothing is typed for
/// it, and once the worker is back it is brought in its place after those that waited.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_second_read_and_a_note_while_lost() {
    let mut five = Five::second_turn(Some("words of the first turn")).await;
    let still_there = five.second_read_fails().await;
    five.scene.note("w1", "T-1", "message six").await;
    let control = five.scene.control().await;
    five.pane.quiet(&five.scene).await;
    five.child.let_back(&five.scene.host.socket);
    five.child.looks().await;
    assert!(still_there.elapsed() < LOST_SETTLES, "too slow to show a loss that did not settle");
    let expected = [&FIVE[1..], &["message six"]].concat();
    for (at, body) in expected.iter().enumerate() {
        assert_eq!(five.scene.unread(five.w1), expected[at..]);
        five.pane.turn_begins(&mut five.scene, five.w1).await;
        assert!(five.child.read().await.done().contains(body));
        if at + 1 < expected.len() {
            five.pane.turn_ends(&mut five.scene, five.w1).await;
        }
    }
    five.scene.nobody_blamed(five.w1, "T-1").await;
    assert_eq!(five.counts().await, (7, 7, 6, 0, 0));
    five.end_with([control.pane]).await;
}

/// BC-A05: a board server that never proves its connection. It may not have been started, may
/// have said no more than `initialize`, may not reach the host, or may have reached one from
/// before a member had a connection of its own. Each worker was told once: its line is not entered
/// again, nor is it told again after a turn, and nobody is blamed or started in its place. Proven
/// late, it is sent nothing for it, until it has read by itself.
///
/// That it is Unverified in the end, with one notice, is a matter of the host's three minutes
/// alone, which nothing here waits for: `cf-host`'s `never_binds_unverified_once_ms` has them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn never_binds_unverified_once() {
    let mut scene = Scene::new().await;
    let mut workers = Vec::new();
    for at in 1..=4 {
        let (name, task) = (format!("w{at}"), format!("T-{at}"));
        let (member, mut pane) = scene.worker(&name, &task, &format!("brief {at}")).await;
        pane.idles(&mut scene).await;
        pane.told().await;
        workers.push((member, pane, task));
    }
    let mut children = Vec::new();
    let mut initialized_only = workers[1].1.child(&mut scene, &[]).await;
    initialized_only.initialize().await;
    children.push((1, initialized_only));
    let mut unreachable = workers[2].1.child(&mut scene, &[]).await;
    unreachable.cut_off();
    unreachable.initialize().await;
    unreachable.initialized().await;
    unreachable.read().await.failed("HOST_UNAVAILABLE");
    children.push((2, unreachable));
    let old = scene.scratch.join("old");
    let mut heard = old_host(&old);
    let given = [("CF4_SOCKET", Given::Word(old.to_str().unwrap()))];
    let mut of_old = workers[3].1.ready_child(&mut scene, &given).await;
    of_old.read().await.failed("HOST_UNSUPPORTED");
    children.push((3, of_old));

    let connecting = ["w1 T-1", "w2 T-2", "w3 T-3", "w4 T-4"].map(|name| (name.to_owned(), BoardLinkState::Connecting));
    assert_eq!(scene.links().await, connecting);
    // Told later than they were, and no turn begun by it either: entered again. Then a turn ended
    // later than theirs, with nothing read: told again.
    let mut control = scene.control().await;
    control.entered_again().await;
    for (member, pane, _) in &mut workers {
        pane.quiet(&scene).await;
        pane.turn_of_its_own(&mut scene, *member).await;
        pane.turn_ends(&mut scene, *member).await;
    }
    control.told_again(&mut scene).await;
    assert_eq!(scene.links().await, connecting);
    for (at, (member, pane, task)) in workers.iter_mut().enumerate() {
        pane.quiet(&scene).await;
        assert_eq!((pane.pointers, scene.notices(task)), (1, 0), "{task}");
        assert_eq!(scene.unread(*member), [format!("{task}: Paint it\n\nbrief {}", at + 1)]);
        scene.nobody_blamed(*member, task).await;
    }

    // Proven late, the first is sent nothing for it. What it reads in a turn of its own is its
    // receipt, and it is told of the next message as any other.
    let (w1, pane, _) = &mut workers[0];
    let mut late = pane.ready_child(&mut scene, &[]).await;
    scene.note("w1", "T-1", "a second message").await;
    let more = scene.control().await;
    pane.quiet(&scene).await;
    pane.turn_of_its_own(&mut scene, *w1).await;
    assert!(late.read().await.done().contains("brief 1"));
    pane.turn_ends(&mut scene, *w1).await;
    pane.turn_begins(&mut scene, *w1).await;
    assert!(late.read().await.done().contains("a second message"));
    pane.quiet(&scene).await;
    assert_eq!((pane.pointers, scene.notices("T-1")), (2, 0));
    assert_eq!(scene.links().await, connecting[1..]);
    pane.end(late).await;
    for (at, child) in children {
        workers[at].1.end(child).await;
    }
    assert_eq!(within("the old host's client to go", heard.recv()).await, None, "it was asked something");
    let panes = workers.into_iter().map(|(_, pane, _)| pane);
    scene.end(panes.chain([control.pane, more.pane])).await;
}
