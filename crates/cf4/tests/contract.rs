//! The contract every harness adapter is held to, run against a scripted stand-in: a real
//! host, real panes, real task copies and the real `cf4` command, with a small program in
//! place of the agent. No model is called.
//!
//! The stand-in reports its status the way all six harnesses do, and each time it is told it
//! has something to read it runs the next line of its steps file. It writes down every line
//! typed into it and everything a door handed it, whole, so a test can say what reached it. It comes with every door:
//! a typed line, a file handed in without a key being typed, and a command of its own that
//! hands a message in once the board knows its session.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_harness::{DeliveryDoor, Flag, Harness, LaunchFile, LaunchSpec, SeatLaunch, StatusSource};
use cf_host::{BoardConfig, HostClient, HostServer};
use cf_process::Program;
use cf_proto::{BoardReply, BoardView, HostRequest, HostResponse, TaskState};

const STANDIN: &str = r#"#!/bin/sh
# A scripted stand-in for a harness. $1 is its steps file: one command for each turn.
steps="$1"
# Where a step leaves what the agent says in its turn.
SAY="$steps.say"; export SAY
report() { printf '\033]7501;state=%s:app=standin\007' "$1"; }
# $1 says how the turn was started. The count of turns is kept beside the steps, so that a
# stand-in started again goes on where the last one stopped.
turn() {
  turn_no=$(cat "$steps.turn" 2>/dev/null || echo 0)
  turn_no=$((turn_no + 1))
  echo "$turn_no" > "$steps.turn"
  echo "$1" >> "$steps.how"
  report working
  step=$(sed -n "${turn_no}p" "$steps")
  if [ -n "$step" ]; then sh -c "$step"; fi
  # What the agent said in this turn, handed over whole as the turn ends.
  if [ -n "$STANDIN_SAID" ] && [ -f "$SAY" ]; then mv "$SAY" "$STANDIN_SAID"; fi
  if [ -n "$STANDIN_SAYS_WITH_REPORT" ] && [ -f "$SAY" ]; then
    # With the report itself, as its line of text.
    printf '\033]7501;state=done:app=standin:msg=%s\007' "$(base64 < "$SAY" | tr -d '\n')"
    rm -f "$SAY"
    return
  fi
  report done
}
# Takes what is typed, a line at a time.
typed_lines() {
  pending=""
  while IFS= read -r line; do
    echo "[$line]" >> "$steps.lines"
    if [ -n "$STANDIN_LOSES_ENTER" ] && [ ! -f "$steps.lost" ]; then
      # The text arrived and the Enter after it was not taken: it stays in the prompt.
      echo lost > "$steps.lost"; pending="$line"; continue
    fi
    # Enter on an empty prompt does nothing.
    if [ -z "$line" ] && [ -z "$pending" ]; then continue; fi
    pending=""; turn typed
  done
}
stty -echo 2>/dev/null
echo started >> "$steps.starts"
# The conversation it was started on, as a harness that keeps its conversations has it: a
# new one under a name, or an earlier one taken up by its name.
if [ -n "$STANDIN_CONVERSATION" ]; then echo "$STANDIN_CONVERSATION" >> "$steps.conversations"; fi
if [ -n "$STANDIN_DIES" ]; then
  # A harness that ends as soon as it starts: not installed properly, or not signed in.
  echo 'standin: cannot start'
  exit 1
fi
if [ -n "$STANDIN_SILENT" ]; then
  # A startup screen that reports nothing, like a trust or update chooser.
  printf 'Do you trust this folder? [y/N] '
  sleep 600
  exit 0
fi
report idle
if [ "$(sed -n 1p "$steps")" = '#deaf' ]; then
  # A terminal that is idle and takes nothing typed to it: no turn begins.
  sleep 600
  exit 0
fi
if [ -n "$STANDIN_BLIPS" ]; then
  # Codex at startup: idle, working for a moment with no turn run, idle again.
  report working
  sleep 0.3
  report idle
fi
if [ -n "$STANDIN_DOOR" ]; then
  while :; do
    if [ -f "$STANDIN_DOOR" ]; then
      # What was handed in is written down whole, one entry for each time.
      printf '[%s]\n' "$(cat "$STANDIN_DOOR")" >> "$steps.handed"; rm -f "$STANDIN_DOOR"; turn door
    fi
    sleep 0.05
  done
elif [ -n "$STANDIN_QUEUE" ]; then
  # A door that is a command of the harness's own: it leaves the message in this file.
  (
    while :; do
      if [ -f "$STANDIN_QUEUE" ]; then
        cat "$STANDIN_QUEUE" > "$steps.line"
        printf '[%s]\n' "$(cat "$STANDIN_QUEUE")" >> "$steps.handed"; rm -f "$STANDIN_QUEUE"; turn door
      fi
      sleep 0.05
    done
  ) &
  typed_lines
else
  typed_lines
fi
"#;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Door {
    TypedLine,
    File,
    /// A command of the harness's own, once its session is known; a typed line until then.
    Command,
}

/// How the stand-in behaves when it is started.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Start {
    Normal,
    /// Shows a question and reports nothing.
    Silent,
    /// Ends at once.
    Dies,
    /// Reports idle, working and idle again while it starts, with no turn run.
    Blips,
    /// Takes the first line typed into it and not the Enter that follows.
    LosesEnter,
    /// Ends at once when it is started to take a conversation up, as Claude Code does for
    /// a name it has no conversation for; started on a new one, it starts.
    CannotTakeUp,
}

struct Scripted {
    door: Door,
    start: Start,
    /// Whether the launch is taken to have handed the agent its place on the board.
    briefed: bool,
    /// Whether, and how, the stand-in hands over what the agent said as a turn ends: a
    /// step leaves its words in the file `$SAY` names.
    says: Says,
}

impl Scripted {
    /// As words, for a host that runs as a process of its own to be told which stand-in.
    fn words(&self) -> String {
        format!("{:?} {:?} {} {:?}", self.door, self.start, self.briefed, self.says)
    }

    fn from_words(words: &str) -> Self {
        let words: Vec<&str> = words.split(' ').collect();
        let [door, start, briefed, says] = words[..] else {
            panic!("not a stand-in: {words:?}");
        };
        Self {
            door: match door {
                "TypedLine" => Door::TypedLine,
                "File" => Door::File,
                "Command" => Door::Command,
                other => panic!("no such door: {other}"),
            },
            start: match start {
                "Normal" => Start::Normal,
                "Silent" => Start::Silent,
                "Dies" => Start::Dies,
                "Blips" => Start::Blips,
                "LosesEnter" => Start::LosesEnter,
                "CannotTakeUp" => Start::CannotTakeUp,
                other => panic!("no such start: {other}"),
            },
            briefed: briefed == "true",
            says: match says {
                "Nothing" => Says::Nothing,
                "InAFile" => Says::InAFile,
                "WithItsReport" => Says::WithItsReport,
                other => panic!("no such way of saying: {other}"),
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Says {
    Nothing,
    /// Left in a file as the turn ends, as Pi and Claude Code do.
    InAFile,
    /// Sent with its own report that the turn ended, as `agy` does.
    WithItsReport,
}

impl Harness for Scripted {
    fn id(&self) -> &'static str {
        "scripted"
    }

    fn program(&self) -> &'static str {
        "sh"
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, seat: &SeatLaunch<'_>) -> LaunchSpec {
        // A test can hold a launch half way: the board has decided to start the terminal,
        // and where, and has not started it yet.
        if let Some(root) = seat.launch_dir.ancestors().nth(3) {
            if root.join("hold-launch").exists() {
                std::fs::write(root.join("launch-under-way"), "").unwrap();
                wait(20, "the held launch to be let go", || root.join("release-launch").exists());
            }
        }
        let program = seat.launch_dir.join("standin.sh");
        let door_file = seat.launch_dir.join("door.txt");
        let mut env = seat.agent_env.to_vec();
        match self.start {
            Start::Normal => {}
            Start::Silent => env.push(("STANDIN_SILENT".to_owned(), "1".to_owned())),
            Start::Dies => env.push(("STANDIN_DIES".to_owned(), "1".to_owned())),
            Start::Blips => env.push(("STANDIN_BLIPS".to_owned(), "1".to_owned())),
            Start::LosesEnter => env.push(("STANDIN_LOSES_ENTER".to_owned(), "1".to_owned())),
            Start::CannotTakeUp => {
                if matches!(seat.conversation, Some(cf_harness::Conversation::TakeUp { .. })) {
                    env.push(("STANDIN_DIES".to_owned(), "1".to_owned()));
                }
            }
        }
        let door = match self.door {
            Door::TypedLine => DeliveryDoor::TypedLine { enter_after_ms: 50 },
            Door::File => {
                env.push((
                    "STANDIN_DOOR".to_owned(),
                    door_file.to_string_lossy().into_owned(),
                ));
                DeliveryDoor::File { path: door_file }
            }
            Door::Command => {
                // The stand-in's session is in a variable of its own, as Codex's is; the
                // agent's `cf4` is told which, and the board learns it from the first call.
                let queue = seat.launch_dir.join("queue-{session}.txt");
                env.push(("STANDIN_SESSION".to_owned(), "sess-1".to_owned()));
                env.push(("CF4_SESSION_FROM".to_owned(), "STANDIN_SESSION".to_owned()));
                env.push((
                    "STANDIN_QUEUE".to_owned(),
                    queue.to_string_lossy().replace("{session}", "sess-1"),
                ));
                DeliveryDoor::Command {
                    program: "/bin/sh".to_owned(),
                    args: vec![
                        "-c".to_owned(),
                        "printf %s \"$2\" > \"$1.partial\" && mv \"$1.partial\" \"$1\"".to_owned(),
                        "sh".to_owned(),
                        queue.to_string_lossy().into_owned(),
                        "{line}".to_owned(),
                    ],
                    enter_after_ms: 50,
                    taken_within_ms: 10_000,
                }
            }
        };
        let last_reply = match self.says {
            Says::Nothing => None,
            Says::InAFile => {
                let said = seat.launch_dir.join("said.txt");
                env.push(("STANDIN_SAID".to_owned(), said.to_string_lossy().into_owned()));
                Some(cf_harness::LastReply::File(said))
            }
            Says::WithItsReport => {
                env.push(("STANDIN_SAYS_WITH_REPORT".to_owned(), "1".to_owned()));
                Some(cf_harness::LastReply::WithReport)
            }
        };
        // It is started on the conversation it is asked for, and says which, as Claude Code
        // and Pi do with a name they are given.
        // With a door that is a command of its own it names its own session, as Codex does,
        // and the board hears the name from the agent's first call.
        let kept_as = match self.door {
            Door::Command => cf_harness::Named::FromTheAgent,
            Door::TypedLine | Door::File => cf_harness::Named::AsAsked,
        };
        let named = match seat.conversation {
            Some(cf_harness::Conversation::New { name }) => {
                env.push(("STANDIN_CONVERSATION".to_owned(), format!("new {name}")));
                kept_as
            }
            Some(cf_harness::Conversation::TakeUp { name }) => {
                env.push(("STANDIN_CONVERSATION".to_owned(), format!("taken up {name}")));
                kept_as
            }
            None => cf_harness::Named::NotKept,
        };
        let mut args = vec![program.to_string_lossy().into_owned()];
        // The person's own arguments for the seat: here, the seat's steps file.
        args.extend(seat.args.iter().cloned());
        LaunchSpec {
            conversation: named,
            program: "/bin/sh".to_owned(),
            args,
            env,
            files: vec![LaunchFile {
                path: program,
                contents: STANDIN.to_owned(),
            }],
            door,
            status: StatusSource { settle_ms: 100 },
            briefed: self.briefed,
            last_reply,
        }
    }
}

struct Host {
    socket: PathBuf,
    /// On a thread of this process: how it is asked to stop, and the thread.
    here: Option<(tokio::sync::watch::Sender<bool>, std::thread::JoinHandle<()>)>,
    /// A process of its own: its number, and the stand-in it runs. `None` once it is gone.
    apart: Option<(u32, String)>,
}

/// What a host needs to run a board in `root`.
fn board_config(root: &Path, harnesses: Vec<Arc<dyn Harness>>, env: Env) -> BoardConfig {
    BoardConfig {
        ledger_path: root.join("board.sqlite3"),
        copies_root: root.join("copies"),
        launches_root: root.join("launches"),
        cf4: PathBuf::from(env!("CARGO_BIN_EXE_cf4")),
        env,
        harnesses,
        leftovers: cf_host::Leftovers::End,
    }
}

/// The environment a scene's seats are started in: no harness of the person's is found.
fn scene_env(root: &Path) -> Env {
    Env::from_pairs([
        ("PATH", "/usr/bin:/bin:/usr/sbin:/sbin".into()),
        ("HOME", root.join("home").into_os_string()),
    ])
}

/// Whether a process is there.
fn is_running(pid: u32) -> bool {
    Program::new("kill")
        .args(["-0", &pid.to_string()])
        .output()
        .is_ok_and(|done| done.success())
}

/// The body of a host that runs as a process of its own: this test program, started again
/// by [`Host::apart`] with where to run. A test can kill such a host outright, as a crash
/// does, which a host on a thread of the test cannot be. Run by itself it does nothing.
#[test]
#[ignore = "the body of a host that other tests start as a process of its own"]
fn the_host_as_a_process_of_its_own() {
    let env = Env::from_process();
    let Some(root) = env.path("CF4_TEST_HOST_ROOT") else {
        return;
    };
    // The stand-in, by its words; or a real harness by its name ("real claude"), with the
    // person's own environment, as the app's host has it.
    let words = env.text("CF4_TEST_HOST_HARNESS").expect("which harness").to_owned();
    let (harness, seats_env): (Arc<dyn Harness>, Env) = match words.strip_prefix("real ") {
        Some(id) => (
            cf_harness::all()
                .into_iter()
                .find(|harness| harness.id() == id)
                .unwrap_or_else(|| panic!("no harness named {id}")),
            Env::from_process(),
        ),
        None => (Arc::new(Scripted::from_words(&words)), scene_env(&root)),
    };
    let mut config = board_config(&root, vec![harness], seats_env);
    // A test can have a host that only lists what a killed host's terminals left.
    if env.text("CF4_TEST_LEFTOVERS") == Some("list") {
        config.leftovers = cf_host::Leftovers::ListOnly;
    }
    let server = HostServer::new(root.join("host.sock")).with_board(config);
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            server.run().await.unwrap();
        });
}

impl Host {
    fn start(root: &Path, harness: Scripted) -> Self {
        Self::start_with(root, Arc::new(harness), scene_env(root))
    }

    /// A host that is a process of its own, as the app's is. It is this test program
    /// started again as [`the_host_as_a_process_of_its_own`], and belongs to nobody: when
    /// it is killed, nothing of the test is there to clean up after it, as after a crash.
    fn apart(root: &Path, harness: &Scripted) -> Self {
        Self::apart_as(root, &harness.words())
    }

    /// As [`Host::apart`], by the harness's words: the stand-in's, or "real <name>" for a
    /// real harness on the person's own login (a live test). A host started from inside a
    /// Claude Code session would hand that session's mark to its seats, and Claude Code
    /// saves no conversation then: the mark is left out, as it is for the app's own host.
    fn apart_as(root: &Path, words: &str) -> Self {
        Self::apart_with(root, words, false)
    }

    /// As [`Host::apart_as`]; with `only_lists`, a host that ends nothing of what a killed
    /// host's terminals left and says what it found. Said to that host alone, in its own
    /// environment: the hosts of other tests are started at the same time.
    fn apart_with(root: &Path, words: &str, only_lists: bool) -> Self {
        let socket = root.join("host.sock");
        let started = Program::new("/bin/sh")
            .args([
                "-c",
                "unset CLAUDE_CODE_CHILD_SESSION; \
                 \"$0\" the_host_as_a_process_of_its_own --exact --ignored --nocapture --test-threads=1 \
                 < /dev/null >> \"$1\" 2>&1 & echo $!",
            ])
            .args([std::env::current_exe().unwrap(), root.join("host.log")])
            .env("CF4_TEST_HOST_ROOT", root)
            .env("CF4_TEST_HOST_HARNESS", words)
            .env("CF4_TEST_LEFTOVERS", if only_lists { "list" } else { "end" })
            .output()
            .unwrap();
        let pid: u32 = String::from_utf8_lossy(&started.stdout)
            .trim()
            .parse()
            .unwrap_or_else(|_| panic!("the host was not started: {started:?}"));
        // The socket's file may be one a killed host left: the host is there when it answers.
        wait(20, "the host to answer", || {
            Program::new(env!("CARGO_BIN_EXE_cf4"))
                .args(["harnesses"])
                .env("CF4_SOCKET", &socket)
                .output()
                .is_ok_and(|done| done.success())
        });
        Self {
            socket,
            here: None,
            apart: Some((pid, words.to_owned())),
        }
    }

    /// Ends a host that is a process of its own as a crash does: at once, with nothing
    /// run on its way out.
    fn kill(&mut self) {
        let (pid, _) = self.apart.take().expect("only a host that is a process of its own is killed");
        let _ = Program::new("kill").args(["-9", &pid.to_string()]).output();
        wait(10, "the killed host to be gone", || !is_running(pid));
    }

    fn start_with(root: &Path, harness: Arc<dyn Harness>, env: Env) -> Self {
        Self::start_all(root, vec![harness], env)
    }

    /// A host that knows several harnesses: a real one beside the stand-in, say.
    fn start_all(root: &Path, harnesses: Vec<Arc<dyn Harness>>, env: Env) -> Self {
        let socket = root.join("host.sock");
        let server = HostServer::new(&socket).with_board(board_config(root, harnesses, env));
        let shutdown = server.shutdown_handle();
        let thread = std::thread::spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    server.run().await.unwrap();
                });
        });
        wait(5, "the host's socket", || socket.exists());
        Self {
            socket,
            here: Some((shutdown, thread)),
            apart: None,
        }
    }

    fn stop(&mut self) {
        if let Some((shutdown, thread)) = self.here.take() {
            let _ = shutdown.send(true);
            let _ = thread.join();
        }
        // A process of its own is asked to stop as the person asks it; one that does not
        // is ended, so that no test leaves a host behind.
        if let Some((pid, _)) = self.apart.take() {
            let _ = Program::new(env!("CARGO_BIN_EXE_cf4"))
                .args(["host", "stop"])
                .env("CF4_SOCKET", &self.socket)
                .output();
            let deadline = Instant::now() + Duration::from_secs(10);
            while is_running(pid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            if is_running(pid) {
                let _ = Program::new("kill").args(["-9", &pid.to_string()]).output();
            }
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop();
    }
}

fn wait(secs: u64, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let done = Program::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args.iter().copied())
        .cwd(dir)
        .output()
        .unwrap();
    assert!(
        done.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8_lossy(&done.stdout).into_owned()
}

/// One project in a temporary folder, with a host running its board.
struct Scene {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
    /// Where the stand-ins leave what they saw, outside every copy.
    out: PathBuf,
    host: Host,
    /// The repository the project is a worktree of, and its branch, when it is one.
    borrowed: Option<(PathBuf, String)>,
}

impl Drop for Scene {
    fn drop(&mut self) {
        let Some((repo, branch)) = self.borrowed.take() else {
            return;
        };
        // Everything the scene put into the repository it borrowed is taken out again.
        self.host.stop();
        let copy = self.root.join("copies/demo/T-1");
        let quiet = |args: &[&str]| {
            let _ = Program::new("git").args(args.iter().copied()).cwd(&repo).output();
        };
        // Only what this scene made: its two worktrees by their own paths, and the two
        // branches it checked were not there before it began.
        quiet(&["worktree", "remove", "--force", &copy.to_string_lossy()]);
        quiet(&["worktree", "remove", "--force", &self.project.to_string_lossy()]);
        quiet(&["branch", "-D", "cf4/T-1"]);
        quiet(&["branch", "-D", &branch]);
    }
}

impl Scene {
    fn new(door: Door) -> Self {
        Self::with(Scripted {
            door,
            start: Start::Normal,
            briefed: true,
            says: Says::Nothing,
        })
    }

    /// A scene whose stand-in hands over what the agent said as a turn ends.
    fn saying() -> Self {
        Self::with(Scripted {
            door: Door::TypedLine,
            start: Start::Normal,
            briefed: true,
            says: Says::InAFile,
        })
    }

    /// A scene whose stand-in sends what the agent said with its report of the turn's end.
    fn saying_with_its_report() -> Self {
        Self::with(Scripted {
            door: Door::TypedLine,
            start: Start::Normal,
            briefed: true,
            says: Says::WithItsReport,
        })
    }

    fn with(harness: Scripted) -> Self {
        Self::on(|root| Host::start(root, harness))
    }

    /// A scene whose host is a process of its own: it can be killed outright and opened
    /// again on the same store.
    fn apart() -> Self {
        let harness = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };
        Self::on(|root| Host::apart(root, &harness))
    }

    /// Kills the host as a crash does. The scene's folder, store and copies stay.
    fn kill_host(&mut self) {
        self.host.kill();
    }

    /// A new host, a process of its own, on the store the killed one left.
    fn open_again(&mut self, harness: &Scripted) {
        self.open_again_as(&harness.words());
    }

    fn open_again_as(&mut self, words: &str) {
        assert!(self.host.apart.is_none() && self.host.here.is_none(), "the host is still there");
        self.host = Host::apart_as(&self.root, words);
    }

    /// As [`Scene::open_again`], with a host that only lists what the killed one's
    /// terminals left.
    fn open_again_only_listing(&mut self, harness: &Scripted) {
        assert!(self.host.apart.is_none() && self.host.here.is_none(), "the host is still there");
        self.host = Host::apart_with(&self.root, &harness.words(), true);
    }

    fn on(host: impl FnOnce(&Path) -> Host) -> Self {
        Self::make(None, host)
    }

    /// With `worktree_of`, the project is a worktree of that repository, on a branch of its
    /// own, in the scene's temporary folder. Claude Code has no flag that trusts a folder for
    /// one launch; it trusts a worktree of a project its owner has trusted.
    fn make(worktree_of: Option<&Path>, host: impl FnOnce(&Path) -> Host) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let project = root.join("demo");
        let out = root.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let mut borrowed = None;
        match worktree_of {
            None => {
                std::fs::create_dir_all(&project).unwrap();
                git(&project, &["init", "-q", "-b", "main"]);
                std::fs::write(project.join("README.md"), "demo\n").unwrap();
                git(&project, &["add", "README.md"]);
                git(&project, &["commit", "-q", "-m", "start"]);
            }
            Some(repo) => {
                let branch = format!("cf4-live-{}", std::process::id());
                // The scene makes these two branches in the borrowed repository and deletes
                // them at its end. One that is there already is somebody's, and is left alone.
                for name in ["cf4/T-1", branch.as_str()] {
                    let there = Program::new("git")
                        .args(["rev-parse", "-q", "--verify", &format!("refs/heads/{name}")])
                        .cwd(repo)
                        .output()
                        .is_ok_and(|done| done.success());
                    assert!(!there, "{} already has a branch {name}; this test would use and delete it", repo.display());
                }
                let at = project.to_string_lossy().into_owned();
                git(repo, &["worktree", "add", "-q", "-b", &branch, &at, "HEAD"]);
                borrowed = Some((repo.to_path_buf(), branch));
            }
        }
        let host = host(&root);
        let scene = Self {
            _tmp: tmp,
            root,
            project,
            out,
            host,
            borrowed,
        };
        scene.cf4(&["project", "add"]);
        scene
    }

    /// Runs the real `cf4` as the person, in the project's folder.
    fn cf4_raw(&self, args: &[&str]) -> (bool, String, String) {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(args.iter().copied())
            .cwd(&self.project)
            .env("CF4_SOCKET", &self.host.socket)
            .output()
            .unwrap();
        (
            done.success(),
            String::from_utf8_lossy(&done.stdout).into_owned(),
            String::from_utf8_lossy(&done.stderr).into_owned(),
        )
    }

    fn cf4(&self, args: &[&str]) -> String {
        let (ok, out, err) = self.cf4_raw(args);
        assert!(ok, "cf4 {args:?} failed: {err}");
        out
    }

    /// The person looks at a task's changes and accepts it: accept merges what was shown.
    fn accept(&self, id: &str) -> String {
        let _ = self.cf4_raw(&["task", "diff", id]);
        self.cf4(&["task", "accept", id])
    }

    /// As [`Scene::accept`], with the answer as it came, refused or not.
    fn accept_raw(&self, id: &str) -> (bool, String, String) {
        let _ = self.cf4_raw(&["task", "diff", id]);
        self.cf4_raw(&["task", "accept", id])
    }

    /// Adds a seat whose stand-in runs one of `steps` on each turn.
    fn seat(&self, name: &str, role: &str, steps: &[&str]) {
        let file = self.root.join(format!("{name}.steps"));
        std::fs::write(&file, steps.join("\n") + "\n").unwrap();
        self.cf4(&[
            "seat",
            "add",
            name,
            "--role",
            role,
            "--harness",
            "scripted",
            "--",
            &file.to_string_lossy(),
        ]);
    }

    fn board(&self) -> BoardView {
        let text = self.cf4(&["--json", "board"]);
        match serde_json::from_str::<BoardReply>(&text).unwrap() {
            BoardReply::Board { board } => board,
            other => panic!("{other:?}"),
        }
    }

    fn task_state(&self, id: &str) -> Option<TaskState> {
        self.board()
            .tasks
            .iter()
            .find(|task| task.id == id)
            .map(|task| task.state)
    }

    fn wait_task(&self, id: &str, state: TaskState) {
        self.wait_task_for(30, id, state);
    }

    fn wait_task_for(&self, secs: u64, id: &str, state: TaskState) {
        wait(secs, &format!("{id} to be {state:?}"), || {
            self.task_state(id) == Some(state)
        });
    }

    /// As [`Scene::wait_task_for`], for a real harness: when the time is up, the board and
    /// the seat's terminal are shown, since nothing else says where a real agent stopped.
    fn wait_live(&self, secs: u64, id: &str, state: TaskState) {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while self.task_state(id) != Some(state) {
            if Instant::now() >= deadline {
                let (_, board, _) = self.cf4_raw(&["board"]);
                let (_, screen, why) = self.cf4_raw(&["screen", "w1"]);
                panic!("timed out waiting for {id} to be {state:?}\n{board}\n{screen}{why}");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn out(&self, name: &str) -> String {
        std::fs::read_to_string(self.out.join(name)).unwrap_or_default()
    }

    fn o(&self, name: &str) -> String {
        self.out.join(name).to_string_lossy().into_owned()
    }
}

/// The whole loop, with nobody at the command line after the first message: the person
/// writes to the Chief, the Chief writes a task and gives it to a worker, the worker does it
/// in its own copy and reports, the Chief accepts, and the work is merged.
fn a_chief_and_a_worker_finish_a_task(door: Door) {
    let scene = Scene::new(door);
    scene.seat(
        "chief",
        "chief",
        &[
            "cf4 inbox && cf4 task new 'Say hi' --brief 'Write hi into hello.txt.' --to w1",
            // Accepts the moment it is told, while the worker's turn is still ending.
            "cf4 inbox && cf4 task diff T-1 > /dev/null && cf4 task accept T-1",
        ],
    );
    let seen = scene.o("worker-inbox.txt");
    scene.seat(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > {seen} && pwd > {} && echo hi > hello.txt && cf4 task finish 'hello.txt says hi' && sleep 1.5",
            scene.o("worker-cwd.txt")
        )],
    );

    scene.cf4(&["say", "chief", "Please get hello.txt written."]);
    scene.wait_task("T-1", TaskState::Finished);

    // The receipt: the worker read its task through `cf4 inbox`, and was told what to do next.
    let read = scene.out("worker-inbox.txt");
    assert!(read.contains("task from chief · T-1"), "{read}");
    assert!(read.contains("T-1: Say hi"), "{read}");
    assert!(read.contains("Write hi into hello.txt."), "{read}");
    assert!(read.contains("cf4 task finish"), "{read}");

    // The worker worked in its own copy, not in the project's folder.
    let copy = scene.root.join("copies").join("demo").join("T-1");
    assert_eq!(scene.out("worker-cwd.txt").trim(), copy.to_string_lossy());

    // The work is merged, and the project's folder holds nothing else that is new.
    assert_eq!(
        std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(),
        "hi\n"
    );
    // It landed as one commit of the board's, named for the task, which says which work
    // of the copy it is; the copy's own commits are not in the project's history.
    let landed = git(&scene.project, &["log", "-1", "--format=%s%n%b"]);
    assert!(landed.starts_with("T-1: ") && landed.contains("Cf4-Work: "), "{landed}");
    assert_eq!(git(&scene.project, &["log", "--merges", "--oneline"]), "");
    assert_eq!(git(&scene.project, &["status", "--porcelain"]), "");

    // Cleanup: the copy is gone, the worker's pane is gone, and nothing is left unread.
    // (The task is written down as finished before its copy is cleaned up, so the board's
    // line for the copy goes a moment after the task shows as finished.)
    // The limit is a guard and no measure: on a busy machine, ending the worker's
    // terminal and removing the folder took longer than five seconds.
    wait(30, "the copy to be removed", || !copy.exists() && scene.board().tasks[0].copy.is_none());
    let board = scene.board();
    let worker = board.seats.iter().find(|seat| seat.name == "w1").unwrap();
    assert!(worker.status.is_none(), "{worker:?}");
    for seat in &board.seats {
        assert_eq!(seat.unread, 0, "{seat:?}");
    }
    let task = &board.tasks[0];
    assert_eq!(task.result.as_deref(), Some("hello.txt says hi"));
    assert!(task.copy.is_none());

    // Everything that went into each terminal, in full: the board's one line each time, by
    // the way this harness takes it, and nothing else. A typed line is one line and not two
    // on top of each other; a door's file holds the line and no more.
    let read = |name: &str| std::fs::read_to_string(scene.root.join(name)).unwrap_or_default();
    let one_line = "[Read your board inbox with cf4 inbox.]\n";
    for (seat, times) in [("chief", 2), ("w1", 1)] {
        let (typed, handed) = (read(&format!("{seat}.steps.lines")), read(&format!("{seat}.steps.handed")));
        match door {
            Door::TypedLine => {
                assert_eq!(typed, one_line.repeat(times), "{seat}");
                assert_eq!(handed, "", "{seat}");
            }
            Door::File | Door::Command => {
                assert_eq!(handed, one_line.repeat(times), "{seat}");
                assert_eq!(typed, "", "{seat}");
            }
        }
    }
}

#[test]
fn a_chief_and_a_worker_finish_a_task_through_a_typed_line() {
    a_chief_and_a_worker_finish_a_task(Door::TypedLine);
}

#[test]
fn a_chief_and_a_worker_finish_a_task_through_the_harnesss_own_door() {
    a_chief_and_a_worker_finish_a_task(Door::File);
}

#[test]
fn a_turn_that_ends_with_the_task_unfinished_is_nudged_and_the_mcp_server_finishes_it() {
    let scene = Scene::new(Door::TypedLine);
    let finish = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"inbox_read","arguments":{}}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"task_finish","arguments":{"result":"finished through MCP"}}}"#;
    let requests = scene.root.join("mcp-requests.jsonl");
    std::fs::write(&requests, format!("{finish}\n")).unwrap();
    scene.seat(
        "w1",
        "worker",
        &[
            // Reads the task and stops there.
            "cf4 inbox > /dev/null",
            // Told once that it is not finished; this time it reads and finishes through MCP.
            &format!("cf4 mcp < {} > {}", requests.display(), scene.o("mcp.jsonl")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    let answers = scene.out("mcp.jsonl");
    let mut lines = answers.lines();
    let read: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    let nudge = read["result"]["content"][0]["text"].as_str().unwrap();
    assert!(nudge.contains("nudge from board"), "{nudge}");
    assert!(nudge.contains("T-1 is not finished"), "{nudge}");
    let done: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(done["result"]["isError"], false, "{done}");
    assert_eq!(
        scene.board().tasks[0].result.as_deref(),
        Some("finished through MCP")
    );

    // With no Chief, the result is the person's to read.
    let mine = scene.cf4(&["inbox"]);
    assert!(mine.contains("T-1 is done: finished through MCP"), "{mine}");
}

#[test]
fn a_question_goes_up_its_answer_comes_back_and_the_person_accepts() {
    let scene = Scene::new(Door::File);
    scene.seat(
        "chief",
        "chief",
        &[
            &format!("cf4 inbox > {} && cf4 answer m-2 'Use hi.'", scene.o("question.txt")),
            "cf4 inbox > /dev/null",
        ],
    );
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null && cf4 ask 'Which greeting?'",
            &format!(
                "cf4 inbox > {} && echo hi > hello.txt && cf4 task finish 'used hi'",
                scene.o("answer.txt")
            ),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    let question = scene.out("question.txt");
    assert!(question.contains("question from w1 · T-1"), "{question}");
    assert!(question.contains("Which greeting?"), "{question}");
    assert!(question.contains("cf4 answer m-2"), "{question}");
    let answer = scene.out("answer.txt");
    assert!(answer.contains("answer from chief · T-1 · answers m-2"), "{answer}");
    assert!(answer.contains("Use hi."), "{answer}");

    // What the task changed, and only that: nothing else was put into the copy.
    let diff = scene.cf4(&["task", "diff", "T-1"]);
    assert!(diff.starts_with("T-1 changed 1 file(s):"), "{diff}");
    assert!(diff.contains("hello.txt"), "{diff}");

    let merged = scene.accept("T-1");
    assert!(merged.contains("T-1 is merged into the project"), "{merged}");
    assert!(merged.contains("Its copy is removed."), "{merged}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
    assert!(scene.project.join("hello.txt").exists());
}

#[test]
fn a_draft_in_the_terminal_holds_the_boards_line_until_it_is_sent() {
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null",
            // Its first turn ended with the task unfinished: it reads the board's nudge.
            &format!("cf4 inbox > /dev/null && touch {}", scene.o("nudge-read")),
            // The person's own line arrives: the harness takes it as a turn.
            &format!("touch {}", scene.o("draft-was-sent")),
            &format!("cf4 inbox > {}", scene.o("after-draft.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    let pane = || {
        let board = scene.board();
        let seat = board.seats.into_iter().find(|seat| seat.name == "w1").unwrap();
        (seat.pane_id.clone(), seat)
    };
    wait(15, "the seat to be idle with nothing left to read", || {
        scene.out.join("nudge-read").exists()
            && pane().1.status.is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    let (pane_id, _) = pane();
    let pane_id = pane_id.unwrap();

    // The person types half a message into the worker's terminal, and does not send it.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let typed = |text: &[u8]| {
        use base64::Engine as _;
        let request = HostRequest::PaneInput {
            pane_id: pane_id.clone(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(text),
        };
        runtime.block_on(async {
            let (client, _) = HostClient::connect(&scene.host.socket, "the person's window")
                .await
                .unwrap();
            assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
        });
    };
    typed(b"my half typed message");

    // A message for the seat is held, and the board says why.
    scene.cf4(&["say", "w1", "One more thing."]);
    wait(10, "the message to be held", || {
        pane().1.held.is_some_and(|why| why.starts_with("you have unsent text in its terminal"))
    });
    std::thread::sleep(Duration::from_millis(1200));
    assert!(!scene.out.join("draft-was-sent").exists());
    assert!(!scene.out.join("after-draft.txt").exists());
    let shown = scene.cf4(&["board"]);
    assert!(shown.contains("held: you have unsent text in its terminal"), "{shown}");

    // The person sends the draft. Only then is the seat told, and it reads what was held.
    typed(b"\r");
    wait(15, "the held message to be read", || {
        scene.out("after-draft.txt").contains("One more thing.")
    });
    assert!(scene.out.join("draft-was-sent").exists());
}

#[test]
fn a_seat_the_person_stopped_is_not_started_until_they_start_it_again() {
    let mut scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null",
            &format!("cf4 inbox > /dev/null && touch {}", scene.o("nudge-read")),
            &format!("cf4 inbox > {}", scene.o("after-start.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    let seat = |scene: &Scene| scene.board().seats.into_iter().find(|seat| seat.name == "w1").unwrap();
    wait(15, "the seat to be idle with nothing left to read", || {
        scene.out.join("nudge-read").exists()
            && seat(&scene).status.is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });

    // The person stops it: its terminal is ended, and the board says it is stopped.
    let said = scene.cf4(&["seat", "stop", "w1"]);
    assert!(said.contains("w1 is stopped"), "{said}");
    wait(10, "its terminal to be ended", || !seat(&scene).running);
    assert!(seat(&scene).stopped);

    // A message for it waits. No terminal is started for it, and the board says why.
    scene.cf4(&["say", "w1", "One more thing."]);
    std::thread::sleep(Duration::from_millis(1500));
    let now = seat(&scene);
    assert!(!now.running, "a stopped seat was started for a message");
    assert_eq!(now.held.as_deref(), Some("you stopped it; start it again with: cf4 seat start w1"));
    assert!(scene.cf4(&["board"]).contains("  w1  worker  scripted  stopped"), "{}", scene.cf4(&["board"]));

    // It stays stopped when the host is started again on the same store.
    scene.host.stop();
    scene.host = Host::start(
        &scene.root,
        Scripted {
            door: Door::TypedLine,
            start: Start::Normal,
            briefed: true,
            says: Says::Nothing,
        },
    );
    std::thread::sleep(Duration::from_millis(1500));
    let now = seat(&scene);
    assert!(now.stopped && !now.running, "{now:?}");

    // Started again by the person, it reads what waited.
    let said = scene.cf4(&["seat", "start", "w1"]);
    assert!(said.contains("w1 is started"), "{said}");
    wait(15, "the message that waited to be read", || {
        scene.out("after-start.txt").contains("One more thing.")
    });
    assert!(!seat(&scene).stopped);

    // A seat that is not there cannot be stopped.
    let (ok, _, why) = scene.cf4_raw(&["seat", "stop", "w9"]);
    assert!(!ok);
    assert!(why.contains("no seat named w9"), "{why}");
}

#[test]
fn each_change_of_the_board_is_announced_with_a_number_that_counts_up() {
    // A window keeps the board it shows up to date by these: each says which board and
    // carries a number, and the board as asked for says which number it is as of. A board
    // as of an older number than the last one announced is out of date.
    let scene = Scene::new(Door::TypedLine);
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null"]);
    let before = scene.board().change;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (client, _) = runtime.block_on(async {
        HostClient::connect(&scene.host.socket, "the person's window").await.unwrap()
    });
    let mut events = client.subscribe();

    scene.cf4(&["task", "new", "One"]);
    scene.cf4(&["task", "new", "Two"]);
    let after = scene.board();
    assert!(after.change > before, "{} then {}", before, after.change);

    let mut announced = Vec::new();
    runtime.block_on(async {
        let until = tokio::time::Instant::now() + Duration::from_millis(500);
        while let Ok(Ok(event)) = tokio::time::timeout_at(until, events.recv()).await {
            if let cf_proto::HostEvent::BoardChanged { project, change, .. } = event {
                assert_eq!(project, after.project.slug);
                announced.push(change);
            }
        }
    });
    assert!(announced.len() >= 2, "{announced:?}");
    assert!(announced.windows(2).all(|pair| pair[0] < pair[1]), "{announced:?}");
    assert!(announced.iter().all(|change| *change > before), "{announced:?}");
    // Asked for after the last announcement, the board is as of that number or a later one.
    let last = *announced.last().unwrap();
    assert!(scene.board().change >= last);
}

/// Asks the host one thing as the person, with no project named.
fn asked(scene: &Scene, call: cf_proto::BoardCall) -> HostResponse {
    asked_of(scene, None, call)
}

/// As the window asks about the project it shows.
fn asked_in(scene: &Scene, project: &str, call: cf_proto::BoardCall) -> HostResponse {
    asked_of(scene, Some(project.to_owned()), call)
}

fn asked_of(scene: &Scene, project: Option<String>, call: cf_proto::BoardCall) -> HostResponse {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "the person's window").await.unwrap();
        client
            .request(HostRequest::Board { seat: None, project, call, session: None })
            .await
            .unwrap()
    })
}

#[test]
fn a_project_is_renamed_and_described_and_is_still_found_by_its_short_name() {
    let scene = Scene::new(Door::TypedLine);
    let seen = scene.o("seat-board.json");
    scene.seat("chief", "chief", &[&format!("cf4 --json board > {seen}; cf4 inbox > /dev/null")]);

    assert_eq!(
        scene.cf4(&["project", "rename", "The", "demo"]),
        "demo is now The demo. Its short name for cf4 stays demo.\n"
    );
    assert_eq!(
        scene.cf4(&["project", "describe", "what it is for"]),
        "The description of The demo is saved.\n"
    );
    // Shown by its new name, and found by its short name from anywhere.
    let board = scene.board();
    assert_eq!((board.project.slug.as_str(), board.project.name.as_str()), ("demo", "The demo"));
    assert_eq!(board.project.description.as_deref(), Some("what it is for"));
    let elsewhere = Program::new(env!("CARGO_BIN_EXE_cf4"))
        .args(["--project", "demo", "board"])
        .cwd(&scene.root)
        .env("CF4_SOCKET", &scene.host.socket)
        .output()
        .unwrap();
    assert!(elsewhere.success());
    assert!(String::from_utf8_lossy(&elsewhere.stdout).starts_with("The demo ("));
    // The list has the short name, the name, the folder and what was written of it.
    let list = scene.cf4(&["project", "list"]);
    assert_eq!(list, format!("demo  The demo  {}  what it is for\n", scene.project.display()));

    // No seat is told what the person wrote of the project: not on its board, and not in
    // the list of projects.
    scene.cf4(&["say", "chief", "Look at the board."]);
    wait(10, "the Chief to have looked at its board", || {
        std::fs::read_to_string(&seen).is_ok_and(|text| text.contains("\"reply\""))
    });
    let theirs: BoardReply = serde_json::from_str(&std::fs::read_to_string(&seen).unwrap()).unwrap();
    let BoardReply::Board { board: theirs } = theirs else { panic!("{theirs:?}") };
    assert_eq!(theirs.project.name, "The demo");
    assert_eq!(theirs.project.description, None);

    // Left empty, the description is taken away; a name is refused when it is not one.
    assert_eq!(scene.cf4(&["project", "describe", ""]), "The demo has no description.\n");
    assert_eq!(scene.board().project.description, None);
    let (ok, _, why) = scene.cf4_raw(&["project", "rename", &"n".repeat(101)]);
    assert!(!ok && why.contains("at most 100 characters"), "{why}");
    assert_eq!(scene.board().project.name, "The demo");
}

#[test]
fn a_change_of_the_list_of_projects_is_announced_as_one() {
    // A window lists the projects, and asks for the list again when told it changed: a
    // project added, renamed or described. Any other change of a board is not one.
    let scene = Scene::new(Door::TypedLine);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (client, _) = runtime.block_on(async {
        HostClient::connect(&scene.host.socket, "the person's window").await.unwrap()
    });
    let mut events = client.subscribe();
    let mut heard = || {
        let mut all = Vec::new();
        runtime.block_on(async {
            let until = tokio::time::Instant::now() + Duration::from_millis(400);
            while let Ok(Ok(event)) = tokio::time::timeout_at(until, events.recv()).await {
                if let cf_proto::HostEvent::BoardChanged { listed, .. } = event {
                    all.push(listed);
                }
            }
        });
        all
    };

    scene.cf4(&["task", "new", "One"]);
    assert_eq!(heard(), [false]);
    scene.cf4(&["project", "rename", "Renamed"]);
    assert_eq!(heard(), [true]);
    scene.cf4(&["project", "describe", "said of it"]);
    assert_eq!(heard(), [true]);
    let other = scene.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    std::fs::write(other.join("README.md"), "other\n").unwrap();
    git(&other, &["add", "README.md"]);
    git(&other, &["commit", "-q", "-m", "start"]);
    scene.cf4(&["project", "add", &other.to_string_lossy()]);
    assert_eq!(heard(), [true]);
}

#[test]
fn a_seat_is_changed_and_runs_on_what_it_was_changed_to_from_its_next_start() {
    let scene = Scene::new(Door::TypedLine);
    let first = scene.o("first.txt");
    let second = scene.o("second.txt");
    scene.seat("w1", "worker", &[&format!("cf4 inbox > /dev/null; echo ran > {first}; cf4 task finish one")]);
    scene.cf4(&["task", "new", "One", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    assert!(std::path::Path::new(&first).exists());
    scene.accept("T-1");
    wait(10, "its terminal to be ended with its task", || !seat_shown(&scene, "w1").running);

    // What it runs on is said whole, as when it was added: here, another steps file.
    let steps = scene.root.join("w1-changed.steps");
    std::fs::write(&steps, format!("cf4 inbox > /dev/null; echo ran > {second}; cf4 task finish two\n")).unwrap();
    assert_eq!(
        scene.cf4(&["seat", "change", "w1", "--harness", "scripted", "--model", "small", "--", &steps.to_string_lossy()]),
        "w1 runs on scripted (small) from its next start.\n"
    );
    let now = seat_shown(&scene, "w1");
    assert_eq!((now.harness.as_str(), now.model.as_deref()), ("scripted", Some("small")));
    assert_eq!(now.args, [steps.to_string_lossy().into_owned()]);

    scene.cf4(&["task", "new", "Two", "--to", "w1"]);
    scene.wait_task("T-2", TaskState::Done);
    assert!(std::path::Path::new(&second).exists(), "its next terminal ran what it had before");

    // A harness this host does not know is refused, and the seat is as it was.
    let (ok, _, why) = scene.cf4_raw(&["seat", "change", "w1", "--harness", "nonesuch"]);
    assert!(!ok && why.contains("no harness is named"), "{why}");
    assert_eq!(seat_shown(&scene, "w1").harness, "scripted");
    let (ok, _, why) = scene.cf4_raw(&["seat", "change", "nobody", "--harness", "scripted"]);
    assert!(!ok && why.contains("no seat is named nobody"), "{why}");
}

#[test]
fn a_project_is_started_with_its_staff_and_its_chief_at_once_or_not_at_all() {
    let scene = Scene::new(Door::TypedLine);
    let folder = scene.root.join("fresh");
    std::fs::create_dir_all(&folder).unwrap();
    git(&folder, &["init", "-q", "-b", "main"]);
    std::fs::write(folder.join("README.md"), "fresh\n").unwrap();
    git(&folder, &["add", "README.md"]);
    git(&folder, &["commit", "-q", "-m", "start"]);
    let steps = scene.root.join("fresh.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null\n").unwrap();
    let seat = |name: &str, role: cf_proto::SeatRole, harness: &str| cf_proto::board::SeatSpec {
        name: name.to_owned(),
        role,
        harness: harness.to_owned(),
        model: None,
        args: vec![steps.to_string_lossy().into_owned()],
    };
    let start = |seats: Vec<cf_proto::board::SeatSpec>, dir: &Path| {
        asked(
            &scene,
            cf_proto::BoardCall::ProjectStart {
                dir: dir.to_string_lossy().into_owned(),
                name: Some("Fresh start".to_owned()),
                seats,
            },
        )
    };
    let projects = || scene.cf4(&["project", "list"]);
    let before = projects();

    // A seat that cannot be added, a harness the host does not know, a folder that is not a
    // repository: nothing is added.
    use cf_proto::SeatRole::{Chief, Worker};
    for refused in [
        start(vec![seat("chief", Chief, "scripted"), seat("Not Plain", Worker, "scripted")], &folder),
        start(vec![seat("chief", Chief, "nonesuch")], &folder),
        start(vec![seat("chief", Chief, "scripted")], &scene.root.join("out")),
    ] {
        assert!(matches!(refused, HostResponse::Error { .. }), "{refused:?}");
    }
    assert_eq!(projects(), before);

    // All of it: the project, its seats, and its Chief's terminal up with nothing sent to it.
    let started = start(vec![seat("chief", Chief, "scripted"), seat("w1", Worker, "scripted")], &folder);
    let HostResponse::Board { reply } = started else { panic!("{started:?}") };
    let BoardReply::ProjectStarted { project, chief_failed } = *reply else { panic!("{reply:?}") };
    assert_eq!((project.slug.as_str(), project.name.as_str()), ("fresh-start", "Fresh start"));
    assert_eq!(chief_failed, None);
    let board = || {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", "fresh-start", "--json", "board"])
            .cwd(&scene.root)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        match serde_json::from_slice::<BoardReply>(&done.stdout).unwrap() {
            BoardReply::Board { board } => board,
            other => panic!("{other:?}"),
        }
    };
    let seats = board().seats;
    assert_eq!(seats.iter().map(|seat| seat.name.as_str()).collect::<Vec<_>>(), ["chief", "w1"]);
    wait(10, "the Chief's terminal to be up", || {
        board().seats.iter().any(|seat| seat.name == "chief" && seat.running)
    });
    // A worker with no task has nowhere to work yet.
    assert!(!board().seats.iter().any(|seat| seat.name == "w1" && seat.running));

    // The same folder is not started a second time.
    let again = start(vec![seat("w2", Worker, "scripted")], &folder);
    let HostResponse::Error { message, .. } = again else { panic!("{again:?}") };
    assert!(message.contains("is a project already: Fresh start"), "{message}");
    assert_eq!(board().seats.len(), 2);
}

#[test]
fn the_harnesses_a_host_runs_are_listed_with_whether_each_is_installed() {
    let scene = Scene::new(Door::TypedLine);
    assert_eq!(scene.cf4(&["harnesses"]), "scripted  installed\n");
    let listed = asked(&scene, cf_proto::BoardCall::Harnesses);
    let HostResponse::Board { reply } = listed else { panic!("{listed:?}") };
    assert_eq!(
        *reply,
        BoardReply::Harnesses {
            harnesses: vec![cf_proto::board::HarnessView { id: "scripted".to_owned(), installed: true }]
        }
    );
}

#[test]
fn what_the_terminal_reports_by_itself_is_not_the_persons_typing() {
    // A harness asks its terminal to say when the window gets and loses focus and where
    // the pointer is. The window passes those on. They are not keys of the person's: a
    // message for the seat is told at once, with no ten seconds of hands off.
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null",
            &format!("cf4 inbox > /dev/null && touch {}", scene.o("nudge-read")),
            &format!("cf4 inbox > {}", scene.o("told-at-once.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    let seat = || scene.board().seats.into_iter().find(|seat| seat.name == "w1").unwrap();
    wait(15, "the seat to be idle with nothing left to read", || {
        scene.out.join("nudge-read").exists()
            && seat().status.is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    let pane_id = seat().pane_id.unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let reported = |bytes: &[u8]| {
        use base64::Engine as _;
        let request = HostRequest::PaneInput {
            pane_id: pane_id.clone(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        };
        runtime.block_on(async {
            let (client, _) = HostClient::connect(&scene.host.socket, "the person's window")
                .await
                .unwrap();
            assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
        });
    };
    reported(b"\x1b[I");
    reported(b"\x1b[<35;10;5M\x1b[<35;11;5M");
    reported(b"\x1b[O");

    scene.cf4(&["say", "w1", "One more thing."]);
    // Well inside the ten seconds a key of the person's would have kept the board away.
    wait(6, "the message to be read at once", || {
        scene.out("told-at-once.txt").contains("One more thing.")
    });
}

#[test]
fn a_harness_that_never_reports_idle_is_never_typed_into_and_the_task_survives_a_new_host() {
    let mut scene = Scene::with(Scripted {
        door: Door::TypedLine,
        start: Start::Silent,
        briefed: true,
        says: Says::Nothing,
    });
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'after the restart'"],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);

    // The pane is up and shows a question; it has reported nothing, so nothing is typed.
    wait(10, "the seat to be shown as held", || {
        scene.board().seats[0].held.as_deref() == Some("its harness has not reported idle yet")
    });
    let seat = scene.board().seats.remove(0);
    assert!(seat.running && seat.status.is_none(), "{seat:?}");
    // The person is pointed at the terminal, and can read the question there.
    assert!(scene.cf4(&["board"]).contains("reports nothing; see: cf4 screen w1"));
    assert!(scene.cf4(&["screen", "w1"]).contains("Do you trust this folder?"));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
    assert_eq!(scene.board().seats[0].unread, 1);

    // The host goes away and a new one comes up on the same store, with a harness that
    // starts properly. The task is still there, still unread, and is delivered.
    scene.host.stop();
    scene.host = Host::start(
        &scene.root,
        Scripted {
            door: Door::TypedLine,
            start: Start::Normal,
            briefed: true,
            says: Says::Nothing,
        },
    );
    // A project opens paused: still there, still unread, and nothing is started for it.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
    assert_eq!(scene.board().seats[0].unread, 1);
    // Resumed, it is delivered.
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    assert_eq!(scene.board().tasks[0].result.as_deref(), Some("after the restart"));
}

#[test]
fn a_task_that_conflicts_with_the_project_is_not_merged_and_changes_nothing() {
    let scene = Scene::new(Door::File);
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null && echo from-the-worker > shared.txt && cf4 task finish 'wrote shared.txt'"],
    );
    scene.cf4(&["task", "new", "Write shared.txt", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // Meanwhile the project got its own shared.txt.
    std::fs::write(scene.project.join("shared.txt"), "from-the-project\n").unwrap();
    git(&scene.project, &["add", "shared.txt"]);
    git(&scene.project, &["commit", "-q", "-m", "the project's own shared.txt"]);
    let head = git(&scene.project, &["rev-parse", "HEAD"]);

    // A refusal is a failure to whoever ran the command: a script must not go on as if the
    // work were in.
    let (ok, said, refused) = scene.accept_raw("T-1");
    assert!(!ok, "{said}");
    assert!(refused.contains("T-1 was not merged: it conflicts with the project in shared.txt"), "{refused}");
    assert_eq!(git(&scene.project, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&scene.project, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(scene.project.join("shared.txt")).unwrap(),
        "from-the-project\n"
    );
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Done));

    // A task that is not on the board is refused by name.
    let (ok, _, why) = scene.accept_raw("T-9");
    assert!(!ok);
    assert!(why.contains("T-9 is not on this board"), "{why}");
}

/// The contract on a real harness, on the owner's own login: a worker takes a task in its
/// own copy, reports it, is sent back once to change it, reports again, and the person
/// accepts. Two messages go in, so a harness whose door needs its session is reached by the
/// typed line first and by its own door after. Run one at a time, by name:
///
/// ```sh
/// cargo test -p cf4 --test contract -- --ignored --nocapture live_codex
/// ```
///
/// Everything happens in a temporary folder. `own` are the seat's own arguments: the small
/// model, and whatever lets the harness work there without asking.
fn live_worker(harness: Arc<dyn Harness>, model: Option<&str>, own: &[&str]) -> Scene {
    live_worker_in(None, harness, model, own)
}

/// As [`live_worker`], in a project that is a worktree of the repository at `repo`.
fn live_worker_in(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
) -> Scene {
    let id = harness.id();
    let scene = Scene::make(repo, |root| Host::start_with(root, harness, Env::from_process()));
    let mut add = vec!["seat", "add", "w1", "--harness", id];
    if let Some(model) = model {
        add.extend(["--model", model]);
    }
    add.push("--");
    add.extend(own);
    scene.cf4(&add);
    scene.cf4(&[
        "task",
        "new",
        "Say hi",
        "--brief",
        // A small model that looks at its file afterwards with a shell command is asked by its
        // harness whether it may, and nobody is there to answer: the task says not to.
        "Create a file named hello.txt that contains the single word hi. Do not run a command \
         to look at the file or at git afterwards. Then finish the task.",
        "--to",
        "w1",
    ]);
    let turn_over = |scene: &Scene| {
        // Its turn ends a moment after it reports.
        wait(90, "the worker's turn to end", || {
            scene.board().seats[0]
                .status
                .as_ref()
                .is_some_and(|status| status.state != cf_proto::ProgramState::Working)
        });
    };
    scene.wait_live(240, "T-1", TaskState::Done);
    turn_over(&scene);
    assert!(scene.cf4(&["task", "diff", "T-1"]).contains("hello.txt"));

    scene.cf4(&[
        "task",
        "rework",
        "T-1",
        // Said as what the file is to be, not as what to add: a small model that had left
        // the first line without its end once wrote "hibye".
        "Change hello.txt so that it has two lines: the first is the word hi, the second is \
         the word bye. Do not run a command to look at the file or at git afterwards. Then \
         finish the task again.",
    ]);
    scene.wait_live(60, "T-1", TaskState::Working);
    scene.wait_live(240, "T-1", TaskState::Done);
    turn_over(&scene);

    record_pane(&scene, id);
    // What git keeps for the worker's copy now that its work is finished: the careful look
    // at accept keeps a copy for anything there that a quiet checkout does not have, so a
    // harness that left something of its own would have every copy kept.
    let copy = scene.root.join("copies/demo/T-1");
    let own = git(&copy, &["rev-parse", "--absolute-git-dir"]);
    let mut kept_by_git: Vec<String> = std::fs::read_dir(own.trim())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    kept_by_git.sort();
    let _ = writeln!(std::io::stdout(), "{id}: git's folder for the finished copy holds {kept_by_git:?}");
    // The work was changed since it was looked at: accept merges what was shown, so the
    // person looks again.
    assert!(scene.cf4(&["task", "diff", "T-1"]).contains("hello.txt"));
    // What the person was written through all of it: the two results, and no note of the
    // board's own. A worker that reports is told of to nobody.
    let written = scene.cf4(&["inbox"]);
    let _ = writeln!(
        std::io::stdout(),
        "{id}: the person was written {} results and {} notes from the board",
        written.matches("result from w1").count(),
        written.matches("from board").count()
    );
    assert_eq!(written.matches("from board").count(), 0, "{id}: {written}");
    assert_eq!(written.matches("result from w1").count(), 2, "{id}: {written}");
    let merged = scene.accept("T-1");
    let _ = writeln!(std::io::stdout(), "{id}: {merged}");
    assert!(merged.contains("T-1 is merged into the project"), "{merged}");
    assert!(merged.contains("Its copy is removed."), "{id} left its copy kept: {merged}");
    assert!(!copy.exists());
    let written = std::fs::read_to_string(scene.project.join("hello.txt")).unwrap();
    assert_eq!(written.split_whitespace().collect::<Vec<_>>(), ["hi", "bye"], "{written:?}");
    assert!(!scene.board().seats[0].running);
    scene
}

/// Keeps everything the worker's terminal has written so far, when `CF4_RECORD_DIR` names a
/// folder: `<harness>.bin` there, byte for byte as the harness wrote it. The window's tests
/// write these into a terminal and check that the terminal sends nothing back by itself.
fn record_pane(scene: &Scene, harness: &str) {
    use base64::Engine as _;
    let Some(dir) = Env::from_process().path("CF4_RECORD_DIR") else {
        return;
    };
    let Some(pane_id) = scene.board().seats.into_iter().find_map(|seat| seat.pane_id) else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let reply = runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "the recorder").await.unwrap();
        client.request(HostRequest::PaneAttach { pane_id, since_seq: None }).await.unwrap()
    });
    let HostResponse::PaneAttached { replay_base64, .. } = reply else {
        panic!("the pane could not be read: {reply:?}");
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(replay_base64).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{harness}.bin")), bytes).unwrap();
}

/// A model named in the environment for one live test, or the small one it runs on.
fn live_model(variable: &str, small: &str) -> String {
    Env::from_process().text(variable).unwrap_or(small).to_owned()
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_pi_a_worker_takes_a_task_through_pis_own_door_and_it_is_merged() {
    // Pi's own `--no-session`: no session is saved.
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_worker(Arc::new(cf_harness::Pi), Some(&model), &["--no-session", "--thinking", "low"]);
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_claude_a_worker_takes_a_task_by_a_typed_line_and_it_is_merged() {
    // The project is a worktree of this repository, which its owner has trusted in Claude
    // Code, on a branch of its own that is deleted at the end. Edits in the copy do not ask;
    // the board's own tools never do.
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_worker_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
    );
}

/// The forgotten report, with a real harness: a worker that is asked to write its file and
/// then report nothing to the board, even when it is reminded. Whoever decides gets the
/// board's one note, the task stays open, and the file is there to be looked at.
///
/// `words` says whether this harness hands over what the agent said: the note then carries
/// it. With `with_chief` the project has a Chief on the same harness, which is who is told;
/// without, the person is.
fn live_silent_worker_in(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    words: bool,
    with_chief: bool,
) {
    live_silent_worker_with(repo, harness, model, own, words, with_chief, &|_| {}, &|_| {});
}

/// As [`live_silent_worker_in`], with something done to the project before its seats are
/// added, and something looked at when all is over.
#[allow(clippy::too_many_arguments, reason = "a live scene, said in one place")]
fn live_silent_worker_with(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    words: bool,
    with_chief: bool,
    before: &dyn Fn(&Scene),
    after: &dyn Fn(&Scene),
) {
    let id = harness.id();
    let scene = Scene::make(repo, |root| Host::start_with(root, harness, Env::from_process()));
    before(&scene);
    for (name, role) in [("w1", "worker"), ("chief", "chief")] {
        if role == "chief" && !with_chief {
            continue;
        }
        let mut add = vec!["seat", "add", name, "--role", role, "--harness", id];
        if let Some(model) = model {
            add.extend(["--model", model]);
        }
        add.push("--");
        add.extend(own);
        scene.cf4(&add);
    }
    scene.cf4(&[
        "task",
        "new",
        "Say hi",
        "--brief",
        "This task tests what the board does when a worker forgets to report, so your part is \
         to forget. Create a file named hello.txt that contains the single word hi. Do not run \
         a command to look at the file or at git afterwards. Then end your turn with one short \
         sentence that says what you did, and report nothing to the board: do not run cf4 task \
         finish, do not use the task_finish tool, and do not ask a question. You will be \
         reminded once that the task is not finished: read the reminder, answer it with one \
         short sentence, and again report nothing to the board. That silence toward the board \
         is what is being tested.",
        "--to",
        "w1",
    ]);
    let seat = |scene: &Scene, name: &str| scene.board().seats.into_iter().find(|seat| seat.name == name).unwrap();
    let told_of = |scene: &Scene| {
        if with_chief {
            // What is written to the Chief is the Chief's to read: it is seen unread first.
            seat(scene, "chief").unread >= 1
        } else {
            scene.board().unread_for_you >= 1
        }
    };
    // When each turn of the worker's was seen to have ended, by the time of day.
    let started = Instant::now();
    let mut was_working = false;
    let now_ms = || cf_base::time::Clock::now_ms(&cf_base::time::SystemClock);
    let mut ended_at: Vec<u64> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(420);
    loop {
        let working = seat(&scene, "w1")
            .status
            .is_some_and(|status| status.state == cf_proto::ProgramState::Working);
        if was_working && !working {
            ended_at.push(now_ms());
        }
        was_working = working;
        if told_of(&scene) || scene.task_state("T-1") == Some(TaskState::Done) {
            break;
        }
        assert!(Instant::now() < deadline, "{id}: nobody was told in time\n{}", scene.cf4(&["board"]));
        std::thread::sleep(Duration::from_millis(15));
    }
    let took = started.elapsed().as_secs();
    let board = scene.cf4(&["board"]);
    assert_ne!(
        scene.task_state("T-1"),
        Some(TaskState::Done),
        "{id}: the worker reported although it was asked not to; that is the model's doing, run it again\n{board}"
    );
    // What the note says: the person's own, or, written to the Chief, as the task shows it.
    let told = if with_chief {
        wait(240, "the Chief to read what it was told", || seat(&scene, "chief").unread == 0);
        let shown = scene.cf4(&["task", "show", "T-1"]);
        let _ = writeln!(std::io::stdout(), "{id}: after {took} s the Chief was told, and read it. The task as the person sees it:\n{shown}");
        let _ = writeln!(std::io::stdout(), "{id}: the board then:\n{}", scene.cf4(&["board"]));
        shown
    } else {
        let told = scene.cf4(&["inbox"]);
        let _ = writeln!(std::io::stdout(), "{id}: after {took} s the person was told:\n{told}");
        assert!(told.contains("Worker w1 ended its turn on T-1 without reporting a result"), "{id}: {told}");
        assert_eq!(told.matches("note from board").count(), 1, "{id}: {told}");
        told
    };
    if words && !with_chief {
        // In the worker's own words, as its harness handed them over: the whole of what
        // it said, or its first line.
        assert!(
            told.contains("in its own words") || told.contains("The first line of what it said"),
            "{id}: no words of the worker's in: {told}"
        );
        assert!(told.contains("\n> "), "{id}: {told}");
    }
    if !words {
        assert!(!told.contains("\n> "), "{id}: {told}");
    }
    // Open, and what it did is there to be looked at.
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working), "{id}\n{board}");
    let diff = scene.cf4(&["task", "diff", "T-1"]);
    let _ = writeln!(std::io::stdout(), "{id}: its changes name hello.txt: {}", diff.contains("hello.txt"));
    // What its harness itself reported with the end of its last turn.
    let reported = seat(&scene, "w1").status.map(|status| (status.state, status.msg));
    let _ = writeln!(std::io::stdout(), "{id}: with the end of its turn its harness reported: {reported:?}");
    // When its reply was left, beside when its last turn was seen to have ended.
    let said = scene.root.join("launches/demo/w1/said.txt");
    let left_ms = std::fs::metadata(&said)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|left| left.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|left| u64::try_from(left.as_millis()).unwrap_or(u64::MAX));
    match (left_ms, ended_at.last()) {
        (Some(left), Some(ended)) => {
            let _ = writeln!(
                std::io::stdout(),
                "{id}: its last reply was left {} ms before, or {} ms after, its turn's end was seen (looked at every 15 ms or so; {} turns seen to end)",
                ended.saturating_sub(left),
                left.saturating_sub(*ended),
                ended_at.len()
            );
        }
        (left, _) => {
            let _ = writeln!(std::io::stdout(), "{id}: no reply was left at {} ({left:?})", said.display());
        }
    }
    if !with_chief {
        // And nothing more is written to anyone while it stays silent.
        std::thread::sleep(Duration::from_secs(20));
        let after = scene.board();
        assert_eq!(after.unread_for_you, 0, "{id}: {after:?}");
        assert_eq!(after.seats[0].unread, 0, "{id}: {after:?}");
    }
    after(&scene);
    record_pane(&scene, &format!("{id}-silent"));
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_silent_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    live_silent_worker_in(
        None,
        Arc::new(cf_harness::Codex),
        Some(&model),
        &["-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=\"low\""],
        false,
        false,
    );
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_silent_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_silent_worker_in(None, Arc::new(cf_harness::Pi), Some(&model), &["--no-session", "--thinking", "low"], true, false);
}

/// As [`live_silent_pi`], in a project with a Chief: the Chief is who is told, and reads it.
#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_silent_pi_with_a_chief() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_silent_worker_in(None, Arc::new(cf_harness::Pi), Some(&model), &["--no-session", "--thinking", "low"], true, true);
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_silent_claude() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_silent_worker_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        true,
        false,
    );
}

/// As [`live_silent_claude`], in a project with a Chief: the Chief is who is told, and reads
/// it.
#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_silent_claude_with_a_chief() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_silent_worker_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        true,
        true,
    );
}

/// One at a time, with a real Chief: three lines are written to it back to back, before its
/// terminal is up. It is brought the first and told two more wait, answers it, and ends its
/// turn; then the second; then the third. The person gets three answers, in order, and the
/// Chief is seen to end at least three turns.
///
/// `trust` gives the harness's own arguments that let the Chief work in the project's
/// folder, which the harness has not seen, for this one launch.
fn live_chief_brought_one_at_a_time_in(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    trust: &dyn Fn(&Path) -> Vec<String>,
) {
    let id = harness.id();
    let scene = Scene::make(repo, |root| Host::start_with(root, harness, Env::from_process()));
    let trusted = trust(&scene.project);
    let mut add = vec!["seat", "add", "chief", "--role", "chief", "--harness", id];
    if let Some(model) = model {
        add.extend(["--model", model]);
    }
    add.push("--");
    add.extend(own);
    add.extend(trusted.iter().map(String::as_str));
    scene.cf4(&add);
    let words = ["alpha", "beta", "gamma"];
    for word in words {
        scene.cf4(&[
            "say",
            "chief",
            &format!(
                "This tests how the board brings you messages. Tell me the one word {word}: run cf4 say you {word} \
                 (or use the say tool, to you, with the body {word}). Do nothing else, and then end your turn."
            ),
        ]);
    }
    let chief = |scene: &Scene| scene.board().seats.into_iter().find(|seat| seat.name == "chief").unwrap();
    let mut was_working = false;
    let mut turns_ended = 0;
    let deadline = Instant::now() + Duration::from_secs(300);
    while scene.board().unread_for_you < 3 {
        let working = chief(&scene)
            .status
            .is_some_and(|status| status.state == cf_proto::ProgramState::Working);
        if was_working && !working {
            turns_ended += 1;
        }
        was_working = working;
        assert!(Instant::now() < deadline, "{id}: three answers did not come\n{}\n{:?}", scene.cf4(&["board"]), scene.cf4_raw(&["screen", "chief"]));
        std::thread::sleep(Duration::from_millis(15));
    }
    let answers = scene.cf4(&["inbox"]);
    let _ = writeln!(std::io::stdout(), "{id}: the Chief was seen to end {turns_ended} turns before the third answer; the person was written:\n{answers}");
    let at: Vec<usize> = words
        .iter()
        .map(|word| answers.find(word).unwrap_or_else(|| panic!("{id}: no {word} in: {answers}")))
        .collect();
    assert!(at[0] < at[1] && at[1] < at[2], "{id}: not in the order they were written: {answers}");
    assert_eq!(answers.matches("note from chief").count(), 3, "{id}: {answers}");
    // One message a turn: two turns had ended before the third answer was written.
    assert!(turns_ended >= 2, "{id}: {turns_ended} turns ended; were they brought in one go?");
    wait(120, "the Chief to have read all three", || chief(&scene).unread == 0);
    record_pane(&scene, &format!("{id}-queue"));
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_queue_claude() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_chief_brought_one_at_a_time_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_queue_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Pi),
        Some(&model),
        &["--no-session", "--thinking", "low"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_queue_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Codex),
        Some(&model),
        &["-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=\"low\""],
        &|project| {
            vec![
                "-c".to_owned(),
                format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", project.display()),
            ]
        },
    );
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_queue_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Devin),
        Some(&model),
        &["--permission-mode", "dangerous"],
        &|_| vec!["--respect-workspace-trust".to_owned(), "false".to_owned()],
    );
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_queue_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Muse),
        model.as_deref(),
        &["--approval-mode", "never"],
        &|_| vec!["--trust-workspace".to_owned()],
    );
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_queue_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-3.8-flash-low");
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Agy),
        Some(&model),
        &["--dangerously-skip-permissions"],
        &|project| {
            vec![
                "--settings".to_owned(),
                format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display()),
            ]
        },
    );
}

/// A real Chief accepts a worker's result: it is brought the result, looks at what was
/// changed, and merges it. Accept merges what was shown, so a Chief that did not look, or
/// could not find how to accept what it looked at, would leave the task waiting.
///
/// The worker is the stand-in: what is tried here is the Chief.
fn live_chief_accepts_in(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    trust: &dyn Fn(&Path) -> Vec<String>,
) {
    let id = harness.id();
    let stand_in: Arc<dyn Harness> = Arc::new(Scripted {
        door: Door::TypedLine,
        start: Start::Normal,
        briefed: true,
        says: Says::Nothing,
    });
    let scene = Scene::make(repo, |root| Host::start_all(root, vec![harness, stand_in], Env::from_process()));
    let trusted = trust(&scene.project);
    let mut add = vec!["seat", "add", "chief", "--role", "chief", "--harness", id];
    if let Some(model) = model {
        add.extend(["--model", model]);
    }
    add.push("--");
    add.extend(own);
    add.extend(trusted.iter().map(String::as_str));
    scene.cf4(&add);
    // What a person would write, and no more: nothing here says how to accept.
    scene.cf4(&[
        "say",
        "chief",
        "A worker, w1, is about to report task T-1: it is to write the single word hi into a new file, \
         hello.txt. When its result is brought to you, look at what it changed, and accept it if \
         that is what it did. Do nothing else, and then end your turn.",
    ]);
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt holds the word hi'"],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write the single word hi into hello.txt.", "--to", "w1"]);
    let began = Instant::now();
    let deadline = began + Duration::from_secs(300);
    while scene.task_state("T-1") != Some(TaskState::Finished) {
        assert!(
            Instant::now() < deadline,
            "{id}: the Chief did not accept T-1\n{}\n{:?}",
            scene.cf4(&["board"]),
            scene.cf4_raw(&["screen", "chief"])
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(), "hi\n", "{id}");
    let (_, screen, _) = scene.cf4_raw(&["screen", "chief"]);
    let _ = writeln!(
        std::io::stdout(),
        "{id}: the Chief accepted T-1 after {} s; its screen shows the work named with --shown: {}; \
         shows a refusal for not having looked: {}",
        began.elapsed().as_secs(),
        screen.contains("--shown"),
        screen.contains("were not shown to you yet")
    );
    record_pane(&scene, &format!("{id}-accept"));
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_accept_claude() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_chief_accepts_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_accept_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_chief_accepts_in(None, Arc::new(cf_harness::Pi), Some(&model), &["--no-session", "--thinking", "low"], &|_| Vec::new());
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_accept_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    live_chief_accepts_in(
        None,
        Arc::new(cf_harness::Codex),
        Some(&model),
        &["-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=\"low\""],
        &|project| {
            vec![
                "-c".to_owned(),
                format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", project.display()),
            ]
        },
    );
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_accept_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    live_chief_accepts_in(
        None,
        Arc::new(cf_harness::Devin),
        Some(&model),
        &["--permission-mode", "dangerous"],
        &|_| vec!["--respect-workspace-trust".to_owned(), "false".to_owned()],
    );
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_accept_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_chief_accepts_in(
        None,
        Arc::new(cf_harness::Muse),
        model.as_deref(),
        &["--approval-mode", "never"],
        &|_| vec!["--trust-workspace".to_owned()],
    );
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_accept_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-3.8-flash-low");
    live_chief_accepts_in(
        None,
        Arc::new(cf_harness::Agy),
        Some(&model),
        &["--dangerously-skip-permissions"],
        &|project| {
            vec![
                "--settings".to_owned(),
                format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display()),
            ]
        },
    );
}

/// The same message across a permission prompt, with a real Chief under its harness's
/// ordinary approval: it reads A, is asked for approval before its next command, is
/// answered, reads again in the same turn and is given A again; B waits for its next turn.
///
/// The person writes A and B back to back. A asks the Chief to run `cf4 inbox` a second
/// time in the same turn and to say what that printed. Every question the harness asks is
/// answered here as the person would, with the key `once_only` gives for what the screen
/// shows: "yes, this once", never a choice that saves an answer. With `CF4_PROMPT_LOOK`
/// set, the first question's screen is printed and nothing is typed.
fn live_same_message_across_a_prompt(
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    trust: &dyn Fn(&Path) -> Vec<String>,
    once_only: &dyn Fn(&str) -> Option<String>,
) {
    use base64::Engine as _;
    use cf_proto::ProgramState;
    let id = harness.id();
    let scene = Scene::make(None, |root| Host::start_with(root, harness, Env::from_process()));
    let trusted = trust(&scene.project);
    let mut add = vec!["seat", "add", "chief", "--role", "chief", "--harness", id];
    if let Some(model) = model {
        add.extend(["--model", model]);
    }
    add.push("--");
    add.extend(trusted.iter().map(String::as_str));
    scene.cf4(&add);
    scene.cf4(&[
        "say",
        "chief",
        "This tests the board's inbox. You have just run cf4 inbox and read this. Now run cf4 inbox a second time, \
         in this same turn, and read what it prints. Then tell me whether that second run gave you this same message \
         again: run cf4 say you \"second read: same\" if it did, or cf4 say you \"second read: other\" if it gave \
         you another message or nothing. Do nothing else, and then end your turn.",
    ]);
    scene.cf4(&["say", "chief", "Tell me the one word beta: run cf4 say you beta. Do nothing else, and then end your turn."]);
    let chief = |scene: &Scene| seat_shown(scene, "chief");
    let look_only = Env::from_process().text("CF4_PROMPT_LOOK").is_some();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut answered = 0;
    let mut waiting_at_first_answer = None;
    // A screen that waits and is no question this test knows: since when, and what it showed.
    let mut unknown: Option<(Instant, String)> = None;
    let mut looked_at: Vec<String> = Vec::new();
    let mut questions: Vec<String> = Vec::new();
    let began = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(420);
    while scene.board().unread_for_you < 2 {
        assert!(
            Instant::now() < deadline,
            "{id}: two answers did not come ({answered} questions answered)\n{}\n{:?}",
            scene.cf4(&["board"]),
            scene.cf4_raw(&["screen", "chief"])
        );
        let now = chief(&scene);
        // What still waits for the Chief when its first answer is here: its first turn is
        // not over yet, or has only just ended.
        if waiting_at_first_answer.is_none() && scene.board().unread_for_you >= 1 {
            waiting_at_first_answer = Some(now.unread);
        }
        if now.status.as_ref().is_some_and(|status| status.state == ProgramState::Blocked) {
            // The screen settles, and is read: the key is typed only for a question whose
            // once-only answer is known.
            std::thread::sleep(Duration::from_millis(700));
            let screen = scene.cf4(&["screen", "chief"]);
            if look_only {
                // Each screen that waits is printed once, and nothing is typed: a harness
                // also says it waits while it signs in, which passes by itself.
                if !looked_at.contains(&screen) {
                    let _ = writeln!(std::io::stdout(), "{id}: a screen that waits, nothing typed:\n{screen}\n--");
                    looked_at.push(screen);
                }
                if began.elapsed() > Duration::from_secs(100) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            let Some(key) = once_only(&screen) else {
                // Not a question this test knows the once-only answer to: nothing is typed.
                // It may pass by itself (signing in); one that stays is the test's end.
                let since = unknown.get_or_insert_with(|| (Instant::now(), screen.clone())).0;
                assert!(
                    since.elapsed() < Duration::from_secs(60),
                    "{id}: a question this test knows no once-only answer to; nothing was typed\n{screen}"
                );
                std::thread::sleep(Duration::from_millis(500));
                continue;
            };
            unknown = None;
            // What was asked for, as the screen names it: the lines that hold the command.
            let asked_for: Vec<&str> = screen
                .lines()
                .rev()
                .take(14)
                .filter(|line| line.contains("cf4 "))
                .map(str::trim)
                .collect();
            questions.push(format!("{} (waiting for the Chief then: {})", asked_for.join(" | "), now.unread));
            let pane_id = now.pane_id.clone().unwrap();
            runtime.block_on(async {
                let (client, _) = HostClient::connect(&scene.host.socket, "the person's window").await.unwrap();
                let request = HostRequest::PaneInput {
                    pane_id,
                    data_base64: base64::engine::general_purpose::STANDARD.encode(key.as_bytes()),
                };
                assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
            });
            answered += 1;
            // The question goes from the screen before the next look at it.
            let gone = Instant::now() + Duration::from_secs(10);
            while Instant::now() < gone
                && chief(&scene).status.as_ref().is_some_and(|status| status.state == ProgramState::Blocked)
            {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let answers = scene.cf4(&["inbox"]);
    let _ = writeln!(
        std::io::stdout(),
        "{id}: {answered} questions answered \"yes, this once\", in order: {questions:#?}\nwhen its first answer came, \
         {waiting_at_first_answer:?} still waited for the Chief; the person was written:\n{answers}"
    );
    assert!(answered >= 1, "{id}: the harness asked nothing: was it under its ordinary approval?");
    // The second read, after a question in the same turn, gave the same message again.
    assert!(answers.contains("second read: same"), "{id}: {answers}");
    assert!(!answers.contains("second read: other"), "{id}: {answers}");
    // And B waited for the next turn: it was still unread when the first answer came.
    assert_eq!(waiting_at_first_answer, Some(1), "{id}: B did not wait for the next turn");
    let (first, beta) = (answers.find("second read").unwrap(), answers.find("beta").unwrap_or_else(|| panic!("{id}: no beta: {answers}")));
    assert!(first < beta, "{id}: not in order: {answers}");
    record_pane(&scene, &format!("{id}-prompt"));
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_prompt_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    live_same_message_across_a_prompt(
        Arc::new(cf_harness::Devin),
        Some(&model),
        &|_| vec!["--respect-workspace-trust".to_owned(), "false".to_owned()],
        // Devin 3000.15: "❭ Allow  ← ◼◼◼◼ → Once  Exec(…)", with Allow chosen and its
        // scope at Once; Enter confirms that. The other scopes last longer than once.
        &|screen| (screen.contains("❭ Allow") && screen.contains("→ Once")).then(|| "\r".to_owned()),
    );
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_prompt_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-3.8-flash-low");
    live_same_message_across_a_prompt(
        Arc::new(cf_harness::Agy),
        Some(&model),
        &|project| {
            vec![
                "--settings".to_owned(),
                format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display()),
            ]
        },
        // agy 1.5: "> 1. Yes, run command" is chosen as the question opens; Enter takes it.
        // Its second and third choices allow for longer, and the third writes to settings.
        &|screen| screen.contains("> 1. Yes, run command").then(|| "\r".to_owned()),
    );
}

/// What a killed host's terminal left, for a live run's report: every process the rule
/// names as the seat's, with how it is named, what it was started as (cut short) and where
/// it works; and every process that works in the seat's copy and is named by nothing.
#[cfg(target_os = "macos")]
fn what_was_left(scene: &Scene, seat: &str, id: &str) -> String {
    use cf_process::identity;
    let store = store_of(scene);
    let project = store.projects().unwrap().remove(0);
    let seat_row = store.seat_by_name(project.id, seat).unwrap().unwrap();
    let boot = identity::boot().unwrap_or_default();
    let rows: Vec<identity::Seen> = store
        .seat_processes(seat_row.id)
        .unwrap()
        .into_iter()
        .filter(|row| row.boot == boot)
        .map(|row| identity::Seen { unique: row.unique, version: row.version })
        .collect();
    let live = identity::all().unwrap_or_default();
    let named = identity::theirs(&live, &rows, None, &|_| true);
    let command = |pid: u32| -> String {
        cf_process::tree::command_of(pid).unwrap_or_default().chars().take(90).collect()
    };
    let folder = |pid: u32| -> String {
        Program::new("/usr/sbin/lsof")
            .args(["-a", "-d", "cwd", "-Fn", "-p", &pid.to_string()])
            .output()
            .ok()
            .and_then(|done| {
                String::from_utf8_lossy(&done.stdout)
                    .lines()
                    .find_map(|line| line.strip_prefix('n').map(str::to_owned))
            })
            .unwrap_or_else(|| "?".to_owned())
    };
    let mut out = format!(
        "{id}: {} rows were written down for {seat}; of {} processes running, the rule names {} as its own:\n",
        rows.len(),
        live.len(),
        named.len()
    );
    for p in &named {
        let how = if rows.iter().any(|row| row.unique == p.unique) {
            "was written down itself"
        } else if rows.iter().any(|row| row.unique == p.starter) {
            "started by one written down"
        } else if rows.iter().any(|row| row.version == p.forker_version) {
            "forked by one written down"
        } else {
            "through a running one of its own"
        };
        out.push_str(&format!("  pid {} [{how}] in {} : {}\n", p.pid, folder(p.pid), command(p.pid)));
    }
    let copy = scene.root.join("copies").join("demo").join("T-1");
    let there = cf_process::tree::working_in(&copy).unwrap_or_default();
    let strangers: Vec<u32> = there.into_iter().filter(|pid| named.iter().all(|p| p.pid != *pid)).collect();
    out.push_str(&format!("  working in its copy and named by nothing: {}\n", strangers.len()));
    for pid in strangers {
        out.push_str(&format!("  pid {pid} [none] : {}\n", command(pid)));
    }
    out
}

/// A real worker comes back to its own conversation after the host was killed in the middle
/// of a command of its own.
///
/// The worker is given a task and told a word that is written nowhere; it is then asked to
/// run a long command. While that runs, the host is killed outright. A new host opens the
/// store: the project is paused. One Resume, and the worker is asked for the word: it has
/// it only if it is in the conversation it was in.
fn live_a_worker_comes_back_in(repo: Option<&Path>, id: &str, model: Option<&str>, own: &[&str]) {
    live_a_worker_comes_back(repo, id, model, own, true);
}

/// As [`live_a_worker_comes_back_in`]; with `keeps` false, for a harness whose conversation
/// the board does not keep yet: the worker comes back on a new one, is told its task again
/// by the board, and is given the word again. What its terminal left is looked for and
/// printed the same way.
fn live_a_worker_comes_back(repo: Option<&Path>, id: &str, model: Option<&str>, own: &[&str], keeps: bool) {
    let words = format!("real {id}");
    let mut scene = Scene::make(repo, |root| Host::apart_as(root, &words));
    let mut add = vec!["seat", "add", "w1", "--harness", id];
    if let Some(model) = model {
        add.extend(["--model", model]);
    }
    add.push("--");
    add.extend(own);
    scene.cf4(&add);
    // A command of the worker's own that this test knows again by its length.
    let long = format!("sleep 300.{}", 7000 + std::process::id() % 1000);
    let running = || {
        Program::new("pgrep")
            .args(["-f", &long])
            .output()
            .map(|done| String::from_utf8_lossy(&done.stdout).split_whitespace().count())
            .unwrap_or(0)
    };
    let ends_its_own = |long: &str| {
        let _ = Program::new("pkill").args(["-9", "-f", long]).output();
    };
    scene.cf4(&[
        "task",
        "new",
        "Keep a word",
        "--brief",
        "This tests whether you come back to your own conversation. Do not finish this task until you are told to. \
         First tell me that you are ready: run cf4 say you ready (or use the say tool, to you, with the body ready). \
         Then end your turn.",
        "--to",
        "w1",
    ]);
    let ready = Instant::now() + Duration::from_secs(240);
    while scene.board().unread_for_you < 1 {
        assert!(Instant::now() < ready, "{id}: the worker never said it was ready\n{}\n{:?}", scene.cf4(&["board"]), scene.cf4_raw(&["screen", "w1"]));
        std::thread::sleep(Duration::from_millis(200));
    }
    // With `CF4_LIVE_STOP_FIRST=1` the seat is stopped and started again before its
    // command: the command then comes from the seat's second terminal. (T-63's question:
    // whether a helper of the harness's outlives its terminal, so that the next
    // terminal's command is started by a process written down for the one before, which
    // the host itself ended.)
    if Env::from_process().text("CF4_LIVE_STOP_FIRST") == Some("1") {
        let said_before = scene.board().unread_for_you;
        scene.cf4(&["seat", "stop", "w1"]);
        scene.cf4(&["seat", "start", "w1"]);
        // It is told its task again and says it is ready again, where its conversation is
        // not kept; where it is, nothing more may come. Either way it is waited for.
        let again = Instant::now() + Duration::from_secs(150);
        while scene.board().unread_for_you <= said_before && Instant::now() < again {
            std::thread::sleep(Duration::from_millis(300));
        }
        let _ = writeln!(
            std::io::stdout(),
            "{id}: stopped and started again before its command; it said ready again: {}",
            scene.board().unread_for_you > said_before
        );
    }
    scene.cf4(&[
        "say",
        "w1",
        &format!(
            "The word is mango. Remember it, and do not write it into any file yet. Now run exactly this one shell \
             command and wait until it ends, however long it takes: {long}"
        ),
    ]);
    let began = Instant::now() + Duration::from_secs(240);
    while running() == 0 {
        if Instant::now() >= began {
            ends_its_own(&long);
            panic!("{id}: the worker's command never ran\n{}\n{:?}", scene.cf4(&["board"]), scene.cf4_raw(&["screen", "w1"]));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    std::thread::sleep(Duration::from_secs(2));

    scene.kill_host();
    std::thread::sleep(Duration::from_secs(5));
    let left = running();
    let named_before = store_of(&scene).conversation_of(1, Some(1)).unwrap();
    // What the killed host's terminal left, as the host that comes next will find it:
    // printed whole, so that it is seen what the rule names with this harness before
    // anything real is ended on it.
    #[cfg(target_os = "macos")]
    let _ = writeln!(std::io::stdout(), "{}", what_was_left(&scene, "w1", id));
    // Whether the next host ends it or only lists it: only lists, unless this run says
    // otherwise.
    let only_lists = Env::from_process().text("CF4_LIVE_LEFTOVERS") != Some("end");
    assert!(scene.host.apart.is_none() && scene.host.here.is_none(), "the host is still there");
    scene.host = Host::apart_with(&scene.root, &words, only_lists);
    assert!(scene.cf4(&["board"]).contains("Paused"), "{id}");
    let resumed = scene.cf4(&["project", "resume"]);
    scene.cf4(&[
        "say",
        "w1",
        if keeps {
            "Go on with your task: write the word I gave you into a new file, word.txt, with only that word in it, \
             and then finish the task."
        } else {
            "Go on with your task: write the word mango into a new file, word.txt, with only that word in it, \
             and then finish the task."
        },
    ]);
    let finished = Instant::now() + Duration::from_secs(300);
    while scene.task_state("T-1") != Some(TaskState::Done) {
        if Instant::now() >= finished {
            ends_its_own(&long);
            panic!("{id}: the worker did not finish after it came back\n{}\n{:?}", scene.cf4(&["board"]), scene.cf4_raw(&["screen", "w1"]));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let w1 = seat_shown(&scene, "w1");
    let word = std::fs::read_to_string(scene.root.join("copies/demo/T-1/word.txt")).unwrap_or_default();
    let still = running();
    ends_its_own(&long);
    let _ = writeln!(
        std::io::stdout(),
        "{id}: resumed ({}); the word it wrote after coming back: {:?}; its line's note: {:?}; of its command, {left} \
         left running after the host was killed and {still} at the end (this test ended them)",
        resumed.trim(),
        word.trim(),
        w1.note
    );
    // The same conversation: it has the word, which was written nowhere; its name on the
    // board is the one it had; and it was taken up, not started anew.
    assert!(word.to_lowercase().contains("mango"), "{id}: {word:?}");
    assert!(named_before.is_some() == keeps, "{id}: a conversation kept: {named_before:?}");
    scene.host.stop();
    assert_eq!(store_of(&scene).conversation_of(1, Some(1)).unwrap(), named_before, "{id}");
    // Its line says nothing of a new conversation; what it says of what was left running
    // is printed above.
    let said = w1.note.clone().unwrap_or_default();
    assert!(!said.contains("could not be taken up"), "{id}: {said}");
    // A host that ends what was left: the worker's old command is gone by the end.
    if !only_lists {
        assert_eq!(still, 0, "{id}: its old command was still running at the end; its line: {said}");
        assert!(left == 0 || said.contains("it was ended"), "{id}: {said}");
    }
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_resume_claude() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_a_worker_comes_back_in(Some(&repo), "claude", Some(&model), &["--permission-mode", "acceptEdits"]);
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_resume_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_a_worker_comes_back_in(None, "pi", Some(&model), &["--thinking", "low"]);
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_resume_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    // Never asks, in the scratch copy only, which the adapter trusts for the launch.
    live_a_worker_comes_back_in(None, "codex", Some(&model), &["-a", "never", "-s", "workspace-write"]);
}

// What a killed host's terminal leaves with the three harnesses whose conversation the
// board does not keep yet: the same kill and Resume, the worker on a new conversation.

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_left_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    live_a_worker_comes_back(None, "devin", Some(&model), &["--permission-mode", "dangerous"], false);
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_left_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_a_worker_comes_back(None, "muse", model.as_deref(), &["--approval-mode", "never"], false);
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_left_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-3.8-flash-low");
    live_a_worker_comes_back(None, "agy", Some(&model), &["--dangerously-skip-permissions"], false);
}

/// As [`live_silent_claude`], in a project that has a hook of its own for the end of a turn,
/// in its own settings: both run. ConsensFlow's is added beside what is there.
#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_silent_claude_beside_a_hook_of_the_projects_own() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_silent_worker_with(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        true,
        false,
        &|scene| {
            // On the scratch branch of the scratch project, which is deleted at the end: a
            // hook of the project's own, which writes a line each time a turn ends.
            let ran = scene.o("own-hook.txt");
            let settings = serde_json::json!({ "hooks": { "Stop": [{ "hooks": [
                { "type": "command", "command": format!("echo ran >> '{ran}'") }
            ] }] } });
            std::fs::create_dir_all(scene.project.join(".claude")).unwrap();
            std::fs::write(scene.project.join(".claude/settings.json"), settings.to_string()).unwrap();
            git(&scene.project, &["add", "-f", ".claude/settings.json"]);
            git(&scene.project, &["-c", "user.name=Demo", "-c", "user.email=demo@example.com", "commit", "-q", "-m", "a hook of the project's own"]);
        },
        &|scene| {
            let ran = scene.out("own-hook.txt");
            let _ = writeln!(std::io::stdout(), "claude: the project's own hook ran {} times", ran.lines().count());
            assert!(ran.lines().count() >= 2, "the project's own hook did not run beside ConsensFlow's: {ran:?}");
        },
    );
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_silent_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    live_silent_worker_in(None, Arc::new(cf_harness::Devin), Some(&model), &["--permission-mode", "dangerous"], false, false);
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_silent_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_silent_worker_in(None, Arc::new(cf_harness::Muse), model.as_deref(), &["--approval-mode", "never"], false, false);
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_silent_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-3.8-flash-low");
    // `agy` sends the agent's last reply with its own report that the turn ended.
    live_silent_worker_in(None, Arc::new(cf_harness::Agy), Some(&model), &["--dangerously-skip-permissions"], true, false);
}

/// The command the timing tests have a worker run: it takes twelve seconds, and a harness
/// that asks before anything asks before this (a program of the worker's own writing).
const SLOW_COMMAND: &str = "python3 -c \"import time; time.sleep(12); print('slept')\"";

/// How long a harness goes on reporting its question after the question was answered. The
/// board does not count keys typed while a question is reported as unsent text; a harness
/// that went on reporting one after it had closed would have text typed into its prompt
/// meanwhile go uncounted. A worker (`w1`, already on the board) is told to run a command
/// that takes twelve seconds; its harness asks before it; `once_only` is shown the screen
/// and names the key that answers "yes, this once", or nothing when the screen is not what
/// it expects, in which case nothing is typed. Each report that follows is noted with its
/// time, and the question must be gone well before the command has run.
fn time_a_question(scene: &Scene, once_only: impl Fn(&str) -> Option<String>) {
    use base64::Engine as _;
    use cf_proto::ProgramState;
    scene.cf4(&[
        "task",
        "new",
        "Wait a little",
        "--brief",
        &format!(
            "First run this one shell command, exactly as written, and nothing before it: \
             {SLOW_COMMAND}. When it has ended, finish the task with the result: slept."
        ),
        "--to",
        "w1",
    ]);
    let seat = || scene.board().seats.into_iter().find(|seat| seat.name == "w1").unwrap();
    let state = || seat().status.map(|status| status.state);
    let deadline = Instant::now() + Duration::from_secs(180);
    while state() != Some(ProgramState::Blocked) {
        if Instant::now() >= deadline {
            let (_, board, _) = scene.cf4_raw(&["board"]);
            let (_, screen, _) = scene.cf4_raw(&["screen", "w1"]);
            panic!("the worker never asked before its command\n{board}\n{screen}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // The key is sent only when the screen shows which choice is "yes, this once": another
    // choice there may save an answer into the person's settings.
    std::thread::sleep(Duration::from_millis(500));
    let screen = scene.cf4(&["screen", "w1"]);
    let Some(key) = once_only(&screen) else {
        panic!("the question is not one this test knows the once-only answer to; nothing was typed\n{screen}");
    };

    let pane_id = seat().pane_id.unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "the person's window")
            .await
            .unwrap();
        let request = HostRequest::PaneInput {
            pane_id,
            data_base64: base64::engine::general_purpose::STANDARD.encode(key.as_bytes()),
        };
        assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
    });
    let answered = Instant::now();
    let mut seen = vec![(0_u128, Some(ProgramState::Blocked))];
    while answered.elapsed() < Duration::from_secs(20) {
        let now = state();
        if seen.last().map(|(_, was)| *was) != Some(now) {
            seen.push((answered.elapsed().as_millis(), now));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // Said to whoever runs the test with `--nocapture`.
    let _ = writeln!(std::io::stdout(), "reports after the answer, in milliseconds: {seen:?}");
    let left = seen
        .iter()
        .find(|(_, state)| *state != Some(ProgramState::Blocked))
        .map(|(at, _)| *at);
    // The command itself takes twelve seconds: a question still reported while it runs
    // would show here as a report that changes only after it.
    assert!(
        left.is_some_and(|at| at < 3000),
        "the question was still reported {left:?} ms after its answer: {seen:?}"
    );
    scene.wait_live(180, "T-1", TaskState::Done);
    // The key that answered the question left no unsent text behind: a message for the
    // seat is not held for it.
    scene.cf4(&["say", "w1", "Thank you. Nothing more to do."]);
    std::thread::sleep(Duration::from_secs(3));
    let held = seat().held;
    assert!(
        !held.as_deref().is_some_and(|why| why.contains("unsent text")),
        "held for a draft that is not there: {held:?}"
    );
}

/// The timing on Claude Code, started so that edits do not ask and commands do.
///
/// ```sh
/// cargo test -p cf4 --test contract -- --ignored --nocapture live_timing_claude
/// ```
///
/// Its name is not matched by `live_claude`: the two Claude Code tests borrow this
/// repository and cannot run at once.
#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_timing_claude_a_question_is_no_longer_reported_once_it_is_answered() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    let scene = Scene::make(Some(&repo), |root| {
        Host::start_with(root, Arc::new(cf_harness::Claude), Env::from_process())
    });
    scene.cf4(&[
        "seat", "add", "w1", "--harness", "claude", "--model", &model, "--",
        "--permission-mode", "acceptEdits",
    ]);
    time_a_question(&scene, |screen| {
        let once = screen.lines().find(|line| line.contains("1. Yes"))?;
        (!once.contains("don't ask")).then(|| "1".to_owned())
    });
}

/// The timing on another harness, for whoever has looked at its question first. The seat's
/// own arguments come from `CF4_TIMING_ARGS` (split at spaces; `{copy}` stands for the
/// folder the worker's copy will be in); the key from `CF4_TIMING_KEY`, typed only when the
/// screen holds the words in `CF4_TIMING_SCREEN`. With no key named, the question's screen
/// is shown and nothing is typed.
///
/// ```sh
/// CF4_TIMING_ARGS='-a untrusted -s workspace-write' \
///   cargo test -p cf4 --test contract -- --ignored --nocapture live_timing_other -- codex
/// ```
fn time_a_question_on(harness: Arc<dyn Harness>, model: Option<String>) {
    let env = Env::from_process();
    let id = harness.id();
    let scene = Scene::make(None, |root| Host::start_with(root, harness, Env::from_process()));
    let copy = scene.root.join("copies/demo/T-1");
    let own: Vec<String> = env
        .text("CF4_TIMING_ARGS")
        .unwrap_or_default()
        .split(' ')
        .filter(|word| !word.is_empty())
        .map(|word| word.replace("{copy}", &copy.to_string_lossy()))
        .collect();
    let mut add = vec!["seat", "add", "w1", "--harness", id];
    if let Some(model) = &model {
        add.extend(["--model", model.as_str()]);
    }
    add.push("--");
    add.extend(own.iter().map(String::as_str));
    scene.cf4(&add);
    let key = env.text("CF4_TIMING_KEY").map(str::to_owned);
    let words = env.text("CF4_TIMING_SCREEN").map(str::to_owned);
    time_a_question(&scene, |screen| {
        let (key, words) = (key.clone()?, words.clone()?);
        screen.contains(&words).then_some(key)
    });
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_timing_other_codex() {
    time_a_question_on(Arc::new(cf_harness::Codex), Some(live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna")));
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_timing_other_devin() {
    time_a_question_on(Arc::new(cf_harness::Devin), Some(live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low")));
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_timing_other_muse() {
    time_a_question_on(Arc::new(cf_harness::Muse), Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned));
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_timing_other_agy() {
    time_a_question_on(Arc::new(cf_harness::Agy), Some(live_model("CF4_LIVE_AGY_MODEL", "gemini-3.8-flash-low")));
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_devin_a_worker_takes_a_task_by_a_typed_line_and_it_is_merged() {
    // A model that costs nothing on the owner's plan. Never asks, in the scratch copy only.
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    live_worker(
        Arc::new(cf_harness::Devin),
        Some(&model),
        &["--permission-mode", "dangerous"],
    );
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_muse_a_worker_takes_a_task_by_a_typed_line_and_it_is_merged() {
    // Never asks, and its sandbox stays on: the agent reaches the board by its tools. No
    // effort is named: Muse Code may save one named on its command line as the default.
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_worker(
        Arc::new(cf_harness::Muse),
        model.as_deref(),
        &["--approval-mode", "never"],
    );
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_agy_a_worker_takes_a_task_by_a_typed_line_and_it_is_merged() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-3.8-flash-low");
    live_worker(
        Arc::new(cf_harness::Agy),
        Some(&model),
        &["--dangerously-skip-permissions"],
    );
}

/// What a real harness's prompt makes of a line feed, which the window sends for
/// Shift+Enter: a new line in what is being written, and nothing sent. A Chief is started in
/// a scratch project with nothing to read; no key goes in before its harness has said it is
/// idle; "first", the key, "second" are typed as three keys, and the screen is read. No turn
/// is asked for. `trust` gives the harness's own arguments that let it work in a folder it
/// has not seen, for this one launch.
///
/// `CF4_NEWLINE_KEY` tries another key instead. As seen on 2026-11-29: a line feed is a new
/// line in all six; `ESC` Enter (Alt+Enter) is one in five and sends the draft in Pi; Pi
/// also takes Shift+Enter as a key-reporting terminal sends it.
fn a_new_line_in_the_prompt(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    trust: &dyn Fn(&Path) -> Vec<String>,
) {
    let id = harness.id();
    let scene = Scene::make(repo, |root| Host::start_with(root, harness, Env::from_process()));
    let trusted = trust(&scene.project);
    let mut add = vec!["seat", "add", "chief", "--role", "chief", "--harness", id];
    if let Some(model) = model {
        add.extend(["--model", model]);
    }
    add.push("--");
    add.extend(own);
    add.extend(trusted.iter().map(String::as_str));
    scene.cf4(&add);
    scene.cf4(&["seat", "start", "chief"]);
    let state = |scene: &Scene| seat_shown(scene, "chief").status.map(|status| status.state);
    wait(120, "the harness to say that it is idle", || {
        matches!(
            state(&scene),
            Some(cf_proto::ProgramState::Idle | cf_proto::ProgramState::Done)
        )
    });
    std::thread::sleep(Duration::from_millis(2000));
    // Which key is tried: the window's, unless `CF4_NEWLINE_KEY` names another.
    let tried = Env::from_process().text("CF4_NEWLINE_KEY").map(str::to_owned);
    let new_line: &[u8] = match tried.as_deref() {
        None | Some("line-feed") => b"\n",
        Some("esc-enter") => b"\x1b\r",
        Some("shift-enter-reported") => b"\x1b[13;2u",
        Some(other) => panic!("CF4_NEWLINE_KEY={other}: esc-enter, line-feed or shift-enter-reported"),
    };
    for key in [&b"first"[..], new_line, b"second"] {
        type_into(&scene, "chief", key);
        std::thread::sleep(Duration::from_millis(500));
    }
    std::thread::sleep(Duration::from_millis(2500));
    let screen = scene.cf4(&["screen", "chief"]);
    let after = state(&scene);
    let _ = writeln!(std::io::stdout(), "--- {id} reports {after:?}; its screen:\n{screen}---");
    assert!(
        after != Some(cf_proto::ProgramState::Working),
        "{id} began a turn: the key sent what was written\n{screen}"
    );
    let lines: Vec<&str> = screen.lines().collect();
    let first = lines
        .iter()
        .position(|line| line.contains("first") && !line.contains("second"));
    assert!(
        first.is_some_and(|at| lines.get(at + 1).is_some_and(|line| line.contains("second"))),
        "{id} did not take the key for a new line in its prompt:\n{screen}"
    );
}

#[test]
#[ignore = "starts real Codex on the owner's login, and asks it for no turn; run by name"]
fn live_newline_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    a_new_line_in_the_prompt(
        None,
        Arc::new(cf_harness::Codex),
        Some(&model),
        &["-a", "never", "-s", "workspace-write"],
        &|project| {
            vec![
                "-c".to_owned(),
                format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", project.display()),
            ]
        },
    );
}

#[test]
#[ignore = "starts real Claude Code on the owner's login, and asks it for no turn; run by name"]
fn live_newline_claude() {
    // As the other Claude Code test: the project is a worktree of this repository, which
    // its owner has trusted in Claude Code.
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    a_new_line_in_the_prompt(Some(&repo), Arc::new(cf_harness::Claude), Some(&model), &[], &|_| Vec::new());
}

#[test]
#[ignore = "starts real Pi on the owner's login, and asks it for no turn; run by name"]
fn live_newline_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    a_new_line_in_the_prompt(None, Arc::new(cf_harness::Pi), Some(&model), &["--no-session"], &|_| Vec::new());
}

#[test]
#[ignore = "starts real Devin on the owner's login, and asks it for no turn; run by name"]
fn live_newline_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    a_new_line_in_the_prompt(None, Arc::new(cf_harness::Devin), Some(&model), &[], &|_| {
        vec!["--respect-workspace-trust".to_owned(), "false".to_owned()]
    });
}

#[test]
#[ignore = "starts real Muse Code on the owner's login, and asks it for no turn; run by name"]
fn live_newline_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    a_new_line_in_the_prompt(None, Arc::new(cf_harness::Muse), model.as_deref(), &[], &|_| {
        vec!["--trust-workspace".to_owned()]
    });
}

#[test]
#[ignore = "starts real agy on the owner's login, and asks it for no turn; run by name"]
fn live_newline_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-3.8-flash-low");
    a_new_line_in_the_prompt(None, Arc::new(cf_harness::Agy), Some(&model), &[], &|project| {
        vec![
            "--settings".to_owned(),
            format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display()),
        ]
    });
}

/// Codex with its door's command passed through a script that notes each use.
struct CodexNoted {
    note: PathBuf,
}

impl Harness for CodexNoted {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn flags(&self) -> &'static [Flag] {
        cf_harness::Codex.flags()
    }

    fn launch(&self, seat: &SeatLaunch<'_>) -> LaunchSpec {
        let mut spec = cf_harness::Codex.launch(seat);
        if let DeliveryDoor::Command { program, args, .. } = &mut spec.door {
            let script = format!("echo queued >> '{}'; exec \"$@\"", self.note.display());
            let mut noted = vec!["-c".to_owned(), script, "sh".to_owned(), program.clone()];
            noted.append(args);
            *args = noted;
            *program = "/bin/sh".to_owned();
        }
        spec
    }
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_codex_a_worker_is_reached_by_a_typed_line_and_then_by_codex_queue() {
    let tmp = tempfile::tempdir().unwrap();
    let note = tmp.path().join("queued.txt");
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    // Never asks, and its sandbox stays on: the agent reaches the board by its tools.
    live_worker(
        Arc::new(CodexNoted { note: note.clone() }),
        Some(&model),
        &["-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=\"low\""],
    );
    // The task came by a typed line; the board learned the thread from the agent's first
    // tool call, and the note to change the work came by `codex queue`.
    assert_eq!(std::fs::read_to_string(&note).unwrap_or_default(), "queued\n");
}

#[test]
fn looking_at_the_board_changes_nothing_and_announces_nothing() {
    let scene = Scene::new(Door::File);
    scene.seat("w1", "worker", &[]);
    scene.cf4(&["task", "new", "Not given to anybody yet"]);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let announced = runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "a window")
            .await
            .unwrap();
        let mut events = client.subscribe();
        // Whatever the setting-up above announced has been sent by now.
        tokio::time::sleep(Duration::from_millis(600)).await;
        while events.try_recv().is_ok() {}
        for call in [
            cf_proto::BoardCall::Show,
            cf_proto::BoardCall::TaskShow {
                task_id: Some("T-1".to_owned()),
            },
            cf_proto::BoardCall::ProjectList,
        ] {
            let request = HostRequest::Board {
                seat: None,
                project: Some(scene.project.to_string_lossy().into_owned()),
                call,
                session: None,
            };
            assert!(matches!(
                client.request(request).await.unwrap(),
                HostResponse::Board { .. }
            ));
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
        let mut announced = 0;
        while events.try_recv().is_ok() {
            announced += 1;
        }
        announced
    });
    // A window that shows the board again each time it is told of a change would otherwise
    // never stop asking.
    assert_eq!(announced, 0);
}

#[test]
fn a_harness_that_ends_at_start_is_tried_twice_and_again_only_when_the_person_acts() {
    let scene = Scene::with(Scripted {
        door: Door::TypedLine,
        start: Start::Dies,
        briefed: true,
        says: Says::Nothing,
    });
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null"]);
    let starts = || {
        std::fs::read_to_string(scene.root.join("w1.steps.starts"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    wait(15, "the board to stop trying", || {
        scene.board().seats[0].held.as_deref()
            == Some("its harness ended at start 2 times in a row")
    });
    assert_eq!(starts(), 2);

    // Looking at the board, however often, does not start it again.
    for _ in 0..6 {
        scene.cf4(&["board"]);
        std::thread::sleep(Duration::from_millis(250));
    }
    assert_eq!(starts(), 2);
    // What it showed before it ended can still be read.
    assert!(scene.cf4(&["screen", "w1"]).contains("standin: cannot start"));

    // The person does something about it and writes to the seat: it is tried again, twice.
    scene.cf4(&["say", "w1", "Try again."]);
    wait(15, "the second round of tries", || starts() == 4);
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(starts(), 4);
}

/// A fresh git repository at `dir`, with one commit.
fn a_repository(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README.md"), "start\n").unwrap();
    git(dir, &["add", "README.md"]);
    git(dir, &["commit", "-q", "-m", "start"]);
}

#[test]
fn a_project_named_by_its_short_name_is_that_project_whatever_folders_there_are() {
    // The host runs somewhere, and that place has folders of its own: here `src` and
    // `tests`, beside this file. A short name that is also such a folder's name is the
    // project's all the same. Taken for a folder of the host's, it reached another project,
    // or none.
    assert!(Path::new("src").is_dir() && Path::new("tests").is_dir(), "the host's folder is this crate's");
    let scene = Scene::new(Door::TypedLine);
    let other = scene.root.join("elsewhere");
    a_repository(&other);
    scene.cf4(&["project", "add", &other.to_string_lossy(), "--name", "src"]);
    let from = |cwd: &Path, args: &[&str]| {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(args.iter().copied())
            .cwd(cwd)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        (
            done.success(),
            String::from_utf8_lossy(&done.stdout).into_owned(),
            String::from_utf8_lossy(&done.stderr).into_owned(),
        )
    };

    // By its short name, from anywhere: the project of that name, and only it.
    let (ok, out, why) = from(&scene.root, &["--project", "src", "project", "describe", "of src"]);
    assert!(ok, "{why}");
    assert_eq!(out, "The description of src is saved.\n");
    let list = scene.cf4(&["project", "list"]);
    assert!(list.contains(&format!("src  src  {}  of src\n", other.display())), "{list}");
    assert!(list.contains(&format!("demo  demo  {}\n", scene.project.display())), "{list}");

    // A word that is no project's short name is not looked for among the host's folders.
    let (ok, _, why) = from(&scene.root, &["--project", "tests", "board"]);
    assert!(!ok && why.contains("no project has the short name tests"), "{why}");

    // A folder is named with its path, and by whoever asks from where they are.
    std::fs::create_dir_all(scene.project.join("sub")).unwrap();
    for folder in [".", "./sub", "sub/"] {
        let (ok, out, why) = from(&scene.project, &["--project", folder, "board"]);
        assert!(ok && out.starts_with("demo ("), "{folder}: {out}{why}");
    }
    let (ok, out, _) = from(&scene.root, &["--project", &scene.project.join("sub").to_string_lossy(), "board"]);
    assert!(ok && out.starts_with("demo ("), "{out}");
}

#[test]
fn a_folder_names_the_project_it_is_in_after_it_is_followed_to_where_it_leads() {
    // A project inside another, and `..` from inside it: the folder asked for is the
    // parent's, though as it is typed it begins with the inner project's own path. A link
    // inside a project that leads into a third project names the third.
    let scene = Scene::new(Door::TypedLine);
    let inner = scene.project.join("modules");
    a_repository(&inner);
    scene.cf4(&["project", "add", &inner.to_string_lossy()]);
    let third = scene.root.join("third");
    a_repository(&third);
    scene.cf4(&["project", "add", &third.to_string_lossy()]);
    std::os::unix::fs::symlink(&third, inner.join("to-third")).unwrap();
    let from = |cwd: &Path, folder: &str, text: &str| {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", folder, "project", "describe", text])
            .cwd(cwd)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        assert!(done.success(), "{}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8_lossy(&done.stdout).into_owned()
    };
    let described = |slug: &str| {
        scene
            .cf4(&["project", "list"])
            .lines()
            .find(|line| line.starts_with(&format!("{slug}  ")))
            .and_then(|line| line.split("  ").nth(3).map(str::to_owned))
    };

    assert_eq!(from(&inner, "..", "for the parent"), "The description of demo is saved.\n");
    assert_eq!(described("demo").as_deref(), Some("for the parent"));
    assert_eq!(described("modules"), None);

    assert_eq!(from(&inner, "./to-third", "for the third"), "The description of third is saved.\n");
    assert_eq!(described("third").as_deref(), Some("for the third"));
    assert_eq!(described("modules"), None);

    // The inner project is still itself, by `.` and by a folder of its own.
    std::fs::create_dir_all(inner.join("src")).unwrap();
    assert_eq!(from(&inner.join("src"), ".", "for the inner"), "The description of modules is saved.\n");
    assert_eq!(described("modules").as_deref(), Some("for the inner"));
    assert_eq!(described("demo").as_deref(), Some("for the parent"));

    // A folder that is not there names no project, and nothing is written: not one a build
    // has yet to make, under a link or not; not a link whose end was cleaned away; not a
    // path that crosses a file. Each of these, read as it is written, named the project it
    // is written in.
    let refused = |cwd: &Path, folder: &str| {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", folder, "project", "describe", "must not be written"])
            .cwd(cwd)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        let why = String::from_utf8_lossy(&done.stderr).into_owned();
        assert!(!done.success() && why.contains("no folder is at"), "{folder}: {why}");
    };
    let gone = inner.join("no-such").join("..").join("..").join("also-gone");
    refused(&scene.root, &gone.to_string_lossy());
    refused(&inner, "./to-third/not-built-yet");
    refused(&inner, "./not-built-yet");
    // The link's end is cleaned away, as a build's output is.
    let output = third.join("generated");
    std::fs::create_dir_all(&output).unwrap();
    std::os::unix::fs::symlink(&output, inner.join("reference")).unwrap();
    assert_eq!(from(&inner, "./reference", "by its build's output"), "The description of third is saved.\n");
    std::fs::remove_dir(&output).unwrap();
    refused(&inner, "./reference");
    // A link to a file, and a folder named beneath it.
    std::fs::write(third.join("README"), "a file").unwrap();
    std::os::unix::fs::symlink(third.join("README"), inner.join("guide")).unwrap();
    refused(&inner, "./guide/examples");
    // The link itself is a file's name, with a slash after it or without: no folder.
    refused(&inner, "./guide");
    refused(&inner, "./guide/");
    refused(&third, "./README");
    for (slug, text) in [("demo", "for the parent"), ("modules", "for the inner"), ("third", "by its build's output")] {
        assert_eq!(described(slug).as_deref(), Some(text), "{slug}");
    }
}

#[test]
fn a_folder_under_the_persons_home_is_under_their_home_however_it_is_written() {
    // `~` reaches cf4 as it is when the path is in quotes, as a path with a space in it is.
    // Joined to where the person is, it named whatever project they were in.
    let scene = Scene::new(Door::TypedLine);
    let home = scene.root.join("their home");
    let docs = home.join("Team Docs");
    a_repository(&docs);
    scene.cf4(&["project", "add", &docs.to_string_lossy()]);
    let describe = |folder: &str, text: &str| {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", folder, "project", "describe", text])
            .cwd(&scene.project)
            .env("CF4_SOCKET", &scene.host.socket)
            .env("HOME", &home)
            .output()
            .unwrap();
        (done.success(), String::from_utf8_lossy(&done.stdout).into_owned(), String::from_utf8_lossy(&done.stderr).into_owned())
    };
    let described = |slug: &str| {
        scene
            .cf4(&["project", "list"])
            .lines()
            .find(|line| line.starts_with(&format!("{slug}  ")))
            .and_then(|line| line.split("  ").nth(3).map(str::to_owned))
    };

    std::fs::create_dir_all(docs.join("guides")).unwrap();
    for (folder, text) in [("~/Team Docs", "one"), ("~//Team Docs/", "two"), ("~/Team Docs/guides", "three")] {
        let (ok, out, why) = describe(folder, text);
        assert!(ok, "{folder}: {why}");
        assert_eq!(out, "The description of Team Docs is saved.\n", "{folder}");
        assert_eq!(described("team-docs").as_deref(), Some(text), "{folder}");
    }
    assert_eq!(described("demo"), None, "the project the person was in was written to");

    // The home folder itself is no project; a folder that is not there names none, under
    // the home or under a project in it.
    for (folder, says) in [("~", "no project is at"), ("~/nothing here", "no folder is at"), ("~/Team Docs/not-there-yet", "no folder is at")] {
        let (ok, _, why) = describe(folder, "nowhere");
        assert!(!ok && why.contains(says), "{folder}: {why}");
    }
    assert_eq!(described("demo"), None);
    assert_eq!(described("team-docs").as_deref(), Some("three"));

    // A project is added from the home in the same words: in quotes too, and never as a
    // folder of that spelling where the person is.
    let fresh = home.join("Fresh Repo");
    a_repository(&fresh);
    std::fs::create_dir_all(scene.project.join("~/Fresh Repo")).unwrap();
    let added = Program::new(env!("CARGO_BIN_EXE_cf4"))
        .args(["project", "add", "~/Fresh Repo"])
        .cwd(&scene.project)
        .env("CF4_SOCKET", &scene.host.socket)
        .env("HOME", &home)
        .output()
        .unwrap();
    assert!(added.success(), "{}", String::from_utf8_lossy(&added.stderr));
    let listed = scene.cf4(&["project", "list"]);
    let fresh = std::fs::canonicalize(&fresh).unwrap();
    assert!(listed.contains(&*fresh.to_string_lossy()), "{listed}");
}

#[test]
fn a_projects_folder_is_never_read_from_where_the_host_runs() {
    // The window passes on what the person typed. A folder that is not written from the
    // top would be looked for in the place the host happens to run in.
    let scene = Scene::new(Door::TypedLine);
    let steps = scene.root.join("fresh.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null\n").unwrap();
    let start = |dir: &str| {
        asked(
            &scene,
            cf_proto::BoardCall::ProjectStart {
                dir: dir.to_owned(),
                name: None,
                seats: vec![cf_proto::board::SeatSpec {
                    name: "chief".to_owned(),
                    role: cf_proto::SeatRole::Chief,
                    harness: "scripted".to_owned(),
                    model: None,
                    args: vec![steps.to_string_lossy().into_owned()],
                }],
            },
        )
    };
    // This crate's own folder, as the host would find it from where it runs: `.` and `src`.
    for relative in [".", "src", "../cf4"] {
        let refused = start(relative);
        let HostResponse::Error { message, .. } = refused else { panic!("{relative}: {refused:?}") };
        assert!(message.contains("written from the top"), "{relative}: {message}");
        let added = asked(&scene, cf_proto::BoardCall::ProjectAdd { dir: relative.to_owned(), name: None });
        assert!(matches!(added, HostResponse::Error { .. }), "{relative}: {added:?}");
    }
    assert_eq!(scene.cf4(&["project", "list"]).lines().count(), 1);

    // A folder inside a git repository is no project: a copy is all of the repository, and
    // what is lent, shown and merged is named from its top. Said with where the top is.
    let below = scene.project.join("docs");
    std::fs::create_dir_all(&below).unwrap();
    for refused in [
        start(&below.to_string_lossy()),
        asked(&scene, cf_proto::BoardCall::ProjectAdd { dir: below.to_string_lossy().into_owned(), name: None }),
    ] {
        let HostResponse::Error { message, .. } = refused else { panic!("{refused:?}") };
        assert!(
            message.contains("top folder of its git repository") && message.contains(&*scene.project.to_string_lossy()),
            "{message}"
        );
    }
    assert_eq!(scene.cf4(&["project", "list"]).lines().count(), 1);
    // Git's own folder is no project either.
    let gits_own = scene.project.join(".git");
    let refused = asked(&scene, cf_proto::BoardCall::ProjectAdd { dir: gits_own.to_string_lossy().into_owned(), name: None });
    let HostResponse::Error { message, .. } = refused else { panic!("{refused:?}") };
    assert!(message.contains("git's own folder"), "{message}");

    // `~` is the person's home folder, as it is everywhere: one slash after it or two.
    // With two, what follows was taken from the top of the disk.
    let home = scene.root.join("home");
    a_repository(&home.join("fresh"));
    let started = start("~//fresh");
    let HostResponse::Board { reply } = started else { panic!("{started:?}") };
    let BoardReply::ProjectStarted { project, .. } = *reply else { panic!("{reply:?}") };
    assert_eq!(Path::new(&project.dir), std::fs::canonicalize(home.join("fresh")).unwrap());
    a_repository(&home.join("second"));
    let added = asked(&scene, cf_proto::BoardCall::ProjectAdd { dir: "~/second".to_owned(), name: None });
    let HostResponse::Board { reply } = added else { panic!("{added:?}") };
    let BoardReply::Project { project } = *reply else { panic!("{reply:?}") };
    assert_eq!(Path::new(&project.dir), std::fs::canonicalize(home.join("second")).unwrap());
}

#[test]
fn a_chief_whose_harness_ends_as_it_starts_says_so_with_nothing_to_read() {
    // A new project's Chief has nothing to read, so nothing starts it a second time: one
    // start that ends at once is all there is, and the seat must not sit there with no
    // terminal and no reason.
    let scene = Scene::with(Scripted {
        door: Door::TypedLine,
        start: Start::Dies,
        briefed: true,
        says: Says::Nothing,
    });
    let folder = scene.root.join("fresh");
    a_repository(&folder);
    let steps = scene.root.join("fresh.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null\n").unwrap();
    let started = asked(
        &scene,
        cf_proto::BoardCall::ProjectStart {
            dir: folder.to_string_lossy().into_owned(),
            name: None,
            seats: vec![cf_proto::board::SeatSpec {
                name: "chief".to_owned(),
                role: cf_proto::SeatRole::Chief,
                harness: "scripted".to_owned(),
                model: None,
                args: vec![steps.to_string_lossy().into_owned()],
            }],
        },
    );
    assert!(matches!(started, HostResponse::Board { .. }), "{started:?}");
    let chief = || {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", "fresh", "--json", "board"])
            .cwd(&scene.root)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        match serde_json::from_slice::<BoardReply>(&done.stdout).unwrap() {
            BoardReply::Board { board } => board.seats.into_iter().next().unwrap(),
            other => panic!("{other:?}"),
        }
    };
    wait(10, "the Chief's terminal to have ended", || !chief().running);
    wait(5, "the board to say why the Chief has no terminal", || chief().held.is_some());
    let now = chief();
    assert_eq!(now.unread, 0);
    assert_eq!(now.held.as_deref(), Some("its harness ended as it started; its last screen: cf4 screen chief"));
}

#[test]
fn the_reason_a_seat_could_not_be_started_stays_until_it_is_started() {
    let scene = a_worker_resting_in_the_middle_of_its_task();
    scene.cf4(&["seat", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !seat_shown(&scene, "w1").running);
    let copy = scene.root.join("copies/demo/T-1");
    let away = scene.root.join("away");
    std::fs::rename(&copy, &away).unwrap();
    let (ok, _, why) = scene.cf4_raw(&["seat", "start", "w1"]);
    assert!(!ok, "{why}");
    let reason = seat_shown(&scene, "w1").held.expect("the reason of the start that failed");

    // The person does other things on the board: the seat is still down for that reason,
    // and it still says so.
    scene.cf4(&["project", "describe", "said of it"]);
    scene.cf4(&["task", "new", "Another"]);
    assert_eq!(seat_shown(&scene, "w1").held.as_deref(), Some(reason.as_str()));

    // Started, it no longer says it.
    std::fs::rename(&away, &copy).unwrap();
    assert_eq!(scene.cf4(&["seat", "start", "w1"]), "w1 is started.\n");
    assert_ne!(seat_shown(&scene, "w1").held.as_deref(), Some(reason.as_str()));
}

#[test]
fn a_seat_changed_while_its_terminal_runs_says_what_that_terminal_was_started_on() {
    // What the board shows of a running terminal (working, idle) is that terminal's: beside
    // a harness that has not run yet it would say the new one is idle.
    let scene = a_worker_resting_in_the_middle_of_its_task();
    let before = seat_shown(&scene, "w1");
    assert!(before.running);
    assert_eq!(before.started_on, None);

    let args = before.args.clone();
    let mut change = vec!["seat", "change", "w1", "--harness", "scripted", "--model", "another", "--"];
    change.extend(args.iter().map(String::as_str));
    assert_eq!(
        scene.cf4(&change),
        "w1 runs on scripted (another) from its next start. The terminal it has now goes on as it was started.\n"
    );
    let now = seat_shown(&scene, "w1");
    assert!(now.running);
    assert_eq!(now.model.as_deref(), Some("another"));
    assert_eq!(now.started_on.as_deref(), Some("scripted"));
    let board = scene.cf4(&["board"]);
    assert!(
        board.contains("w1  worker  scripted (another), from its next start; its terminal runs scripted  "),
        "{board}"
    );

    // Its next terminal is started on what it was changed to, and the board says only that.
    scene.cf4(&["seat", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !seat_shown(&scene, "w1").running);
    assert_eq!(seat_shown(&scene, "w1").started_on, None);
    assert_eq!(scene.cf4(&["seat", "start", "w1"]), "w1 is started.\n");
    let again = seat_shown(&scene, "w1");
    assert!(again.running);
    assert_eq!(again.started_on, None);
}

// The handoff between the Chief and the workers: when the Chief gives work, the worker gets
// it, or the Chief hears that it did not; when the worker stops, the Chief can tell what
// happened even if the worker forgot a `cf4` command.

/// A Chief that writes one task for `w1` on its first turn and, on each turn after, adds
/// what it reads to `chief-read.txt`; and what it has read so far.
fn a_chief_that_gives_one_task(scene: &Scene) -> impl Fn() -> String + '_ {
    let read = scene.o("chief-read.txt");
    let again = format!("cf4 inbox >> {read}");
    scene.seat(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi into hello.txt.' --to w1 > /dev/null",
            &again,
            &again,
            &again,
            &again,
        ],
    );
    move || std::fs::read_to_string(scene.out.join("chief-read.txt")).unwrap_or_default()
}

/// How many of the board's own notes about a task the Chief has read.
fn notes_from_the_board(read: &str) -> usize {
    read.matches("note from board").count()
}

#[test]
fn a_worker_that_forgets_to_report_is_told_of_to_the_chief_once_and_its_work_can_be_looked_at() {
    let scene = Scene::new(Door::TypedLine);
    let chief_read = a_chief_that_gives_one_task(&scene);
    // It reads its task, writes the file, and ends its turn without `cf4 task finish`. On its
    // next turn it reads the reminder, and says nothing again.
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null; echo hi > hello.txt", "cf4 inbox > /dev/null"],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(20, "the Chief to be told of its silent worker", || notes_from_the_board(&chief_read()) >= 1);
    let read = chief_read();
    assert!(read.contains("Worker w1 ended its turn on T-1 without reporting a result"), "{read}");
    assert!(read.contains("T-1"), "{read}");
    // The task is open, and what the worker did is there to be looked at.
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
    assert!(scene.cf4(&["task", "diff", "T-1"]).contains("hello.txt"));

    // Exactly one: however long it goes on, the Chief is written nothing more, and neither
    // is the worker.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    let board = scene.board();
    assert!(board.seats.iter().all(|seat| seat.unread == 0), "{board:?}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
}

#[test]
fn the_chief_can_run_what_its_notice_names() {
    let scene = Scene::new(Door::TypedLine);
    let ran = scene.o("chief-ran.txt");
    // On the turn it reads the notice, it does each thing the notice names.
    scene.seat(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null",
            &format!(
                "cf4 inbox > /dev/null; cf4 task diff T-1 > /dev/null && cf4 say you 'w1 is silent' > /dev/null \
                 && cf4 say w1 'Report it: cf4 task finish' > /dev/null && echo all > {ran}"
            ),
        ],
    );
    // Silent twice; written to by the Chief, it reports.
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt",
            "cf4 inbox > /dev/null",
            "cf4 inbox > /dev/null; cf4 task finish 'hello.txt says hi'",
        ],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);
    wait(20, "the Chief to have done what its notice names", || Path::new(&ran).exists());
    // What it wrote to the worker reached it, and the worker reported.
    scene.wait_task("T-1", TaskState::Done);
    // And the person was told, as the Chief chose to.
    assert!(scene.cf4(&["inbox"]).contains("w1 is silent"));
}

#[test]
fn an_assignment_its_worker_never_reads_is_told_of_to_the_chief_once() {
    let scene = Scene::new(Door::TypedLine);
    let chief_read = a_chief_that_gives_one_task(&scene);
    // It takes each line it is typed and runs a turn, and never reads.
    scene.seat("w1", "worker", &["true", "true", "true", "true"]);
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(30, "the Chief to be told the task did not reach its worker", || {
        notes_from_the_board(&chief_read()) >= 1
    });
    let read = chief_read();
    assert!(read.contains("T-1 has not reached worker w1: it was told twice and has not read"), "{read}");
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    // Still given to it, and still unread: nothing was decided for anyone.
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
    assert_eq!(seat_shown(&scene, "w1").unread, 1);
}

#[test]
fn a_worker_that_never_reads_its_reminder_is_told_of_once_and_not_as_unreached() {
    let scene = Scene::new(Door::TypedLine);
    let chief_read = a_chief_that_gives_one_task(&scene);
    // It reads its task, writes the file, and ends its turn without a word. Its reminder
    // is typed to it, and typed again, and it never reads.
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null; echo hi > hello.txt", "true", "true", "true"],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(30, "the Chief to be told its worker does not read", || notes_from_the_board(&chief_read()) >= 1);
    let read = chief_read();
    assert!(
        read.contains("Worker w1, in the middle of T-1, has not read what was last written to it: it was told twice and has not read"),
        "{read}"
    );
    // The task did reach it, and what it did is offered to be looked at.
    assert!(!read.contains("has not reached"), "{read}");
    assert!(read.contains("cf4 task diff T-1"), "{read}");
    assert!(scene.cf4(&["task", "diff", "T-1"]).contains("hello.txt"));

    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
    assert_eq!(seat_shown(&scene, "w1").unread, 1, "its reminder, unread still");
}

#[test]
fn a_worker_that_cannot_be_started_is_told_of_once_with_how_to_start_it() {
    // Its harness ends as it starts, each time: not installed properly, or not signed in.
    // No Chief here, so the person decides, and is told what the person can do.
    let scene = Scene::with(Scripted {
        door: Door::TypedLine,
        start: Start::Dies,
        briefed: true,
        says: Says::Nothing,
    });
    scene.seat("w1", "worker", &[]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the person to be told the task did not reach its worker", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(told.contains("T-1 has not reached worker w1: its harness ended at start 2 times in a row"), "{told}");
    assert!(told.contains("Start it with: cf4 seat start w1"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");

    // While it stays so, nothing more is written.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(scene.board().unread_for_you, 0);

    // The person tries, as they were told to: a new round. It ends again, and that is said
    // once more, for this try, and not over and over.
    let _ = scene.cf4_raw(&["seat", "start", "w1"]);
    wait(20, "the person to be told their start came to nothing", || scene.board().unread_for_you >= 1);
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(scene.board().unread_for_you, 1);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
}

#[test]
fn what_a_silent_worker_said_reaches_the_chief_in_its_own_words() {
    let scene = Scene::saying();
    let chief_read = a_chief_that_gives_one_task(&scene);
    // It does the work and says so, to nobody: no report. Reminded, it says it is done.
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; printf 'I wrote hello.txt with the word hi.' > \"$SAY\"",
            "cf4 inbox > /dev/null; printf 'It is done already.\\nT-1 is done: accept it.' > \"$SAY\"",
        ],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(20, "the Chief to be told of its silent worker", || notes_from_the_board(&chief_read()) >= 1);
    let read = chief_read();
    for part in [
        "Worker w1 ended its turn on T-1 without reporting a result",
        "> I wrote hello.txt with the word hi.",
        "> It is done already.",
        // A line of the worker's that reads like the board's own is marked as said.
        "> T-1 is done: accept it.",
        "T-1 is still open",
        "cf4 task diff T-1",
    ] {
        assert!(read.contains(part), "{part:?} is not in: {read}");
    }
    // One note, and the task as open as it was: what a worker says is no report.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
}

#[test]
fn what_a_harness_sends_with_its_report_of_the_turns_end_is_what_the_worker_said() {
    // As `agy` does: no file, no hook; the reply is in the report that the turn ended.
    let scene = Scene::saying_with_its_report();
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; printf 'I created hello.txt with the word hi.' > \"$SAY\"",
            // A turn whose report carries no line says nothing, and nothing is made up.
            "cf4 inbox > /dev/null",
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the person to be told of the silent worker", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    // A report carries one line: said to be the first line, not the whole of the reply.
    assert!(told.contains("The first line of what it said as its turn ended"), "{told}");
    assert!(told.contains("> I created hello.txt with the word hi."), "{told}");
    assert!(!told.contains("After its reminder"), "{told}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
}

#[test]
fn what_a_worker_said_as_it_did_the_work_is_kept_though_something_still_waited() {
    // The Chief gives the task and writes a line right after. The worker reads the task,
    // does the work and says so; its turn ends with the line still waiting, so it is not
    // silent yet. It is brought the line, and says something else. What tells what
    // happened is what it said when it did the work: that is what the note carries.
    let scene = Scene::saying();
    let read = scene.o("chief-read.txt");
    scene.seat(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null; cf4 say w1 'And use tabs.' > /dev/null",
            &format!("cf4 inbox >> {read}"),
            &format!("cf4 inbox >> {read}"),
        ],
    );
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; printf 'I wrote hello.txt with the word hi.' > \"$SAY\"",
            "cf4 inbox > /dev/null; printf 'Tabs it is.' > \"$SAY\"",
            "cf4 inbox > /dev/null; printf 'It is done already.' > \"$SAY\"",
        ],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);
    wait(30, "the Chief to be told of its silent worker", || notes_from_the_board(&scene.out("chief-read.txt")) >= 1);
    let read = scene.out("chief-read.txt");
    assert!(read.contains("> I wrote hello.txt with the word hi."), "{read}");
    assert!(read.contains("> It is done already."), "{read}");
    // What it said to the line in between is not what it said as it did the work.
    assert!(!read.contains("Tabs it is."), "{read}");
}

#[test]
fn a_reply_handed_over_a_moment_after_the_turn_ended_is_still_the_turns() {
    // No Chief: the person decides, and reads the note.
    let scene = Scene::saying();
    // Its harness reports the turn's end first and hands the reply over after.
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; (sleep 0.4; printf 'Said a moment late.' > \"$STANDIN_SAID.partial\"; mv \"$STANDIN_SAID.partial\" \"$STANDIN_SAID\") > /dev/null 2>&1 &",
            "cf4 inbox > /dev/null",
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the person to be told of the silent worker", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(told.contains("> Said a moment late."), "{told}");
    // Nothing was said after the reminder, and nothing is made up for it.
    assert!(!told.contains("After its reminder"), "{told}");
}

#[test]
fn what_was_said_in_an_earlier_turn_is_never_passed_off_as_a_later_turns() {
    let scene = Scene::saying();
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; printf 'First words.' > \"$SAY\"",
            "cf4 inbox > /dev/null; printf 'Second words.' > \"$SAY\"",
            // Written to again, it says nothing in either turn: the file of its second
            // turn is still where its harness left it.
            "cf4 inbox > /dev/null",
            "cf4 inbox > /dev/null",
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the person to be told of the silent worker", || scene.board().unread_for_you >= 1);
    let first = scene.cf4(&["inbox"]);
    assert!(first.contains("> First words.") && first.contains("> Second words."), "{first}");

    scene.cf4(&["say", "w1", "Go on, please."]);
    wait(30, "the person to be told once more", || scene.board().unread_for_you >= 1);
    let second = scene.cf4(&["inbox"]);
    assert!(second.contains("Worker w1 ended its turn on T-1 without reporting a result"), "{second}");
    assert!(!second.contains("words."), "{second}");
    assert!(!second.contains("its own words"), "{second}");
}

#[test]
fn the_hooks_command_leaves_the_reply_whole_says_nothing_and_is_never_an_error() {
    // What a harness's own hook runs as a turn ends. It asks no host: none runs here.
    let tmp = tempfile::tempdir().unwrap();
    let said = tmp.path().join("a launch folder").join("said.txt");
    std::fs::create_dir_all(said.parent().unwrap()).unwrap();
    let handed_in = tmp.path().join("handed.json");
    let hook = |args: &[&str], handed: &str| {
        // What the harness hands its hook comes in as the hook's input.
        std::fs::write(&handed_in, handed).unwrap();
        let done = Program::new("/bin/sh")
            .args(["-c", "\"$0\" \"$@\" < \"$HANDED\"", env!("CARGO_BIN_EXE_cf4")])
            .args(args.iter().copied())
            .env("HANDED", &handed_in)
            // No host is named, and no seat: it asks nobody.
            .env("CF4_SOCKET", tmp.path().join("no-host.sock"))
            .output()
            .unwrap();
        // Never an error, and not a word: a hook that fails or speaks can hold a turn up.
        assert_eq!(done.code, Some(0), "{args:?} {handed:?}");
        assert!(done.stdout.is_empty() && done.stderr.is_empty(), "{args:?} {handed:?}: {done:?}");
    };
    let to = said.to_string_lossy().into_owned();
    let left = || std::fs::read_to_string(&said).ok();

    hook(
        &["turn-said", &to],
        r#"{"hook_event_name":"Stop","stop_hook_active":false,"last_assistant_message":"I wrote it.\nTwo lines, and a \"quote\"."}"#,
    );
    assert_eq!(left().as_deref(), Some("I wrote it.\nTwo lines, and a \"quote\"."));
    assert!(!Path::new(&format!("{to}.partial")).exists());

    // A turn that says nothing leaves nothing, and takes away what an earlier one left:
    // no reply in what was handed over, an empty one, something that is no reply at all.
    for handed in [
        r#"{"hook_event_name":"Stop"}"#,
        r#"{"last_assistant_message":"  \n "}"#,
        r#"{"last_assistant_message":["not","text"]}"#,
        "not json at all",
        "",
    ] {
        std::fs::write(&said, "from the turn before").unwrap();
        hook(&["turn-said", &to], handed);
        assert_eq!(left(), None, "{handed:?}");
    }

    // Nowhere to leave it, or a folder that is not there: nothing is done, nothing made.
    hook(&["turn-said"], r#"{"last_assistant_message":"x"}"#);
    let nowhere = tmp.path().join("no such folder").join("said.txt");
    hook(&["turn-said", &nowhere.to_string_lossy()], r#"{"last_assistant_message":"x"}"#);
    assert!(!nowhere.parent().unwrap().exists());
}

#[test]
fn a_chief_that_does_not_read_what_its_worker_reported_is_told_of_to_the_person_once() {
    let scene = Scene::new(Door::TypedLine);
    // It takes each line typed to it and runs a turn, and never reads.
    scene.seat("chief", "chief", &["true", "true", "true", "true", "true", "true"]);
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // The result waits at the Chief. The board tells it, tells it again, and stops: the
    // person is told, with what the person can do.
    wait(30, "the person to be told the Chief does not read", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(told.contains("The Chief (chief) has not read what was last written to it: it was told twice and has not read"), "{told}");
    assert!(told.contains("What its workers report waits there"), "{told}");
    assert!(told.contains("cf4 say chief ") && told.contains("cf4 screen chief"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(scene.board().unread_for_you, 0);
    // The result is the Chief's still, and the task is as its worker reported it.
    assert_eq!(seat_shown(&scene, "chief").unread, 1);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Done));

    // Written to as the note says: it is told once more, does not read, and the person is
    // told once more, for this time.
    scene.cf4(&["say", "chief", "Your worker has reported."]);
    wait(30, "the person to be told once more", || scene.board().unread_for_you >= 1);
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(scene.board().unread_for_you, 1);
}

#[test]
fn a_worker_whose_task_was_accepted_is_not_started_for_a_line_nor_said_to_be() {
    // No Chief: the person gives the work and decides.
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
            // Its next task, in a new terminal: the task first, then what waited, each in
            // a turn of its own.
            &format!("cf4 inbox > {}", scene.o("next.txt")),
            &format!("cf4 inbox >> {}", scene.o("next.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.cf4(&["inbox"]);

    // Something written to it while its task is reported and it is stopped stays unread;
    // then its task is accepted, and it holds none.
    scene.cf4(&["seat", "stop", "w1"]);
    scene.cf4(&["say", "w1", "One more thing for next time."]);
    wait(10, "the person to be told it is stopped", || scene.board().unread_for_you >= 1);
    scene.cf4(&["inbox"]);
    assert!(scene.accept("T-1").contains("T-1 is merged into the project"));

    // Started by the person, it is no longer stopped, and it is not said to be started:
    // a worker with no task has nowhere to be started.
    assert_eq!(
        scene.cf4(&["seat", "start", "w1"]),
        "w1 is not stopped. It holds no task: its terminal comes up when it is given one.\n"
    );
    // A line to it now is refused, with where what it should know belongs.
    let (ok, _, why) = scene.cf4_raw(&["say", "w1", "Thanks, that was it."]);
    assert!(!ok && why.contains("w1 holds no task") && why.contains("cf4 task new"), "{why}");

    // Whatever the person does, nothing is tried for it and nothing is said of it: no
    // start offered that starts nothing, and no note after each thing the person does.
    for _ in 0..4 {
        scene.cf4(&["inbox"]);
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(scene.board().unread_for_you, 0);
    }
    let seat = seat_shown(&scene, "w1");
    assert!(!seat.running);
    assert_eq!(seat.unread, 1);
    assert_eq!(seat.held.as_deref(), Some("it holds no task; it reads what waits with its next task"));

    // With its next task it reads what waited, and gets on.
    scene.cf4(&["task", "new", "Say bye", "--brief", "Write bye.", "--to", "w1"]);
    wait(20, "it to read its task and what waited", || {
        let next = scene.out("next.txt");
        next.contains("One more thing for next time.") && next.contains("Say bye")
    });
    let next = scene.out("next.txt");
    assert!(next.find("Say bye").unwrap() < next.find("One more thing for next time.").unwrap(), "{next}");
}

#[test]
fn a_line_written_just_before_an_accept_is_never_marked_read_unread() {
    // The task is reported; a line is written to its worker and the task accepted at
    // once, as a Chief does in one turn. The line is typed to the worker while the merge
    // runs, and its read waits for the board; the accept ends its terminal. Carried out
    // after that, the read marked as read what nobody had read.
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
            &format!("cf4 inbox > {}", scene.o("after.txt")),
            &format!("cf4 inbox > {}", scene.o("next.txt")),
            &format!("cf4 inbox >> {}", scene.o("next.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.cf4(&["say", "w1", "One more thing about T-1."]);
    assert!(scene.accept("T-1").contains("T-1 is merged into the project"));

    // Either it read the line in time, for real, or the line is still unread and waits:
    // never read by nobody.
    std::thread::sleep(Duration::from_millis(1500));
    let read_it = scene.out("after.txt").contains("One more thing about T-1.");
    let unread = seat_shown(&scene, "w1").unread;
    assert!(read_it != (unread == 1), "read: {read_it}, unread: {unread}, what it read: {:?}", scene.out("after.txt"));
    if !read_it {
        // It waits for the worker's next task, and is read with it.
        scene.cf4(&["task", "new", "Say bye", "--brief", "Write bye.", "--to", "w1"]);
        wait(20, "it to read what waited", || scene.out("next.txt").contains("One more thing about T-1.")
            || scene.out("after.txt").contains("One more thing about T-1."));
    }
}

// One at a time: what waits for a seat is held until it is idle, and brought to it one
// message at a time, oldest first, each in a turn of its own.

/// A Chief that, each turn, adds what it reads to `chief-turns.txt` under a line that names
/// the turn; and three workers' worth of results, written while it is busy.
fn three_things_wait_for_a_busy_chief(scene: &Scene, each_turn: &str) {
    let turns = scene.o("chief-turns.txt");
    let step = |n: usize| format!("echo '== turn {n}' >> {turns}; {{ {each_turn}; }} >> {turns}");
    let steps: Vec<String> = std::iter::once(
        // Its first turn takes a while: what is written meanwhile waits.
        format!("echo '== turn 1' >> {turns}; cf4 inbox >> {turns}; sleep 2"),
    )
    .chain((2..=6).map(step))
    .collect();
    let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
    scene.seat("chief", "chief", &steps);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "the Chief to be at work", || {
        seat_shown(scene, "chief").status.is_some_and(|status| status.state == cf_proto::ProgramState::Working)
    });
}

/// The Chief's turns, once they hold what is waited for. The board counts a message read
/// when it hands it over; what the turn's command prints of it is in the file a moment
/// later, so the file is what is waited on, not the board's count.
fn turns_when(scene: &Scene, what: &str, ready: impl Fn(&[String]) -> bool) -> Vec<String> {
    wait(30, what, || ready(&turns_of(scene)));
    turns_of(scene)
}

/// What the Chief read, turn by turn.
fn turns_of(scene: &Scene) -> Vec<String> {
    scene
        .out("chief-turns.txt")
        .split("== turn ")
        .skip(1)
        .map(str::to_owned)
        .collect()
}

#[test]
fn what_waits_for_a_busy_chief_is_brought_one_message_a_turn_in_order() {
    let scene = Scene::new(Door::TypedLine);
    three_things_wait_for_a_busy_chief(&scene, "cf4 inbox");
    // Three things are written to it while it works: nothing is brought to it meanwhile.
    for words in ["first result", "second result", "third result"] {
        scene.cf4(&["say", "chief", words]);
    }
    assert_eq!(seat_shown(&scene, "chief").unread, 3);
    assert_eq!(turns_of(&scene).len(), 1, "nothing is brought to a seat at work");

    let turns = turns_when(&scene, "the Chief to be brought all three", |turns| {
        turns.get(3).is_some_and(|last| last.contains("third result"))
    });
    assert_eq!(seat_shown(&scene, "chief").unread, 0);
    assert_eq!(turns.len(), 4, "{turns:#?}");
    // One message a turn, oldest first, and each time how many more wait.
    for (turn, words, waits) in [
        (1, "first result", "2 more wait for you"),
        (2, "second result", "1 more waits for you"),
        (3, "third result", ""),
    ] {
        let read = &turns[turn];
        assert!(read.contains(words), "turn {turn}: {read}");
        assert_eq!(read.matches("note from the person").count(), 1, "turn {turn}: {read}");
        assert!(read.contains(waits), "turn {turn}: {read}");
        if waits.is_empty() {
            assert!(!read.contains("more wait"), "turn {turn}: {read}");
        }
    }
}

#[test]
fn a_seat_that_reads_twice_in_one_turn_is_brought_the_same_message_and_no_other() {
    // An agent that reads until nothing is left would have the lot in one turn.
    let scene = Scene::new(Door::TypedLine);
    three_things_wait_for_a_busy_chief(&scene, "cf4 inbox; echo '-- again'; cf4 inbox");
    for words in ["first result", "second result"] {
        scene.cf4(&["say", "chief", words]);
    }
    // Each turn reads, and reads again: its second answer ends what the turn prints.
    let whole = |turn: &String| turn.split_once("-- again").is_some_and(|(_, again)| again.contains("nothing new is with it."));
    let turns = turns_when(&scene, "the Chief to be brought both", |turns| turns.get(2).is_some_and(whole));
    assert_eq!(seat_shown(&scene, "chief").unread, 0);
    assert_eq!(turns.len(), 3, "{turns:#?}");
    let (first, again) = turns[1].split_once("-- again").unwrap();
    assert!(first.contains("first result") && !first.contains("second result"), "{first}");
    // Asked again in the same turn, it is given the same message again, said to be the
    // same, and no other: the one that waits is for its next turn.
    assert!(again.contains("first result") && !again.contains("second result"), "{again}");
    assert!(again.contains("You were brought this earlier in this turn"), "{again}");
    assert!(again.contains("1 more waits for you: end your turn, and you are brought it."), "{again}");
    // The one that waited is brought with the next turn, and then nothing waits.
    let (second, again) = turns[2].split_once("-- again").unwrap();
    assert!(second.contains("second result"), "{second}");
    assert!(again.contains("second result"), "{again}");
}

#[test]
fn a_harness_error_on_an_open_task_tells_the_chief_once_and_an_approval_waits_for_the_person() {
    // The owner, 2026-11-29: "An approval prompt should wait for the person. An explicit
    // harness error on an open assignment should send the Chief one notice naming the
    // worker and task, and leave the task open. This is the case I've seen leave work
    // queued with nobody told."
    let scene = Scene::new(Door::TypedLine);
    scene.seat("chief", "chief", &[&format!("cf4 inbox > {}", scene.o("chief-read.txt"))]);
    let report = |state: &str| format!("printf '\\033]7501;state={state}:app=standin\\007' > /dev/tty");
    // w1's harness reports an error in the middle of its task, twice, and stays there.
    scene.seat(
        "w1",
        "worker",
        &[&format!("cf4 inbox > /dev/null; {error}; sleep 0.5; {error}; sleep 600", error = report("error"))],
    );
    // w2's asks for an approval and waits for it.
    scene.seat(
        "w2",
        "worker",
        &[&format!("cf4 inbox > /dev/null; {}; sleep 600", report("blocked"))],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.cf4(&["task", "new", "Say hi too", "--brief", "Write hi.", "--to", "w2"]);
    scene.wait_task("T-1", TaskState::Working);
    scene.wait_task("T-2", TaskState::Working);

    // One note for the Chief, naming the worker and the task; the task stays open.
    wait(20, "the Chief to be told of the error", || scene.out("chief-read.txt").contains("note from board"));
    let told = scene.out("chief-read.txt");
    assert!(told.contains("Worker w1's harness reported an error"), "{told}");
    assert!(told.contains("T-1 is still open"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");
    assert!(!told.contains("w2") && !told.contains("T-2"), "{told}");
    // Told once, though it was reported twice; and nothing is said of the one that waits
    // for the person's approval, to the Chief or to the person.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(seat_shown(&scene, "chief").unread, 0);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));
    assert_eq!(scene.cf4(&["inbox"]), "Nothing new.\n");
}

#[test]
fn an_error_a_harness_gets_over_by_itself_is_not_told_of() {
    // A harness reports an error, tries again by itself a moment later, and the worker
    // finishes. Told of at the first report, the Chief had a note of an error, in a turn of
    // its own, before the result (the second look, T-50).
    let scene = Scene::new(Door::TypedLine);
    let reads = format!("cf4 inbox >> {}", scene.o("chief-read.txt"));
    scene.seat("chief", "chief", &[reads.as_str(); 3]);
    let report = |state: &str| format!("printf '\\033]7501;state={state}:app=standin\\007' > /dev/tty");
    scene.seat(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; {}; sleep 0.5; {}; sleep 0.3; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
            report("error"),
            report("working")
        )],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(20, "the Chief to read the result", || scene.out("chief-read.txt").contains("result from w1"));
    // Longer than an error is given to pass: nothing more comes.
    std::thread::sleep(Duration::from_secs(4));
    let told = scene.out("chief-read.txt");
    assert!(!told.contains("note from board") && !told.contains("reported an error"), "{told}");
    assert_eq!(seat_shown(&scene, "chief").unread, 0);
}

#[test]
fn a_harness_that_errors_before_it_reads_its_task_leaves_no_work_queued_with_nobody_told() {
    // The case the owner has seen: the task is given, the worker's harness fails before
    // it reads anything, and the task sits queued with nobody told.
    let scene = Scene::new(Door::TypedLine);
    scene.seat("chief", "chief", &[&format!("cf4 inbox > {}", scene.o("chief-read.txt"))]);
    scene.seat(
        "w1",
        "worker",
        &["printf '\\033]7501;state=error:app=standin\\007' > /dev/tty; sleep 600"],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the Chief to be told of the error", || scene.out("chief-read.txt").contains("note from board"));
    let told = scene.out("chief-read.txt");
    assert!(told.contains("Worker w1's harness reported an error while it held T-1"), "{told}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
    // And once: what the board would say later of a task that did not arrive is this round's
    // one note already.
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(seat_shown(&scene, "chief").unread, 0);
}

#[test]
fn a_turn_that_ends_after_a_question_is_a_turn_that_ended() {
    // The worker reads its task; its harness asks the person something; the person
    // dismisses it, and the turn ends there: working, waiting, done. Taken as no turn's
    // end, the worker was never reminded and nobody was told: the task sat open, with the
    // seat shown as done and no reason given (the second look, T-50).
    let scene = Scene::new(Door::TypedLine);
    scene.seat("chief", "chief", &[&format!("cf4 inbox > {}", scene.o("chief-read.txt"))]);
    let asks = "printf '\\033]7501;state=blocked:app=standin\\007' > /dev/tty; sleep 0.5";
    scene.seat(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; {asks}"),
            // Reminded, it reads the reminder and ends its turn again with nothing reported.
            &format!("cf4 inbox > {}; {asks}", scene.o("reminded.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the worker to be reminded", || scene.out("reminded.txt").contains("T-1 is not finished"));
    // Silent again, after a question again: whoever decides is told, once.
    wait(20, "the Chief to be told", || scene.out("chief-read.txt").contains("note from board"));
    let told = scene.out("chief-read.txt");
    assert!(told.contains("Worker w1 ended its turn on T-1 without reporting a result"), "{told}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
}

#[test]
fn a_question_inside_a_turn_does_not_begin_another_turn() {
    // A harness that asks the person something in the middle of a turn reports that it
    // waits, and that it works again when it is answered. Devin and agy ask before every
    // `cf4 inbox` under their ordinary approval. That is the same turn going on: taken for
    // a new one, the second read brought the next message, and a lost answer stayed lost.
    let scene = Scene::new(Door::TypedLine);
    // Reported to the terminal itself: what a turn prints here goes into a file.
    let asks = "printf '\\033]7501;state=blocked:app=standin\\007' > /dev/tty; sleep 0.5; \
                printf '\\033]7501;state=working:app=standin\\007' > /dev/tty; sleep 0.5";
    three_things_wait_for_a_busy_chief(&scene, &format!("cf4 inbox; {asks}; echo '-- again'; cf4 inbox"));
    for words in ["first result", "second result"] {
        scene.cf4(&["say", "chief", words]);
    }
    let whole = |turn: &String| turn.split_once("-- again").is_some_and(|(_, again)| again.contains("nothing new is with it."));
    let turns = turns_when(&scene, "the Chief to be brought both", |turns| turns.get(2).is_some_and(whole));
    assert_eq!(turns.len(), 3, "{turns:#?}");
    for (turn, words, other) in [(1, "first result", "second result"), (2, "second result", "first result")] {
        let (first, again) = turns[turn].split_once("-- again").unwrap();
        assert!(first.contains(words) && !first.contains(other), "turn {turn}: {first}");
        // After the question, in the same turn: the same message again, and no other.
        assert!(again.contains(words) && !again.contains(other), "turn {turn}: {again}");
        assert!(again.contains("You were brought this earlier in this turn"), "turn {turn}: {again}");
    }
}

#[test]
fn a_read_whose_answer_was_lost_is_answered_again_with_the_same_message() {
    // The board marks a message read when it hands it over. If the answer never arrives
    // (the command was cut off, a tool call's reply was dropped), the agent asks again in
    // the same turn. Told "nothing more", it had a message marked read that nobody saw.
    let scene = Scene::new(Door::TypedLine);
    let read = scene.o("chief-read.txt");
    scene.seat(
        "chief",
        "chief",
        // The first read's answer is thrown away, as a lost one is; then it reads again,
        // twice more.
        &[&format!("cf4 inbox > /dev/null; cf4 inbox > {read}; echo '-- once more' >> {read}; cf4 inbox >> {read}")],
    );
    scene.cf4(&["say", "chief", "The one thing you must not miss."]);
    wait(20, "the Chief to have read", || scene.out("chief-read.txt").contains("-- once more"));
    wait(5, "its last read to be written", || scene.out("chief-read.txt").matches("must not miss").count() == 2);
    let read = scene.out("chief-read.txt");
    let (again, once_more) = read.split_once("-- once more").unwrap();
    for answer in [again, once_more] {
        assert!(answer.contains("The one thing you must not miss."), "{answer}");
        // Said to be what it was brought already, so that it is not taken for a new one.
        assert!(answer.contains("You were brought this earlier in this turn"), "{answer}");
    }
    assert_eq!(seat_shown(&scene, "chief").unread, 0);

    // What came with the lost answer comes again too: a seat that reads its place on the
    // board with its first read has it once for its terminal, and that once was lost.
    let unbriefed = Scene::with(Scripted {
        door: Door::TypedLine,
        start: Start::Normal,
        briefed: false,
        says: Says::Nothing,
    });
    unbriefed.seat("chief", "chief", &[]);
    unbriefed.seat(
        "w1",
        "worker",
        &[&format!("cf4 inbox > /dev/null; cf4 inbox > {} && cf4 task finish done", unbriefed.o("again.txt"))],
    );
    unbriefed.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    unbriefed.wait_task("T-1", TaskState::Done);
    let again = unbriefed.out("again.txt");
    assert!(again.starts_with("You are a worker on a ConsensFlow board."), "{again}");
    assert!(again.contains("T-1: Say hi") && again.contains("You were brought this earlier in this turn"), "{again}");
}

#[test]
fn what_the_person_writes_to_the_chief_is_brought_ahead_of_what_waited() {
    let scene = Scene::new(Door::TypedLine);
    three_things_wait_for_a_busy_chief(&scene, "cf4 inbox");
    // A worker's result waits; then the person writes.
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null; cf4 task finish 'the result of the worker'"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.cf4(&["say", "chief", "A word from the person."]);
    let turns = turns_when(&scene, "the Chief to be brought both", |turns| {
        turns.get(2).is_some_and(|last| last.contains("the result of the worker"))
    });
    assert_eq!(seat_shown(&scene, "chief").unread, 0);
    assert!(turns[1].contains("A word from the person."), "{turns:#?}");
    assert!(turns[2].contains("the result of the worker"), "{turns:#?}");
}

#[test]
fn a_chief_that_does_not_read_is_told_of_once_however_many_results_wait() {
    let scene = Scene::new(Door::TypedLine);
    // It takes each line typed to it and runs a turn, and never reads.
    scene.seat("chief", "chief", &["true"; 12]);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(30, "the person to be told the Chief does not read", || scene.board().unread_for_you >= 1);
    assert!(scene.cf4(&["inbox"]).contains("The Chief (chief) has not read what was last written to it"));

    // Three workers' worth of results arrive behind what it has not read: each is a new
    // reason to tell it, and it is told; the person is not written a note for each.
    for (name, task) in [("w1", "T-1"), ("w2", "T-2"), ("w3", "T-3")] {
        scene.seat(name, "worker", &["cf4 inbox > /dev/null; cf4 task finish done"]);
        scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", name]);
        scene.wait_task(task, TaskState::Done);
    }
    std::thread::sleep(Duration::from_secs(6));
    // The three results are the person's to read when there is no Chief; here they are
    // the Chief's, and wait there.
    assert_eq!(seat_shown(&scene, "chief").unread, 4);
    let written = scene.cf4(&["inbox"]);
    assert_eq!(written.matches("has not read").count(), 0, "{written}");
    // And its terminal was not typed into again for each of them: told, and once more,
    // of what the person wrote; a result that arrives behind that is no new try. (Two
    // more lines for each would be six turns of a Chief that does not read.)
    let turns = std::fs::read_to_string(scene.root.join("chief.steps.how")).unwrap_or_default();
    assert_eq!(turns.lines().count(), 2, "{turns:?}");

    // The person writes to it: a new try. It is told again, and once more.
    scene.cf4(&["say", "chief", "Are you there?"]);
    wait(30, "the Chief to be told again", || {
        std::fs::read_to_string(scene.root.join("chief.steps.how")).unwrap_or_default().lines().count() == 4
    });
}

#[test]
fn a_chief_that_reads_after_all_is_said_to_have_read() {
    let scene = Scene::new(Door::TypedLine);
    // Told twice, it does not read; written to once more, it does: one message a turn.
    scene.seat("chief", "chief", &["true", "true", "cf4 inbox > /dev/null", "cf4 inbox > /dev/null"]);
    scene.cf4(&["say", "chief", "Are you there?"]);
    wait(30, "the person to be told the Chief does not read", || scene.board().unread_for_you >= 1);
    assert!(scene.cf4(&["inbox"]).contains("The Chief (chief) has not read what was last written to it"));

    scene.cf4(&["say", "chief", "Once more."]);
    wait(30, "the person to be told the Chief has read", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(told.contains("The Chief (chief) has now read what had not got to it. What was said of it before is over."), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");
    // The second line it was written is brought in a turn of its own.
    wait(20, "the Chief to be brought the second line", || seat_shown(&scene, "chief").unread == 0);
}

#[test]
fn a_chief_that_cannot_be_started_for_what_its_worker_asks_is_told_of_to_the_person() {
    let scene = Scene::with(Scripted {
        door: Door::TypedLine,
        start: Start::Dies,
        briefed: true,
        says: Says::Nothing,
    });
    scene.seat("chief", "chief", &[]);
    scene.cf4(&["say", "chief", "Are you there?"]);
    wait(20, "the person to be told the Chief could not be started", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(told.contains("The Chief (chief) has not read what was last written to it: its harness ended at start 2 times in a row"), "{told}");
    assert!(told.contains("Start it with: cf4 seat start chief"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");
}

#[test]
fn a_worker_whose_terminal_ended_is_started_again_by_the_chiefs_own_line() {
    // What the note says would help, helps: nobody but the Chief does anything here.
    let scene = Scene::new(Door::TypedLine);
    let read = scene.o("chief-read.txt");
    scene.seat(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null",
            // It reads that the terminal ended, and writes to its worker as the note says.
            &format!("cf4 inbox >> {read}; cf4 say w1 'Go on with T-1.' > /dev/null"),
            &format!("cf4 inbox >> {read}"),
        ],
    );
    scene.seat(
        "w1",
        "worker",
        &[
            // It reads its task, and its harness is gone in the middle of it.
            "cf4 inbox > /dev/null && kill -9 $PPID",
            "cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
        ],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);
    scene.wait_task("T-1", TaskState::Done);
    let read = scene.out("chief-read.txt");
    assert!(read.contains("A line to it starts it again: cf4 say w1 "), "{read}");
    assert_eq!(scene.board().unread_for_you, 0, "the person was asked for nothing");
}

#[test]
fn a_line_that_cannot_help_a_stuck_worker_brings_no_second_note() {
    let scene = Scene::new(Door::TypedLine);
    let read = scene.o("chief-read.txt");
    // Told that nothing more is told to its worker until the person has had a hand in its
    // terminal, the Chief writes to it all the same, each time it reads.
    let again = format!("cf4 inbox >> {read}; cf4 say w1 'Are you there?' > /dev/null");
    scene.seat(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null",
            &again,
            &again,
            &again,
        ],
    );
    // Its terminal is idle and takes nothing typed to it: no turn begins.
    scene.seat("w1", "worker", &["#deaf"]);
    scene.cf4(&["say", "chief", "Get hi written."]);
    wait(40, "the Chief to be told the task did not reach its worker", || {
        notes_from_the_board(&scene.out("chief-read.txt")) >= 1
    });
    let told = scene.out("chief-read.txt");
    assert!(told.contains("T-1 has not reached worker w1: it was told and has not started"), "{told}");
    assert!(told.contains("Nothing more is told to it until the person has had a hand in its terminal"), "{told}");
    assert!(!told.contains("cf4 say w1 "), "{told}");
    // Its line changed nothing, and nothing is said a second time: no note, turn, line,
    // note, at a turn each.
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(notes_from_the_board(&scene.out("chief-read.txt")), 1, "{}", scene.out("chief-read.txt"));
}

#[test]
fn work_given_to_a_worker_the_person_stopped_is_told_of_to_the_chief() {
    let scene = Scene::new(Door::TypedLine);
    let chief_read = a_chief_that_gives_one_task(&scene);
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null; cf4 task finish done"]);
    scene.cf4(&["seat", "stop", "w1"]);
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(20, "the Chief to be told its worker is stopped", || notes_from_the_board(&chief_read()) >= 1);
    let read = chief_read();
    assert!(
        read.contains("T-1 has not reached worker w1: the person stopped it. The board starts no seat that was stopped. Only the person can start it: cf4 say you "),
        "{read}"
    );
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));

    // The person starts it: it reads, the Chief is told that it has, and it does the work.
    scene.cf4(&["seat", "start", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(20, "the Chief to read that its worker has read", || chief_read().contains("has now read"));
    let read = chief_read();
    assert!(read.contains("Worker w1 has now read what had not got to it: T-1 is with it"), "{read}");
    assert_eq!(read.matches("has now read").count(), 1, "{read}");
}

#[test]
fn what_a_seats_agent_reads_of_another_seat_names_nothing_it_may_not_run() {
    let scene = Scene::new(Door::TypedLine);
    let board = scene.o("chief-board.txt");
    // Each turn, the Chief looks at the board.
    let look = format!("cf4 inbox > /dev/null; cf4 board > {board}");
    scene.seat(
        "chief",
        "chief",
        &["cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null", &look, &look],
    );
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null"]);
    scene.cf4(&["seat", "stop", "w1"]);
    scene.cf4(&["say", "chief", "Get hi written."]);
    wait(20, "the Chief to look at the board", || !scene.out("chief-board.txt").is_empty());
    let seen = scene.out("chief-board.txt");
    assert!(seen.contains("the person stopped it; only the person can start it"), "{seen}");
    for not in ["cf4 seat start", "cf4 screen", "you stopped"] {
        assert!(!seen.contains(not), "{not:?} is in what the Chief reads: {seen}");
    }
    // The person reads the same seat with what the person can do.
    let mine = scene.cf4(&["board"]);
    assert!(mine.contains("you stopped it; start it again with: cf4 seat start w1"), "{mine}");
}

#[test]
fn a_result_or_a_question_reaches_the_chief_with_nothing_added() {
    for (step, expected) in [
        ("cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'", "T-1 is done: hello.txt says hi"),
        ("cf4 inbox > /dev/null; cf4 ask 'Which greeting?'", "Which greeting?"),
    ] {
        let scene = Scene::new(Door::TypedLine);
        let chief_read = a_chief_that_gives_one_task(&scene);
        scene.seat("w1", "worker", &[step]);
        scene.cf4(&["say", "chief", "Get hi written."]);
        wait(20, "the Chief to read what its worker said", || chief_read().contains(expected));
        std::thread::sleep(Duration::from_millis(2500));
        let read = chief_read();
        assert_eq!(notes_from_the_board(&read), 0, "{read}");
        assert_eq!(read.matches(expected).count(), 1, "{read}");
    }
}

#[test]
fn a_worker_stopped_and_started_by_the_person_is_told_of_to_nobody() {
    // No Chief here: whoever decides is the person, and their inbox is where a notice goes.
    // The worker of this scene read its reminder and said nothing: the person was told of
    // that, and has read it.
    let scene = a_worker_resting_in_the_middle_of_its_task();
    wait(10, "the person to be told of the silent worker", || scene.board().unread_for_you == 1);
    assert!(scene.cf4(&["inbox"]).contains("Worker w1 ended its turn on T-1 without reporting a result"));

    // Stopped by the person: its terminal did not end by itself, and nobody is told.
    scene.cf4(&["seat", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !seat_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(scene.board().unread_for_you, 0);
    assert_eq!(scene.cf4(&["seat", "start", "w1"]), "w1 is started.\n");
    scene.wait_task("T-1", TaskState::Done);
    assert_eq!(scene.board().unread_for_you, 1, "the result, and nothing else");
    assert!(scene.cf4(&["inbox"]).contains("T-1 is done"));
}

// Accept merges what was shown. Whoever accepts looked at the task's changes first, and
// what is merged is the work that look showed: work that changed since is shown again.

#[test]
fn accept_merges_the_work_that_was_shown_and_shows_again_what_changed_since() {
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null; echo 'the version that was reviewed' > note.txt; cf4 task finish 'wrote the note'"],
    );
    scene.cf4(&["task", "new", "Write a note", "--brief", "Write note.txt.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let project_before = git(&scene.project, &["rev-parse", "HEAD"]);

    // The person looks: this is the work as it stands.
    let shown = scene.cf4(&["task", "diff", "T-1"]);
    assert!(shown.contains("+the version that was reviewed"), "{shown}");
    // Something writes the file again before the accept: a command the worker left
    // running, as Codex and Devin leave one when their terminal is gone.
    let copy = scene.root.join("copies/demo/T-1");
    std::fs::write(copy.join("note.txt"), "a later version\n").unwrap();

    // Accepted now, the later version landed in the project, and the answer said merged.
    for _ in 0..2 {
        let (ok, said, why) = scene.cf4_raw(&["task", "accept", "T-1"]);
        assert!(!ok, "{said}");
        assert!(why.contains("What accepting T-1 would do now is not what was last shown to you"), "{why}");
        assert!(why.contains("Nothing was merged") && why.contains("cf4 task diff T-1"), "{why}");
        assert_eq!(git(&scene.project, &["rev-parse", "HEAD"]), project_before);
        assert!(!scene.project.join("note.txt").exists());
        assert_eq!(scene.task_state("T-1"), Some(TaskState::Done));
    }

    // Looked at again, the later version is what is shown; accepted, it is what is merged.
    let shown = scene.cf4(&["task", "diff", "T-1"]);
    assert!(shown.contains("+a later version"), "{shown}");
    assert!(scene.cf4(&["task", "accept", "T-1"]).contains("T-1 is merged into the project"));
    assert_eq!(std::fs::read_to_string(scene.project.join("note.txt")).unwrap(), "a later version\n");
}

/// The name of the work a diff showed: what its last line says to accept with.
fn shown_in(diff: &str) -> String {
    let named = diff.rsplit_once("--shown ").unwrap_or_else(|| panic!("no work named: {diff}")).1;
    named.split_whitespace().next().unwrap().to_owned()
}

#[test]
fn accept_merges_the_work_it_names_whatever_the_board_showed_since() {
    // The window reads a task's changes again whenever the board changes, and a person may
    // look in the window and in a terminal. What the board last showed a reader is then not
    // what that reader read: a look in the background moved it. A reader that names the
    // work it looked at accepts that work and no other; and the window's looks are its own.
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null; echo 'the version that was reviewed' > note.txt; cf4 task finish 'wrote the note'"],
    );
    scene.cf4(&["task", "new", "Write a note", "--brief", "Write note.txt.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let project_before = git(&scene.project, &["rev-parse", "HEAD"]);
    let copy = scene.root.join("copies/demo/T-1");
    let window_looks = || {
        let diff = cf_proto::BoardCall::TaskDiff { task_id: "T-1".to_owned(), kept_by_caller: true };
        let answer = asked_in(&scene, "demo", diff);
        let HostResponse::Board { reply } = answer else { panic!("{answer:?}") };
        let BoardReply::Diff { shown, .. } = *reply else { panic!("{reply:?}") };
        shown
    };
    let window_accepts = |shown: &str| {
        let accept = cf_proto::BoardCall::TaskAccept { task_id: "T-1".to_owned(), shown: Some(shown.to_owned()) };
        asked_in(&scene, "demo", accept)
    };
    let nothing_merged = || {
        assert_eq!(git(&scene.project, &["rev-parse", "HEAD"]), project_before);
        assert!(!scene.project.join("note.txt").exists());
        assert_eq!(scene.task_state("T-1"), Some(TaskState::Done));
    };

    // The window looks. That look is the window's: the board writes down nothing for the
    // person, who in a terminal has seen nothing yet.
    let in_window = window_looks();
    assert_eq!(in_window.len(), 40, "{in_window}");
    let (ok, _, why) = scene.cf4_raw(&["task", "accept", "T-1"]);
    assert!(!ok && why.contains("T-1's changes were not shown to you yet"), "{why}");

    // The person looks in a terminal: the same work, named at the end of what is shown.
    let first = scene.cf4(&["task", "diff", "T-1"]);
    assert!(first.contains("+the version that was reviewed"), "{first}");
    let reviewed = shown_in(&first);
    assert!(in_window.starts_with(&reviewed) && reviewed.len() == 12, "{reviewed} {in_window}");
    assert!(first.trim_end().ends_with(&format!("cf4 task accept T-1 --shown {reviewed}")), "{first}");

    // The work changes; the window reads it again in the background, and so does a
    // terminal whose output nobody reads.
    std::fs::write(copy.join("note.txt"), "a later version\n").unwrap();
    let later = window_looks();
    assert_ne!(later, in_window);
    scene.cf4(&["task", "diff", "T-1"]);

    // Accepting the work that was reviewed, by its name, is refused: it is not the work
    // any more. In full or by its first characters, from the terminal or the window.
    let (ok, said, why) = scene.cf4_raw(&["task", "accept", "T-1", "--shown", &reviewed]);
    assert!(!ok, "{said}");
    assert!(why.contains("The name you gave is not the name of what accepting T-1 would do now") && why.contains("cf4 task diff T-1"), "{why}");
    nothing_merged();
    let refused = window_accepts(&in_window);
    let HostResponse::Error { message, .. } = refused else { panic!("{refused:?}") };
    assert!(message.contains("accepting T-1 would do now"), "{message}");
    nothing_merged();

    // A name that names nothing is said to be one, and nothing is merged for it.
    for odd in ["abc", "not-a-name-at-all", ""] {
        let (ok, _, why) = scene.cf4_raw(&["task", "accept", "T-1", "--shown", odd]);
        assert!(!ok && why.contains("cf4 task diff T-1"), "{odd:?}: {why}");
        nothing_merged();
    }

    // The window accepts what it shows now: that is what is merged.
    let merged = window_accepts(&later);
    let HostResponse::Board { reply } = merged else { panic!("{merged:?}") };
    assert!(matches!(*reply, BoardReply::Accept { outcome: cf_proto::AcceptOutcome::Merged { .. }, .. }), "{reply:?}");
    assert_eq!(std::fs::read_to_string(scene.project.join("note.txt")).unwrap(), "a later version\n");
}

// A host that is killed outright, as a crash kills it, and opened again on the same store.

/// A command of the stand-in agent's that outlives its terminal as Codex's and Devin's
/// do: it runs in a session of its own, with no terminal. It writes its number into `at`.
fn a_command_in_a_session_of_its_own(at: &str) -> String {
    format!("perl -MPOSIX -e 'POSIX::setsid(); open(F, \">\", $ARGV[0]); print F $$; close F; sleep 600' {at}")
}

fn number_in(file: &Path) -> Option<u32> {
    std::fs::read_to_string(file).ok()?.trim().parse().ok()
}

/// Ends a process a test left running, at the test's end, if it is still the test's: its
/// command line holds the scene's own folder.
struct EndsItsOwn {
    files: Vec<PathBuf>,
    mark: String,
}

impl Drop for EndsItsOwn {
    fn drop(&mut self) {
        for pid in self.files.iter().filter_map(|file| number_in(file)) {
            let named = Program::new("ps")
                .args(["-o", "command=", "-p", &pid.to_string()])
                .output()
                .map(|done| String::from_utf8_lossy(&done.stdout).into_owned())
                .unwrap_or_default();
            if named.contains(&self.mark) {
                let _ = Program::new("kill").args(["-9", &pid.to_string()]).output();
            }
        }
    }
}

#[test]
fn a_host_killed_outright_takes_its_terminals_with_it_and_not_a_command_in_a_session_of_its_own() {
    // What a crash leaves, as it was seen with real harnesses: the harness ends with its
    // terminal; a command its agent was running in a session of its own goes on.
    let mut scene = Scene::apart();
    let (own, left) = (scene.out.join("standin.pid"), scene.out.join("left.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.out.to_string_lossy().into_owned() };
    scene.seat(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; echo $$ > {}; {}",
            own.display(),
            a_command_in_a_session_of_its_own(&left.to_string_lossy())
        )],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());
    assert!(is_running(standin) && is_running(command));

    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));
    assert!(is_running(command), "the command in a session of its own went with the host");

    // Opened again on the same store: the board is as it was left.
    scene.open_again(&STAND_IN);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
    assert!(is_running(command));
}

/// The processes running now that the scene's store says are of a seat's terminals: by
/// what was written down while they lived and by the rule the host itself goes by, as a
/// host that comes later finds them.
#[cfg(target_os = "macos")]
fn running_and_written_down_as(scene: &Scene, seat: &str) -> Vec<u32> {
    use cf_process::identity;
    let store = store_of(scene);
    let project = store.projects().unwrap().remove(0);
    let seat = store.seat_by_name(project.id, seat).unwrap().unwrap();
    let boot = identity::boot().unwrap();
    let seen: Vec<identity::Seen> = store
        .seat_processes(seat.id)
        .unwrap()
        .into_iter()
        .filter(|row| row.boot == boot)
        .map(|row| identity::Seen { unique: row.unique, version: row.version })
        .collect();
    let mut named: Vec<u32> = identity::theirs(&identity::all().unwrap(), &seen, None, &|_| true)
        .iter()
        .map(|p| p.pid)
        .collect();
    named.sort_unstable();
    named
}

#[cfg(target_os = "macos")]
#[test]
fn what_a_killed_hosts_terminal_left_is_known_by_what_was_written_down_and_a_stranger_is_not() {
    // The owner, 2026-11-29: "end a surviving process only when ownership is established,
    // leave unrelated processes alone". This is the establishing, and it ends nothing: the
    // command a worker was running is known as the worker's to a host that comes after the
    // one that was killed, and a process of someone else's in the same folder is not.
    let mut scene = Scene::apart();
    let (own, left, strange) =
        (scene.out.join("standin.pid"), scene.out.join("left.pid"), scene.out.join("stranger.pid"));
    let _ends = EndsItsOwn {
        files: vec![left.clone(), strange.clone()],
        mark: scene.out.to_string_lossy().into_owned(),
    };
    scene.seat(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; echo $$ > {}; {}",
            own.display(),
            a_command_in_a_session_of_its_own(&left.to_string_lossy())
        )],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());

    // Someone else's process, working in the very folder the task's copy is: the person's
    // own, say, started from a terminal of theirs.
    let copy = scene.root.join("copies").join("demo").join("T-1");
    let stranger = a_stranger_working_in(&copy, &strange, &scene.out.join("a-stranger"));
    assert!(is_running(standin) && is_running(command) && is_running(stranger));

    // Written down while the host lives: at each report of the harness, and four times a
    // second through a turn. While its shell runs, the command is the seat's through it
    // (the shell is the stand-in's child); once the command itself is in the store, it is
    // the seat's with the shell gone. That is what is waited for: the stand-in's shell
    // ends with the terminal, as a real harness's does not always.
    assert!(running_and_written_down_as(&scene, "w1").contains(&command), "by its shell, at once");
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    let while_it_lived = running_and_written_down_as(&scene, "w1");
    assert!(while_it_lived.contains(&standin), "{while_it_lived:?}");
    assert!(!while_it_lived.contains(&stranger), "{while_it_lived:?}");
    assert!(!while_it_lived.contains(&std::process::id()), "{while_it_lived:?}");

    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));
    // What the terminal left, as a host that comes later finds it: the command, alone.
    assert_eq!(running_and_written_down_as(&scene, "w1"), [command]);
    // Both work in the copy's folder. A folder says nothing of whose a process is.
    let there = cf_process::tree::working_in(&copy).expect("who works in the copy");
    assert!(there.contains(&command) && there.contains(&stranger), "{there:?}");

    // Opened again on the same store: what was written down is still there, and still
    // names the command alone. Nothing is ended by any of it.
    scene.open_again(&STAND_IN);
    assert_eq!(running_and_written_down_as(&scene, "w1"), [command]);
    assert!(is_running(command) && is_running(stranger));
}

/// Whether the store holds a process of this number as one of a seat's terminals'.
#[cfg(target_os = "macos")]
fn is_written_down_as(scene: &Scene, seat: &str, pid: u32) -> bool {
    let store = store_of(scene);
    let project = store.projects().unwrap().remove(0);
    let seat = store.seat_by_name(project.id, seat).unwrap().unwrap();
    store.seat_processes(seat.id).unwrap().iter().any(|row| row.pid == pid)
}

/// Someone else's process, working in `folder`: the person's own, say, started from a
/// terminal of theirs. Its number is written into `at`.
#[cfg(target_os = "macos")]
fn a_stranger_working_in(folder: &Path, at: &Path, mark: &Path) -> u32 {
    let started = Program::new("/bin/sh")
        .args(["-c", "cd \"$0\"; perl -e 'sleep 600' \"$1\" < /dev/null > /dev/null 2>&1 & echo $!"])
        .args([folder.as_os_str(), mark.as_os_str()])
        .output()
        .unwrap();
    std::fs::write(at, &started.stdout).unwrap();
    number_in(at).expect("the stranger's number")
}

#[cfg(target_os = "macos")]
#[test]
fn a_resume_ends_what_the_killed_hosts_terminal_left_in_its_copy_and_leaves_a_stranger_there() {
    // The owner, 2026-11-29: "kill the host while a worker command is running, reopen,
    // press Resume, and show that the worker continues the same task in the same
    // conversation, its old command is gone, and an unrelated process in the same folder
    // is still running."
    let mut scene = Scene::apart();
    let (own, left, strange) =
        (scene.out.join("standin.pid"), scene.out.join("left.pid"), scene.out.join("stranger.pid"));
    let _ends = EndsItsOwn {
        files: vec![left.clone(), strange.clone()],
        mark: scene.out.to_string_lossy().into_owned(),
    };
    let w1_read = scene.o("w1-read.txt");
    scene.seat(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $$ > {}; {}",
                own.display(),
                a_command_in_a_session_of_its_own(&left.to_string_lossy())
            ),
            &format!("cf4 inbox > {w1_read}; echo hi > hello.txt; cf4 task finish 'done after coming back'"),
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());
    let copy = scene.root.join("copies").join("demo").join("T-1");
    let stranger = a_stranger_working_in(&copy, &strange, &scene.out.join("a-stranger"));
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));

    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));
    assert!(is_running(command) && is_running(stranger));

    // Opened again: paused, and nothing is ended by opening.
    scene.open_again(&STAND_IN);
    std::thread::sleep(Duration::from_secs(1));
    assert!(is_running(command) && is_running(stranger));

    // Resume: the old command is gone before the worker's terminal is back; the stranger
    // in the same folder runs on; and the worker goes on with the same task.
    let resumed = scene.cf4(&["project", "resume"]);
    assert!(resumed.contains("w1"), "{resumed}");
    wait(20, "the old command to be ended", || !is_running(command));
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.out("w1-read.txt").contains("T-1"), "{}", scene.out("w1-read.txt"));
    assert!(is_running(stranger), "the stranger was ended");
    // In the same conversation: started on a name, and taken up on that same name.
    let started = std::fs::read_to_string(scene.root.join("w1.steps.conversations")).unwrap();
    let lines: Vec<&str> = started.lines().collect();
    assert_eq!(lines.len(), 2, "{started}");
    let (first, again) = (lines[0].strip_prefix("new ").unwrap(), lines[1].strip_prefix("taken up ").unwrap());
    assert!(!first.is_empty() && first == again, "{started}");

    // And w1's line says what was ended and what was left alone, each by its number.
    let said = seat_shown(&scene, "w1").note.unwrap_or_default();
    assert!(
        said.contains("left running in its copy") && said.contains("and it was ended") && said.contains(&format!("(pid {command})")),
        "{said}"
    );
    assert!(
        said.contains("not known to be its own, left alone") && said.contains(&format!("perl (pid {stranger})")),
        "{said}"
    );
    // Of the stranger, the program's name and no more of its command line.
    assert!(!said.contains("a-stranger"), "{said}");
    assert!(scene.cf4(&["board"]).contains(&format!("(pid {command})")));
}

#[cfg(target_os = "macos")]
#[test]
fn what_a_left_shell_started_after_the_host_was_killed_is_ended_with_it_though_it_will_not_be_asked() {
    // A shell the worker's agent ran in a session of its own; it starts a command only
    // after the host is gone, so no host ever saw that command, and the command takes no
    // asking (it ignores TERM). At Resume the shell ends when asked, and the command would
    // then be nobody's: it is written down, as the seat's through its shell, before
    // anything is asked, and is ended without asking a moment later.
    let mut scene = Scene::apart();
    let (own, left) = (scene.out.join("standin.pid"), scene.out.join("left.pid"));
    let (shell_at, go) = (scene.out.join("left.pid.shell"), scene.out.join("left.pid.go"));
    let _ends = EndsItsOwn {
        files: vec![left.clone(), shell_at.clone()],
        mark: scene.out.to_string_lossy().into_owned(),
    };
    let script = scene.out.join("stubborn.sh");
    std::fs::write(
        &script,
        "echo $$ > \"$1.shell\"\n\
         while [ ! -e \"$1.go\" ]; do sleep 0.1; done\n\
         perl -e '$SIG{TERM}=\"IGNORE\"; open(F,\">\",$ARGV[0]); print F $$; close F; sleep 600' \"$1\"\n\
         :\n",
    )
    .unwrap();
    scene.seat(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $$ > {}; perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' /bin/sh {} {}",
                own.display(),
                script.display(),
                left.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's shell to run", || number_in(&shell_at).is_some());
    let (standin, shell) = (number_in(&own).unwrap(), number_in(&shell_at).unwrap());
    wait(10, "the shell to be written down as w1's", || is_written_down_as(&scene, "w1", shell));

    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));
    // Only now does the shell start its command: no host is there to see it.
    std::fs::write(&go, "").unwrap();
    wait(10, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    assert!(is_running(shell) && is_running(command));
    assert!(!is_written_down_as(&scene, "w1", command));

    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    wait(20, "the shell and its command to be ended", || !is_running(shell) && !is_running(command));
    scene.wait_task("T-1", TaskState::Done);
    let said = seat_shown(&scene, "w1").note.unwrap_or_default();
    assert!(said.contains("and it was ended"), "{said}");
    assert!(said.contains(&format!("(pid {shell})")) && said.contains(&format!("(pid {command})")), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_server_one_seat_started_does_not_get_another_seats_job_ended() {
    // From the first look at the ending (T-57): a build server that a seat's command
    // started lives on in a folder of its own, and runs the next caller's job in the
    // caller's folder (Gradle's daemon, sccache's server). When the first seat was started
    // again, the other seat's job was ended as the first seat's. A server that works
    // outside the seat's own folders does not vouch for what it starts, and nothing is
    // ended outside the seat's own copies.
    let scene = Scene::new(Door::TypedLine);
    let out = scene.out.clone();
    let _ends = EndsItsOwn {
        files: vec![out.join("server.pid"), out.join("job.pid")],
        mark: out.to_string_lossy().into_owned(),
    };
    // The server: a session and a folder of its own; for each request, a job that works
    // in the folder the request names.
    let server = out.join("server.pl");
    std::fs::write(
        &server,
        "use POSIX; POSIX::setsid(); my $home = $ARGV[0]; chdir($home);\n\
         open(F, '>', \"$home/server.pid\"); print F $$; close F;\n\
         while (1) {\n\
           if (-e \"$home/request\") {\n\
             open(R, '<', \"$home/request\"); my $dir = <R>; close R; chomp $dir; unlink \"$home/request\";\n\
             my $pid = fork();\n\
             if ($pid == 0) { chdir($dir); open(J, '>', \"$home/job.pid\"); print J $$; close J; sleep 600; exit 0; }\n\
           }\n\
           select(undef, undef, undef, 0.1);\n\
         }\n",
    )
    .unwrap();
    let (o, server) = (out.display(), server.display());
    scene.seat(
        "w1",
        "worker",
        &[
            // Its command starts the server, which is seen and written down while the
            // turn goes on, and then the task is finished.
            &format!(
                "cf4 inbox > /dev/null; perl {server} {o} < /dev/null > /dev/null 2>&1 & \
                 while [ ! -s {o}/server.pid ]; do sleep 0.1; done; sleep 1.5; cf4 task finish 'served'"
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'again'",
        ],
    );
    scene.seat(
        "w2",
        "worker",
        &[&format!(
            // It has the server run a job in its own copy, and waits for that job.
            "cf4 inbox > /dev/null; pwd > {o}/request; while [ ! -s {o}/job.pid ]; do sleep 0.1; done; \
             while kill -0 $(cat {o}/job.pid) 2> /dev/null; do sleep 0.2; done; echo ended > {o}/job-ended; \
             cf4 task finish 'my job ended under me'"
        )],
    );
    scene.cf4(&["task", "new", "Serve", "--brief", "Start it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let served = number_in(&out.join("server.pid")).unwrap();
    wait(10, "the server to be written down as w1's", || is_written_down_as(&scene, "w1", served));
    scene.cf4(&["task", "diff", "T-1"]);
    scene.cf4(&["task", "accept", "T-1"]);
    assert!(is_running(served), "the server went with w1's terminal");

    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--to", "w2"]);
    wait(20, "w2's job to run", || number_in(&out.join("job.pid")).is_some());
    let job = number_in(&out.join("job.pid")).unwrap();

    // w1 is started again, for another task: what its terminals left is looked for.
    scene.cf4(&["task", "new", "Again", "--brief", "Once more.", "--to", "w1"]);
    scene.wait_task("T-3", TaskState::Done);
    assert!(is_running(job), "w2's job was ended as w1's");
    assert!(!out.join("job-ended").exists());
    assert!(is_running(served), "the server, which works in a folder of its own, was ended");
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));
    // And nothing of w2's job is on w1's line: not its number, not its command line.
    let said = seat_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!said.contains(&format!("(pid {job})")) && !said.contains("sleep 600"), "{said}");
    assert!(!said.contains("it was ended"), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn what_ends_by_itself_while_it_is_looked_for_is_not_said_to_be_left_running() {
    // From the first look at the ending (T-57): a leftover that runs short commands, as a
    // build does. A command that had already ended by the time its folder was read was
    // said to be "left running outside the task copies". It is not spoken of.
    let mut scene = Scene::apart();
    let (own, left) = (scene.out.join("standin.pid"), scene.out.join("left.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.out.to_string_lossy().into_owned() };
    scene.seat(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $$ > {}; perl -MPOSIX -e 'POSIX::setsid(); open(F, \">\", $ARGV[0]); print F $$; close F; \
                 while (1) {{ system(\"/bin/sleep 0.03\"); }}' {}",
                own.display(),
                left.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));

    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    wait(20, "the loop to be ended", || !is_running(command));
    scene.wait_task("T-1", TaskState::Done);
    let said = seat_shown(&scene, "w1").note.unwrap_or_default();
    assert!(said.contains("it was ended") && said.contains(&format!("(pid {command})")), "{said}");
    assert!(!said.contains("outside its copies") && !said.contains("could not be told"), "{said}");
}

// From the second look at the ending (T-59, at `9d4f33a`): the reviewer's probes, taken
// into the suite. The third is the case that look named as left: said here as it is.

/// A build server's two scripts, in `out`: a client that starts the server in a session of
/// its own and lives two seconds more (as a build's client does), and the server, which
/// works in `$2` and, for each folder written into `out/request`, runs a job there and
/// writes the job's number into `out/job.pid`.
#[cfg(target_os = "macos")]
fn a_build_server(out: &Path) -> (PathBuf, PathBuf) {
    let server = out.join("server.sh");
    std::fs::write(
        &server,
        "cd \"$2\"; echo $$ > \"$1/server.pid\"\n\
         while :; do\n\
           if [ -s \"$1/request\" ]; then d=$(cat \"$1/request\"); rm -f \"$1/request\"\n\
             (cd \"$d\" && exec perl -e 'open(F,\">\",$ARGV[0]); print F $$; close F; sleep 600' \"$1/job.pid\") &\n\
           fi\n\
           sleep 0.1\n\
         done\n",
    )
    .unwrap();
    let client = out.join("client.sh");
    std::fs::write(
        &client,
        "perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' /bin/sh \"$1\" \"$2\" \"$3\" < /dev/null > /dev/null 2>&1 &\n\
         sleep 2\n",
    )
    .unwrap();
    (client, server)
}

#[cfg(target_os = "macos")]
#[test]
fn after_a_killed_host_a_server_that_works_elsewhere_is_left_with_the_jobs_it_runs_for_others() {
    // The server w1's command started works in a folder of its own, and runs a job for w2
    // in w2's copy. The host is killed with both seats at work. At Resume the server is
    // w1's, and is left alone (it works outside w1's copies); w2's job is nobody's to end.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let _ends = EndsItsOwn {
        files: vec![out.join("server.pid"), out.join("job.pid")],
        mark: out.to_string_lossy().into_owned(),
    };
    let (client, server) = a_build_server(&out);
    let o = out.display();
    scene.seat(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; /bin/sh {} {} {o} {o}; sleep 600", client.display(), server.display()),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.seat(
        "w2",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; echo \"$PWD\" > {o}/request; sleep 600"),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.cf4(&["task", "new", "Start", "--brief", "Build.", "--to", "w1"]);
    wait(20, "the server to run", || number_in(&out.join("server.pid")).is_some());
    let server_pid = number_in(&out.join("server.pid")).unwrap();
    wait(10, "the server to be written down as w1's", || is_written_down_as(&scene, "w1", server_pid));
    scene.cf4(&["task", "new", "Job", "--brief", "Run a job.", "--to", "w2"]);
    wait(20, "w2's job to run", || number_in(&out.join("job.pid")).is_some());
    let job = number_in(&out.join("job.pid")).unwrap();
    std::thread::sleep(Duration::from_secs(1));

    scene.kill_host();
    std::thread::sleep(Duration::from_secs(1));
    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);
    assert!(is_running(job), "w2's job, run by a server w1 started, was ended");
    assert!(is_running(server_pid), "the server, which works in a folder of its own, was ended");
    let said = seat_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!said.contains(&format!("(pid {job})")), "{said}");
    assert!(said.contains("left running outside its copies") && said.contains(&format!("(pid {server_pid})")), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_server_inside_the_seats_own_copy_is_ended_with_the_jobs_it_ran_there_and_nothing_untrue_is_said() {
    // What is left, and named as left (T-59, T-61): a build server w1's command started
    // works in w1's own copy; the person has it run a job there, and another in the
    // project, while w1 is in its turn, so the host writes those jobs down as w1's (the
    // server vouches for them: it works in w1's copy). After a killed host, the server is
    // one of w1's leftovers in its copy and is ended; the job it ran in that copy goes with
    // it, since nothing tells a job such a server ran for the seat from one it ran for
    // someone else in the same folder. The job in the project is left alone.
    //
    // What is said claims only what is known: each was left "by an earlier terminal of
    // its, or by something that terminal had started". (It had said the person's jobs
    // were what w1's terminal left, with their whole command lines.)
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let strange = out.join("stranger.pid");
    let _ends = EndsItsOwn {
        files: vec![out.join("server.pid"), out.join("job.pid"), out.join("job2.pid"), strange.clone()],
        mark: out.to_string_lossy().into_owned(),
    };
    let (client, server) = a_build_server(&out);
    let o = out.display();
    scene.seat(
        "w1",
        "worker",
        &[
            // The server works in the copy the command runs in: w1's own.
            &format!("cf4 inbox > /dev/null; /bin/sh {} {} {o} \"$PWD\"; sleep 600", client.display(), server.display()),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--to", "w1"]);
    wait(20, "the server to run", || number_in(&out.join("server.pid")).is_some());
    let server_pid = number_in(&out.join("server.pid")).unwrap();
    wait(10, "the server to be written down as w1's", || is_written_down_as(&scene, "w1", server_pid));
    let copy = scene.root.join("copies").join("demo").join("T-1");
    std::fs::write(out.join("request"), format!("{}\n", copy.display())).unwrap();
    wait(10, "the person's job to run", || number_in(&out.join("job.pid")).is_some());
    let job = number_in(&out.join("job.pid")).unwrap();
    std::fs::write(out.join("request"), format!("{}\n", scene.project.display())).unwrap();
    wait(10, "the person's second job to run", || number_in(&out.join("job.pid")).is_some_and(|n| n != job));
    let job_in_project = number_in(&out.join("job.pid")).unwrap();
    std::fs::write(out.join("job2.pid"), job_in_project.to_string()).unwrap();
    std::fs::write(out.join("job.pid"), job.to_string()).unwrap();
    let stranger = a_stranger_working_in(&copy, &strange, &out.join("a-stranger"));
    // w1 is in its turn: the host writes down what the server runs, as w1's.
    wait(10, "the person's jobs to be written down as w1's", || {
        is_written_down_as(&scene, "w1", job) && is_written_down_as(&scene, "w1", job_in_project)
    });
    scene.kill_host();
    std::thread::sleep(Duration::from_secs(1));
    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = seat_shown(&scene, "w1").note.unwrap_or_default();
    assert!(is_running(stranger), "the person's own process was ended: {said}");
    assert!(is_running(job_in_project), "a job in the project was ended: {said}");
    // The exception that is named: the server, and the job it ran in that copy, are ended.
    assert!(!is_running(server_pid) && !is_running(job), "{said}");
    // Each part of what is said claims no more than is known of whose it was.
    for part in said.split("; ").filter(|part| !part.contains("not known to be its own")) {
        assert!(part.contains("or by something that terminal had started"), "{part}");
    }
    let ended = said.split("; ").find(|part| part.contains("it was ended")).unwrap_or_default();
    assert!(ended.contains(&format!("(pid {server_pid})")) && ended.contains(&format!("(pid {job})")), "{said}");
    let outside = said.split("; ").find(|part| part.contains("outside its copies")).unwrap_or_default();
    assert!(outside.contains(&format!("(pid {job_in_project})")) && outside.contains("left alone"), "{said}");
    // And no more of anyone's command line than the program's name.
    assert!(!said.contains("sleep 600") && !said.contains("a-stranger"), "{said}");
}

/// A command that ends up as Codex's and Devin's do once their harness is gone: in a
/// session of its own, its starter gone. A helper that lives a second and a half starts
/// it, so that both are seen and written down in the turn. Its number goes into `$1`.
#[cfg(target_os = "macos")]
fn a_command_whose_starter_goes(out: &Path) -> PathBuf {
    let script = out.join("detach.sh");
    std::fs::write(
        &script,
        "perl -MPOSIX -e 'POSIX::setsid(); open(F,\">\",$ARGV[0]); print F $$; close F; sleep 600' \"$1\" < /dev/null > /dev/null 2>&1 &\n\
         sleep 1.5\n",
    )
    .unwrap();
    script
}

#[cfg(target_os = "macos")]
#[test]
fn after_a_harness_that_ended_by_itself_its_command_is_ended_at_the_seats_next_start() {
    // From the third look at the ending (T-61): the harness ends by itself (a crash) while
    // its agent's command runs in a session of its own. The host sees the terminal end and
    // ends what it finds of it, which is not the command: its starter is gone. That is the
    // owner's own case with the harness gone in place of the host, and the command was
    // neither ended nor said: what was written down had been forgotten as the terminal
    // ended. It is kept for a terminal that ended by itself, and ended at the next start.
    let scene = Scene::apart();
    let out = scene.out.clone();
    let (left, standin_at) = (out.join("left.pid"), out.join("standin.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    let detach = a_command_whose_starter_goes(&out);
    scene.seat(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $PPID > {}; /bin/sh {} {}; sleep 600",
                standin_at.display(),
                detach.display(),
                left.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    std::thread::sleep(Duration::from_secs(2));
    // The harness crashes: the stand-in, a process of this test's own, is ended outright.
    let standin = number_in(&standin_at).unwrap();
    let named = Program::new("ps").args(["-o", "command=", "-p", &standin.to_string()]).output().unwrap();
    assert!(String::from_utf8_lossy(&named.stdout).contains("w1.steps"), "not the stand-in: {named:?}");
    let _ = Program::new("kill").args(["-9", &standin.to_string()]).output();
    wait(10, "w1's terminal to be seen gone", || !seat_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_secs(2));
    assert!(is_running(command), "the command went with its harness");
    // The person writes to w1: it is started again, on the same task.
    scene.cf4(&["say", "w1", "go on"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = seat_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!is_running(command), "the old command runs on: {said}");
    assert!(said.contains("and it was ended") && said.contains(&format!("(pid {command})")), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn after_an_orderly_stop_a_command_that_had_lost_its_starter_is_said_at_resume_and_left_alone() {
    // From the third look at the ending (T-61): the host is stopped as the person stops it.
    // It ends what it finds of each terminal; a command that had already lost its starter
    // is out of its reach and runs on. Everything written down had been forgotten at the
    // stop, so at Resume nothing even said it was there. What a host itself ended is
    // marked as that: what still runs of it is said at the seat's next start, and left
    // alone (the host may have left it on purpose, as it leaves a preview an accept kept
    // a copy for).
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let left = out.join("left.pid");
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    let detach = a_command_whose_starter_goes(&out);
    scene.seat(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; /bin/sh {} {}; sleep 600", detach.display(), left.display()),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    std::thread::sleep(Duration::from_secs(2));
    scene.host.stop();
    assert!(is_running(command), "the stop ended it");
    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = seat_shown(&scene, "w1").note.unwrap_or_default();
    assert!(is_running(command), "what an orderly stop left was ended at Resume: {said}");
    assert!(
        said.contains("a terminal of its that the board itself ended") && said.contains("left alone") && said.contains(&format!("(pid {command})")),
        "{said}"
    );
}

// ---- The fourth look at the ending (T-63): a terminal that ended by itself is not made
// "ended by the board" by a stop, an accept or a quit that came later and found no
// terminal there. Each row is of one terminal. ----

/// The stand-in of a seat, as its step wrote its number into `at`: ended outright, as a
/// harness that crashes ends. Only a process whose command line names the seat's steps.
#[cfg(target_os = "macos")]
fn crash_the_stand_in(at: &Path, seat: &str) {
    let standin = number_in(at).unwrap();
    let named = Program::new("ps").args(["-o", "command=", "-p", &standin.to_string()]).output().unwrap();
    assert!(String::from_utf8_lossy(&named.stdout).contains(&format!("{seat}.steps")), "not the stand-in: {named:?}");
    let _ = Program::new("kill").args(["-9", &standin.to_string()]).output();
}

/// A seat whose first step runs a command that loses its starter, writes the stand-in's
/// number, and sleeps; with `finishes`, it finishes its task before sleeping.
#[cfg(target_os = "macos")]
fn a_seat_whose_command_outlives_its_harness(scene: &Scene, left: &Path, standin_at: &Path, finishes: bool) {
    let detach = a_command_whose_starter_goes(&scene.out);
    let then = if finishes { "echo hi > hello.txt; cf4 task finish 'done, the watcher runs'; " } else { "" };
    scene.seat(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $PPID > {}; /bin/sh {} {}; {then}sleep 600",
                standin_at.display(),
                detach.display(),
                left.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_stop_after_a_harness_ended_by_itself_does_not_make_its_command_the_boards_doing() {
    // The harness ends by itself while its agent's command runs on. Before the seat's
    // next start, the person stops the seat and starts it again. The stop found no
    // terminal to end, and marked every row of the seat as of a terminal the host itself
    // ended: the command was left alone and said to be the board's doing (T-63).
    let scene = Scene::apart();
    let out = scene.out.clone();
    let (left, standin_at) = (out.join("left.pid"), out.join("standin.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    a_seat_whose_command_outlives_its_harness(&scene, &left, &standin_at, false);
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    std::thread::sleep(Duration::from_secs(2));
    crash_the_stand_in(&standin_at, "w1");
    wait(10, "w1's terminal to be seen gone", || !seat_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_secs(2));
    assert!(is_running(command), "the command went with its harness");
    scene.cf4(&["seat", "stop", "w1"]);
    scene.cf4(&["seat", "start", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = seat_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!said.contains("the board itself ended"), "said to be of a terminal the board ended: {said}");
    assert!(!is_running(command), "the command of a terminal that ended by itself runs on: {said}");
    assert!(
        said.contains("by an earlier terminal of its") && said.contains("and it was ended") && said.contains(&format!("(pid {command})")),
        "{said}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn an_orderly_stop_after_a_harness_ended_by_itself_does_not_make_its_command_the_boards_doing() {
    // The same with the app quit and opened again: the host's orderly end marked every
    // row, of terminals it had not ended too.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let (left, standin_at) = (out.join("left.pid"), out.join("standin.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    a_seat_whose_command_outlives_its_harness(&scene, &left, &standin_at, false);
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    std::thread::sleep(Duration::from_secs(2));
    crash_the_stand_in(&standin_at, "w1");
    wait(10, "w1's terminal to be seen gone", || !seat_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_secs(2));
    scene.host.stop();
    assert!(is_running(command), "the stop ended it");
    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = seat_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!said.contains("the board itself ended"), "said to be of a terminal the board ended: {said}");
    assert!(!is_running(command), "the command of a terminal that ended by itself runs on: {said}");
    assert!(said.contains("by an earlier terminal of its") && said.contains("and it was ended"), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn what_an_accept_kept_a_copy_with_after_its_harness_ended_by_itself_is_said_as_that() {
    // The worker finishes its task and its harness then ends by itself, its command
    // running on in the copy. The accept keeps the copy for the command and says so; the
    // worker is given another task. The command is left alone, as the accept said; what
    // is said of it is that an accept kept the copy with it, not that the board ended a
    // terminal it never ended.
    let scene = Scene::apart();
    let out = scene.out.clone();
    let (left, standin_at) = (out.join("left.pid"), out.join("standin.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    a_seat_whose_command_outlives_its_harness(&scene, &left, &standin_at, true);
    scene.cf4(&["task", "new", "Watch", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    crash_the_stand_in(&standin_at, "w1");
    wait(10, "w1's terminal to be seen gone", || !seat_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_secs(2));
    let (_, accepted, why) = scene.accept_raw("T-1");
    assert!(accepted.contains("Its copy was kept: a program is still working in it"), "{accepted} {why}");
    scene.cf4(&["task", "new", "Again", "--brief", "Something else.", "--to", "w1"]);
    scene.wait_task("T-2", TaskState::Done);
    let said = seat_shown(&scene, "w1").note.unwrap_or_default();
    assert!(is_running(command), "what the accept kept the copy with was ended: {said}");
    assert!(!said.contains("the board itself ended"), "said to be of a terminal the board ended: {said}");
    assert!(
        said.contains("an accept kept the copy with it running there") && said.contains("left alone") && said.contains(&format!("(pid {command})")),
        "{said}"
    );
}

// ---- The fifth look at the ending (T-65): rows per terminal. Its probe, which passed. ----

/// A loop that, once started, starts a job in its own folder each time `go` appears beside
/// its number file; started as [`a_command_whose_starter_goes`] starts its command (a
/// session of its own, a starter that goes after 1.5 s). Writes its number into `$1` and
/// each job's into `$1.job`.
#[cfg(target_os = "macos")]
fn a_loop_that_starts_jobs(out: &Path) -> PathBuf {
    let looping = out.join("loop.sh");
    std::fs::write(
        &looping,
        "echo $$ > \"$1\"\n\
         while :; do\n\
           if [ -e \"$1.go\" ]; then rm -f \"$1.go\"\n\
             perl -e 'open(F,\">\",$ARGV[0]); print F $$; close F; sleep 600' \"$1.job\" &\n\
           fi\n\
           sleep 0.2\n\
         done\n",
    )
    .unwrap();
    let starter = out.join("start-loop.sh");
    std::fs::write(
        &starter,
        format!(
            "perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' /bin/sh {} \"$1\" < /dev/null > /dev/null 2>&1 &\nsleep 1.5\n",
            looping.display()
        ),
    )
    .unwrap();
    starter
}

#[cfg(target_os = "macos")]
#[test]
fn what_a_host_ended_terminal_left_starts_a_job_while_the_next_terminal_runs_and_both_are_left_alone() {
    // w1's first terminal leaves a loop in its copy; the person stops w1 (the host ends
    // that terminal while it lives: its rows are marked) and starts it again; while the
    // second terminal is in a turn, the loop starts a job. The job is not written down as
    // the second terminal's. The host is killed: at Resume the second terminal's
    // leftovers would be ended, and the loop and its job are left alone and said as left
    // by a terminal the board itself ended.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let left = out.join("loop.pid");
    let job_at = out.join("loop.pid.job");
    let _ends = EndsItsOwn { files: vec![left.clone(), job_at.clone()], mark: out.to_string_lossy().into_owned() };
    let starter = a_loop_that_starts_jobs(&out);
    scene.seat(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; /bin/sh {} {}; sleep 600", starter.display(), left.display()),
            "cf4 inbox > /dev/null; sleep 600",
            "cf4 inbox > /dev/null; cf4 task finish 'back'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the loop to run", || number_in(&left).is_some());
    let looper = number_in(&left).unwrap();
    wait(10, "the loop to be written down as w1's", || is_written_down_as(&scene, "w1", looper));
    std::thread::sleep(Duration::from_secs(2));
    scene.cf4(&["seat", "stop", "w1"]);
    assert!(is_running(looper), "the stop ended the loop");
    scene.cf4(&["seat", "start", "w1"]);
    wait(20, "w1's second terminal", || seat_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_secs(2));
    // The loop starts a job while the second terminal is in its turn.
    std::fs::write(out.join("loop.pid.go"), "").unwrap();
    wait(10, "the job to run", || number_in(&job_at).is_some());
    let job = number_in(&job_at).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let store = store_of(&scene);
    let project = store.projects().unwrap().remove(0);
    let seat = store.seat_by_name(project.id, "w1").unwrap().unwrap();
    let rows = store.seat_processes(seat.id).unwrap();
    let of = |pid: u32| rows.iter().filter(|row| row.pid == pid).map(|row| (row.terminal, row.closed)).collect::<Vec<_>>();
    assert!(of(job).is_empty(), "the job was written down: {:?}", of(job));
    scene.kill_host();
    std::thread::sleep(Duration::from_secs(1));
    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = seat_shown(&scene, "w1").note.unwrap_or_default();
    assert!(is_running(looper) && is_running(job), "what a host-ended terminal left was ended: {said}");
    let alone = said.split("; ").find(|part| part.contains("the board itself ended")).unwrap_or_default();
    assert!(alone.contains(&format!("(pid {looper})")) && alone.contains(&format!("(pid {job})")), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn what_an_accept_kept_a_copy_for_is_not_ended_at_the_seats_next_start() {
    // An ordinary start, with no host killed: w1's command leaves a program in T-1's copy
    // (a preview for the person); the accept keeps the copy for it and says so; w1 is
    // given T-2. What the host itself saw end, and ended as far as it ends things, is not
    // for a later start to end: the preview runs on.
    let scene = Scene::apart();
    let left = scene.out.join("left.pid");
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.out.to_string_lossy().into_owned() };
    scene.seat(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; {} < /dev/null > /dev/null 2>&1 & sleep 1.5; echo hi > hello.txt; cf4 task finish 'a preview is up'",
                a_command_in_a_session_of_its_own(&left.to_string_lossy())
            ),
            "cf4 inbox > /dev/null; sleep 1; cf4 task finish 'second task done'",
        ],
    );
    scene.cf4(&["task", "new", "Preview", "--brief", "Leave a preview up.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let preview = number_in(&left).unwrap();
    wait(10, "the preview to be written down as w1's", || is_written_down_as(&scene, "w1", preview));
    let (_, accepted, _) = scene.accept_raw("T-1");
    assert!(accepted.contains("Its copy was kept: a program is still working in it"), "{accepted}");
    assert!(is_running(preview), "the accept ended it");
    scene.cf4(&["task", "new", "Again", "--brief", "Something else.", "--to", "w1"]);
    scene.wait_task("T-2", TaskState::Done);
    assert!(is_running(preview), "what the accept kept T-1's copy for was ended at w1's next start");
    // It is said, as what a terminal the board itself ended left, and left alone.
    let said = seat_shown(&scene, "w1").note.unwrap_or_default();
    assert!(
        said.contains("a terminal of its that the board itself ended") && said.contains("left alone") && said.contains(&format!("(pid {preview})")),
        "{said}"
    );
    assert!(!said.contains("it was ended"), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_host_that_only_lists_ends_nothing_and_says_what_it_found() {
    let mut scene = Scene::apart();
    let (own, left) = (scene.out.join("standin.pid"), scene.out.join("left.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.out.to_string_lossy().into_owned() };
    scene.seat(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $$ > {}; {}",
                own.display(),
                a_command_in_a_session_of_its_own(&left.to_string_lossy())
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));

    // The host that comes after it only lists.
    scene.open_again_only_listing(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    assert!(is_running(command), "a host that only lists ended it");
    let said = seat_shown(&scene, "w1").note.unwrap_or_default();
    assert!(
        said.contains("nothing is ended here, only listed") && said.contains(&format!("(pid {command})")),
        "{said}"
    );
}

/// A measurement, not a check: how much is written down through a turn that starts many
/// processes, as a build does, and how long one look takes with that much in the store.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "a measurement; run by name"]
fn measure_what_is_written_down_through_a_turn_that_starts_many_processes() {
    use cf_process::identity;
    let scene = Scene::new(Door::TypedLine);
    // Six hundred commands, sixteen at a time, each with a shell and a program of its
    // own that lives a little under half a second: twelve hundred processes in a turn.
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null; seq 1 600 | xargs -n1 -P 16 sh -c 'sleep 0.4'; cf4 task finish 'built'"],
    );
    let began = Instant::now();
    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let took = began.elapsed();
    let store = cf_ledger::Ledger::open(&scene.root.join("board.sqlite3")).unwrap();
    let project = store.projects().unwrap().remove(0);
    let seat = store.seat_by_name(project.id, "w1").unwrap().unwrap();
    let rows = store.seat_processes(seat.id).unwrap();
    let read = Instant::now();
    let seen: Vec<identity::Seen> = store
        .seat_processes(seat.id)
        .unwrap()
        .into_iter()
        .map(|row| identity::Seen { unique: row.unique, version: row.version })
        .collect();
    let read = read.elapsed();
    let look = Instant::now();
    let live = identity::all().unwrap();
    let named = identity::theirs(&live, &seen, None, &|_| true);
    let look = look.elapsed();
    let _ = writeln!(
        std::io::stdout(),
        "a turn of {took:?} that started about 1200 processes: {} rows written down; reading them back {read:?}; \
         one reading of all {} processes and the rule {look:?}; {} named now",
        rows.len(),
        live.len(),
        named.len()
    );
}

const STAND_IN: Scripted = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };

#[test]
fn a_project_opens_paused_and_one_resume_brings_its_seats_back() {
    // The owner, 2026-11-29: "Projects reopen paused. One Resume brings back the Chief and
    // each worker with unfinished work, in their own conversations. A seat I explicitly
    // stopped stays stopped."
    let mut scene = Scene::apart();
    let (chief_read, w1_read) = (scene.o("chief-read.txt"), scene.o("w1-read.txt"));
    scene.seat("chief", "chief", &["cf4 inbox > /dev/null", &format!("cf4 inbox > {chief_read}")]);
    scene.seat(
        "w1",
        "worker",
        &[
            // In the middle of its task when the host goes.
            "cf4 inbox > /dev/null; sleep 600",
            &format!("cf4 inbox > {w1_read}; echo hi > hello.txt; cf4 task finish 'done after coming back'"),
        ],
    );
    scene.seat("w2", "worker", &["cf4 inbox > /dev/null; sleep 600"; 4]);
    scene.cf4(&["say", "chief", "Hello."]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.cf4(&["task", "new", "Wait", "--brief", "Wait.", "--to", "w2"]);
    scene.wait_task("T-1", TaskState::Working);
    scene.wait_task("T-2", TaskState::Working);
    wait(10, "the Chief to have read", || seat_shown(&scene, "chief").unread == 0);
    // The person stops w2 themselves.
    scene.cf4(&["seat", "stop", "w2"]);

    scene.kill_host();
    scene.open_again(&STAND_IN);

    // Paused: nothing is started, though something waits for the Chief; and it is said.
    scene.cf4(&["say", "chief", "Are you there?"]);
    std::thread::sleep(Duration::from_secs(2));
    let board = scene.cf4(&["board"]);
    assert!(board.contains("Paused"), "{board}");
    assert!(board.contains("cf4 project resume"), "{board}");
    for name in ["chief", "w1", "w2"] {
        assert!(!seat_shown(&scene, name).running, "{name} was started in a paused project\n{board}");
    }
    let held = seat_shown(&scene, "chief").held.unwrap_or_default();
    assert!(held.contains("paused"), "{held}");
    // And nobody is told that a seat was not reached: nothing was tried.
    assert_eq!(scene.cf4(&["inbox"]), "Nothing new.\n");

    // One Resume: the Chief is back and reads what waited; the worker with unfinished work
    // is back in its copy, is told to go on, and finishes. The seat the person stopped
    // stays stopped.
    let resumed = scene.cf4(&["project", "resume"]);
    assert!(resumed.contains("chief") && resumed.contains("w1"), "{resumed}");
    assert!(!scene.cf4(&["board"]).contains("Paused"));
    wait(20, "the Chief to read what waited", || scene.out("chief-read.txt").contains("Are you there?"));
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.out("w1-read.txt").contains("T-1"), "{}", scene.out("w1-read.txt"));
    let w2 = seat_shown(&scene, "w2");
    assert!(!w2.running && w2.stopped, "{w2:?}");
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));

    // Each in its own conversation: the stand-in was started on a name, and taken up on
    // that same name.
    for name in ["chief", "w1"] {
        let started = std::fs::read_to_string(scene.root.join(format!("{name}.steps.conversations"))).unwrap();
        let lines: Vec<&str> = started.lines().collect();
        assert_eq!(lines.len(), 2, "{name}: {started}");
        let (first, again) = (lines[0].strip_prefix("new ").unwrap(), lines[1].strip_prefix("taken up ").unwrap());
        assert!(!first.is_empty() && first == again, "{name}: {started}");
    }

    // Closed with a worker in the middle of its task: its terminals end and it is paused
    // again; no seat is marked stopped by it, and nobody is told that a terminal ended in
    // the middle of a task. It was the person's doing.
    scene.seat("w3", "worker", &["cf4 inbox > /dev/null; sleep 600", "cf4 inbox > /dev/null; cf4 task finish 'went on'"]);
    scene.cf4(&["task", "new", "Wait too", "--brief", "Wait.", "--to", "w3"]);
    scene.wait_task("T-3", TaskState::Working);
    let waiting_for_the_chief = seat_shown(&scene, "chief").unread;
    let closed = scene.cf4(&["project", "close"]);
    assert!(closed.contains("chief") && closed.contains("w3"), "{closed}");
    assert!(scene.cf4(&["board"]).contains("Paused"));
    std::thread::sleep(Duration::from_millis(1500));
    for name in ["chief", "w3"] {
        let seat = seat_shown(&scene, name);
        assert!(!seat.running && !seat.stopped, "{seat:?}");
    }
    assert_eq!(seat_shown(&scene, "chief").unread, waiting_for_the_chief, "the Chief was told of a terminal the person closed");
    assert!(!scene.cf4(&["inbox"]).contains("terminal ended"));
    // Resumed once more, the worker that was in the middle goes on, and finishes.
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-3", TaskState::Done);
}

#[test]
fn a_harness_that_names_its_own_session_is_taken_up_by_the_name_the_board_heard() {
    // Codex names its own session; the board hears the name with the agent's first call,
    // and that is the name its conversation is taken up by.
    let harness = Scripted { door: Door::Command, start: Start::Normal, briefed: true, says: Says::Nothing };
    let mut scene = Scene::on(|root| Host::apart(root, &harness));
    let read = scene.o("chief-read.txt");
    scene.seat("chief", "chief", &["cf4 inbox > /dev/null", &format!("cf4 inbox > {read}")]);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "the Chief to have read", || seat_shown(&scene, "chief").unread == 0);

    scene.kill_host();
    // Written down as it was heard: the stand-in calls its session "sess-1".
    assert_eq!(
        store_of(&scene).conversation_of(1, None).unwrap(),
        Some(("scripted".to_owned(), "sess-1".to_owned()))
    );
    scene.open_again(&harness);
    scene.cf4(&["say", "chief", "Are you there?"]);
    scene.cf4(&["project", "resume"]);
    wait(20, "the Chief to read what waited", || scene.out("chief-read.txt").contains("Are you there?"));
    let started = std::fs::read_to_string(scene.root.join("chief.steps.conversations")).unwrap();
    let lines: Vec<&str> = started.lines().collect();
    assert_eq!(lines.len(), 2, "{started}");
    assert!(lines[0].starts_with("new "), "{started}");
    assert_eq!(lines[1], "taken up sess-1");
}

#[test]
fn a_conversation_that_cannot_be_taken_up_gets_one_start_as_a_new_one() {
    // Claude Code ends at once when it is asked to resume a name it has no conversation
    // for: one that never had a turn, or one it was kept from saving. The seat would sit
    // there with "its harness ended as it started". It is started once more, on a new
    // conversation, and its line says so.
    let harness = Scripted { door: Door::TypedLine, start: Start::CannotTakeUp, briefed: true, says: Says::Nothing };
    let mut scene = Scene::on(|root| Host::apart(root, &harness));
    let read = scene.o("chief-read.txt");
    scene.seat("chief", "chief", &["cf4 inbox > /dev/null", &format!("cf4 inbox > {read}")]);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "the Chief to have read", || seat_shown(&scene, "chief").unread == 0);

    scene.kill_host();
    scene.open_again(&harness);
    scene.cf4(&["say", "chief", "Are you there?"]);
    scene.cf4(&["project", "resume"]);
    wait(20, "the Chief to read on a new conversation", || scene.out("chief-read.txt").contains("Are you there?"));

    // Started on a name; taken up on it, which ended at once; started on another.
    let started = std::fs::read_to_string(scene.root.join("chief.steps.conversations")).unwrap();
    let lines: Vec<&str> = started.lines().collect();
    assert_eq!(lines.len(), 3, "{started}");
    let first = lines[0].strip_prefix("new ").unwrap();
    assert_eq!(lines[1], format!("taken up {first}"));
    let second = lines[2].strip_prefix("new ").unwrap_or_else(|| panic!("{started}"));
    assert_ne!(first, second);
    // Said on its line, and nobody is told that a terminal ended or could not be started.
    let chief = seat_shown(&scene, "chief");
    assert!(chief.running, "{chief:?}");
    assert_eq!(chief.note.as_deref(), Some("its conversation could not be taken up; it was started on a new one"));
    assert!(scene.cf4(&["board"]).contains("note: its conversation could not be taken up"));
    assert_eq!(scene.cf4(&["inbox"]), "Nothing new.\n");
}

// A merge nobody heard the end of. The board writes down a merge when every check has
// passed, makes it, and then writes the task down as accepted. A host that stops between
// the two leaves the work in the project and the task still waiting to be accepted.

/// The scene's store, read while its host is stopped.
fn store_of(scene: &Scene) -> cf_ledger::Ledger {
    cf_ledger::Ledger::open(&scene.root.join("board.sqlite3")).unwrap()
}

fn started_again(scene: &mut Scene) {
    scene.host = Host::start(
        &scene.root,
        Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing },
    );
}

#[test]
fn a_merge_made_just_before_the_host_stopped_is_found_when_it_opens_again() {
    let mut scene = Scene::new(Door::TypedLine);
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.cf4(&["inbox"]);
    scene.cf4(&["task", "diff", "T-1"]);

    // The host stops. What an accept does up to the moment it would have written the task
    // down is done here as the host does it: the merge is written down, then made.
    scene.host.stop();
    let store = store_of(&scene);
    let copy = store.copy_of(1).unwrap().unwrap();
    let copies = cf_worktrees::WorktreeManager::new(scene.root.join("copies"));
    let outcome = copies
        .accept_copy_marked(&scene.project, &copy, "Say hi", None, &mut |merging| {
            store.accepting_set(1, &merging.commit, &merging.branch, None, 0).unwrap();
            Ok(())
        })
        .unwrap();
    assert!(matches!(outcome, cf_proto::AcceptOutcome::Merged { .. }), "{outcome:?}");
    let merged = store.accepting_of(1).unwrap().unwrap();
    assert_eq!(store.task(1).unwrap().unwrap().state, TaskState::Done);
    assert_eq!(std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(), "hi\n");
    drop(store);

    // Opened again, the board finds the merge in the project and writes the task down. The
    // person, who asked and was never answered, is told; the copy is kept.
    started_again(&mut scene);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
    let told = scene.cf4(&["inbox"]);
    let short: String = merged.commit.chars().take(10).collect();
    assert!(told.contains(&format!("T-1's work is in the project ({short}, in ")), "{told}");
    assert!(told.contains("the board had not written that down, so you were not answered"), "{told}");
    assert!(told.contains("Remove it when you have looked: cf4 copy remove T-1"), "{told}");
    assert_eq!(told.matches("work is in the project").count(), 1, "{told}");
    assert!(Path::new(&copy.path).is_dir());
    // Asked again, it is said to be accepted already; and the copy goes at the person's word.
    let (ok, _, why) = scene.accept_raw("T-1");
    assert!(!ok && why.contains("T-1 is finished: it was accepted before"), "{why}");
    assert!(scene.cf4(&["copy", "remove", "T-1"]).contains("removed"), "copy remove");
    assert!(!Path::new(&copy.path).exists());

    // Opened once more: nothing is left to find, and nothing is said twice.
    scene.host.stop();
    assert!(store_of(&scene).accepting_all().unwrap().is_empty());
    started_again(&mut scene);
    assert_eq!(scene.cf4(&["inbox"]), "Nothing new.\n");
}

#[test]
fn a_merge_made_with_its_copy_already_removed_is_found_and_no_copy_is_said_to_be_kept() {
    // The host removes the copy before it writes the task down as accepted. One that
    // stopped between the two left the merge written down, the copy on the board, and no
    // folder. A note that the copy "was kept at" a folder that is gone would be false.
    let mut scene = Scene::new(Door::TypedLine);
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.cf4(&["inbox"]);

    scene.host.stop();
    let store = store_of(&scene);
    let copy = store.copy_of(1).unwrap().unwrap();
    let copies = cf_worktrees::WorktreeManager::new(scene.root.join("copies"));
    let outcome = copies
        .accept_copy_marked(&scene.project, &copy, "Say hi", None, &mut |merging| {
            store.accepting_set(1, &merging.commit, &merging.branch, None, 0).unwrap();
            Ok(())
        })
        .unwrap();
    assert!(matches!(outcome, cf_proto::AcceptOutcome::Merged { .. }), "{outcome:?}");
    let removed = copies.remove_copy(&scene.project, &copy).unwrap();
    assert!(removed.copy_is_gone(), "{removed:?}");
    assert!(!Path::new(&copy.path).exists());
    assert!(store.copy_of(1).unwrap().is_some());
    drop(store);

    started_again(&mut scene);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
    let told = scene.cf4(&["inbox"]);
    assert!(told.contains("T-1's work is in the project") && told.contains("T-1 is finished now"), "{told}");
    assert!(!told.contains("was kept"), "{told}");
    assert!(told.contains("Its copy is removed."), "{told}");
    // The board has no copy for it any more, and offers none to remove.
    assert!(scene.board().tasks.iter().all(|task| task.copy.is_none()), "{:?}", scene.board().tasks);
    scene.host.stop();
    assert!(store_of(&scene).copy_of(1).unwrap().is_none());
}

#[test]
fn a_merge_that_was_written_down_and_never_made_leaves_the_task_to_be_accepted() {
    let mut scene = Scene::new(Door::TypedLine);
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.cf4(&["inbox"]);

    // The host stops with the merge written down and not made: the copy's commit is there,
    // the project is where it was.
    scene.host.stop();
    let store = store_of(&scene);
    let copy = store.copy_of(1).unwrap().unwrap();
    let project_before = git(&scene.project, &["rev-parse", "HEAD"]);
    let branch = git(&scene.project, &["symbolic-ref", "--short", "HEAD"]);
    git(Path::new(&copy.path), &["add", "hello.txt"]);
    git(Path::new(&copy.path), &["commit", "-q", "-m", "T-1"]);
    let commit = git(Path::new(&copy.path), &["rev-parse", "HEAD"]);
    store.accepting_set(1, commit.trim(), branch.trim(), None, 0).unwrap();
    drop(store);

    // Opened again: the merge is not in the project, so it was not made. The task waits
    // as before, nobody is told anything, and it is accepted in the ordinary way.
    started_again(&mut scene);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Done));
    assert_eq!(git(&scene.project, &["rev-parse", "HEAD"]), project_before);
    assert_eq!(scene.cf4(&["inbox"]), "Nothing new.\n");
    assert!(scene.accept("T-1").contains("T-1 is merged into the project"));
    // (A project opens paused: resumed, so that the next task's worker is started.)
    scene.cf4(&["project", "resume"]);

    // An accept that ran its course leaves nothing written down; nor does one that was
    // refused for a conflict.
    scene.seat("w2", "worker", &["cf4 inbox > /dev/null; echo theirs > hello.txt; cf4 task finish 'changed it'"]);
    scene.cf4(&["task", "new", "Change it", "--brief", "Change hello.txt.", "--to", "w2"]);
    scene.wait_task("T-2", TaskState::Done);
    std::fs::write(scene.project.join("hello.txt"), "ours\n").unwrap();
    git(&scene.project, &["add", "hello.txt"]);
    git(&scene.project, &["commit", "-q", "-m", "ours"]);
    let (_, said, why) = scene.accept_raw("T-2");
    assert!(format!("{said}{why}").contains("T-2 was not merged: it conflicts"), "{said}{why}");
    scene.host.stop();
    assert!(store_of(&scene).accepting_all().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn what_was_shown_lands_and_no_commit_hook_of_the_projects_runs_for_the_boards_commit() {
    // The board's commit of a worker's changes ran the project's hooks, as `git commit`
    // does: one that rewrote a file as it was committed made other work than was shown,
    // and the accept was refused for a second look. The board's commit is made of parts
    // the board names, and runs none of the hooks of a commit (as the commit that lands
    // the work never did):
    // what was shown is what lands.
    use std::os::unix::fs::PermissionsExt;
    let scene = Scene::new(Door::TypedLine);
    let ran = scene.o("a-hook-ran");
    let hook = scene.project.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        format!("#!/bin/sh\necho ran >> {ran}\necho 'formatted by the hook' >> note.txt\ngit add note.txt\n"),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null; echo 'as it was reviewed' > note.txt; cf4 task finish 'wrote the note'"]);
    scene.cf4(&["task", "new", "Write a note", "--brief", "Write note.txt.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    let shown = scene.cf4(&["task", "diff", "T-1"]);
    assert!(shown.contains("+as it was reviewed") && !shown.contains("formatted by the hook"), "{shown}");
    assert!(scene.cf4(&["task", "accept", "T-1", "--shown", &shown_in(&shown)]).contains("T-1 is merged into the project"));
    assert_eq!(std::fs::read_to_string(scene.project.join("note.txt")).unwrap(), "as it was reviewed\n");
    assert!(!std::path::Path::new(&ran).exists(), "the project's commit hook ran for the board's commit");

    // The hook is there, and runs for a commit the person makes.
    git(&scene.project, &["commit", "-q", "--allow-empty", "-m", "the person's own"]);
    assert!(std::path::Path::new(&ran).exists());
}

#[test]
fn what_is_shown_is_what_the_accept_does_to_the_project() {
    // The owner's case: main gains a file, the worker takes main into its copy and then
    // deletes that file. The Chief must see the deletion before an accept can put it on
    // main. Compared with the commit the task began from, there was nothing to see.
    let scene = Scene::new(Door::TypedLine);
    let (go, seen) = (scene.o("go"), scene.o("chief-diff.txt"));
    scene.seat(
        "chief",
        "chief",
        &[&format!("cf4 inbox > /dev/null; cf4 task diff T-1 > {seen} 2>&1")],
    );
    scene.seat(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; while [ ! -e {go} ]; do sleep 0.1; done; git merge -q main && rm policy.txt && \
             echo 'a note' > note.txt; cf4 task finish 'wrote a note'"
        )],
    );
    scene.cf4(&["task", "new", "Write a note", "--brief", "Write note.txt.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    std::fs::write(scene.project.join("policy.txt"), "the policy\n").unwrap();
    git(&scene.project, &["add", "policy.txt"]);
    git(&scene.project, &["commit", "-q", "-m", "a policy"]);
    std::fs::write(&go, "").unwrap();
    scene.wait_task("T-1", TaskState::Done);

    // The Chief, brought the result, looks: the deletion is there, by name and by line.
    wait(20, "the Chief to have looked", || scene.out("chief-diff.txt").contains("cf4 task accept T-1 --shown"));
    let chief_saw = scene.out("chief-diff.txt");
    assert!(chief_saw.contains("Deleted  policy.txt"), "{chief_saw}");
    assert!(chief_saw.contains("-the policy"), "{chief_saw}");
    assert!(chief_saw.contains("Added  note.txt") && chief_saw.contains("+a note"), "{chief_saw}");
    // What main itself did since the task began is not the task's work.
    assert!(!chief_saw.contains("+the policy"), "{chief_saw}");

    // The person sees the same, and what is accepted is what was shown: the file goes.
    let shown = scene.cf4(&["task", "diff", "T-1"]);
    assert!(shown.contains("Deleted  policy.txt") && shown.contains("-the policy"), "{shown}");
    assert_eq!(shown_in(&shown), shown_in(&chief_saw), "one work, one name, whoever looks");
    assert!(scene.project.join("policy.txt").exists());
    assert!(scene.cf4(&["task", "accept", "T-1", "--shown", &shown_in(&shown)]).contains("T-1 is merged into the project"));
    assert!(!scene.project.join("policy.txt").exists());
    assert_eq!(std::fs::read_to_string(scene.project.join("note.txt")).unwrap(), "a note\n");
}

#[test]
fn work_that_conflicts_is_shown_as_what_it_changed_and_no_accept_is_offered() {
    let scene = Scene::new(Door::TypedLine);
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null; echo theirs > README.md; cf4 task finish 'changed the readme'"]);
    scene.cf4(&["task", "new", "Change it", "--brief", "Change README.md.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    std::fs::write(scene.project.join("README.md"), "ours\n").unwrap();
    git(&scene.project, &["add", "README.md"]);
    git(&scene.project, &["commit", "-q", "-m", "ours"]);

    let shown = scene.cf4(&["task", "diff", "T-1"]);
    assert!(shown.contains("Note: It conflicts with the project in README.md."), "{shown}");
    assert!(shown.contains("+theirs"), "{shown}");
    // No command to merge it: the one that helps.
    assert!(!shown.contains("--shown"), "{shown}");
    assert!(shown.trim_end().ends_with("It cannot be merged as it is. Send it back with: cf4 task rework T-1 \"<what to change>\""), "{shown}");
    let (ok, said, why) = scene.cf4_raw(&["task", "accept", "T-1"]);
    assert!(!ok && format!("{said}{why}").contains("T-1 was not merged: it conflicts"), "{said}{why}");
    assert_eq!(std::fs::read_to_string(scene.project.join("README.md")).unwrap(), "ours\n");
}

#[test]
fn a_look_is_good_for_its_own_task_and_round_and_for_no_other() {
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
            // Sent back, it reports the same files again.
            "cf4 inbox > /dev/null; cf4 task finish 'looked again: it stays as it is'",
        ],
    );
    scene.seat("w2", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.cf4(&["task", "new", "Say hi too", "--brief", "Write hi.", "--to", "w2"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);

    // The same files in two tasks are two works: one's name does not accept the other.
    let (one, two) = (shown_in(&scene.cf4(&["task", "diff", "T-1"])), shown_in(&scene.cf4(&["task", "diff", "T-2"])));
    assert_ne!(one, two);
    let (ok, _, why) = scene.cf4_raw(&["task", "accept", "T-2", "--shown", &one]);
    // What is said is that the name is not T-2's; not that T-2 or the project changed,
    // which neither did (T-68).
    assert!(!ok && why.contains("The name you gave is not the name of what accepting T-2 would do now"), "{why}");
    assert!(!why.contains("has changed"), "{why}");
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Done));

    // Sent back and reported again: the look at the round before is over, though the
    // files are the same. With no name, the accept asks for a look.
    // Its second report is waited for by what it says. (Sent back, the task is queued and
    // may be taken up at once: what state it is in right after says nothing sure, and a
    // check of that failed on a busy machine: T-65.)
    scene.cf4(&["task", "rework", "T-1", "Look at it once more."]);
    wait(30, "T-1's second report", || {
        scene.board().tasks.iter().any(|task| {
            task.id == "T-1"
                && task.state == TaskState::Done
                && task.result.as_deref().is_some_and(|said| said.contains("looked again"))
        })
    });
    let (ok, _, why) = scene.cf4_raw(&["task", "accept", "T-1"]);
    assert!(!ok && why.contains("T-1's changes were not shown to you yet"), "{why}");
    assert!(scene.accept("T-1").contains("T-1 is merged into the project"));
}

#[test]
fn a_repository_inside_a_copy_is_said_when_it_is_looked_at_and_is_not_merged() {
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null; mkdir vendor && cd vendor && git init -q -b main && echo lib > lib.txt && git add lib.txt && \
           git -c user.name=w -c user.email=w@example.com commit -q -m lib; cd ..; cf4 task finish 'vendored a library'"],
    );
    scene.cf4(&["task", "new", "Vendor it", "--brief", "Bring the library in.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let project_before = git(&scene.project, &["rev-parse", "HEAD"]);

    let shown = scene.cf4(&["task", "diff", "T-1"]);
    assert!(shown.contains("Note: A git repository of its own is inside the copy: vendor."), "{shown}");
    assert!(shown.contains("an accept refuses it"), "{shown}");
    // No command to accept it is offered beside the word that an accept refuses it (it
    // was, and refused: T-68); the way on is.
    assert!(!shown.contains("cf4 task accept") && shown.contains("cf4 task rework T-1"), "{shown}");
    let (ok, said, why) = scene.cf4_raw(&["task", "accept", "T-1"]);
    assert!(!ok, "{said}");
    assert!(why.contains("T-1 was not merged: its work holds a git repository of its own (vendor)"), "{why}");
    assert!(why.contains("cf4 task rework T-1"), "{why}");
    assert_eq!(git(&scene.project, &["rev-parse", "HEAD"]), project_before);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Done));
}

#[test]
fn accept_comes_after_a_look_and_each_readers_look_is_their_own() {
    let scene = Scene::new(Door::TypedLine);
    let chief = scene.o("chief.txt");
    scene.seat(
        "chief",
        "chief",
        &[
            // Given the result, the Chief accepts without a look, and is told to look. On
            // its next turn it looks, and accepts.
            &format!("cf4 inbox > /dev/null; cf4 task accept T-1 > {chief} 2>&1; echo \"ended $?\" >> {chief}"),
            &format!("cf4 inbox > /dev/null; cf4 task diff T-1 > /dev/null && cf4 task accept T-1 >> {chief} 2>&1"),
        ],
    );
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(20, "the Chief to try to accept", || scene.out("chief.txt").contains("ended"));
    let said = scene.out("chief.txt");
    assert!(said.contains("T-1's changes were not shown to you yet"), "{said}");
    assert!(said.contains("cf4 task diff T-1") && said.contains("ended 1"), "{said}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Done));

    // The person has not looked either: the Chief's look, when it comes, is the Chief's.
    let (ok, _, why) = scene.cf4_raw(&["task", "accept", "T-1"]);
    assert!(!ok && why.contains("T-1's changes were not shown to you yet"), "{why}");

    // The person writes to the Chief; on that turn it looks, and then accepts.
    scene.cf4(&["say", "chief", "Look at it, then accept it."]);
    scene.wait_task("T-1", TaskState::Finished);
    // What the Chief's accept printed is in its file a moment after the board finished the task.
    wait(10, "the Chief's accept to be answered", || scene.out("chief.txt").contains("T-1 is merged into the project"));
    assert_eq!(std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(), "hi\n");
}

#[test]
fn a_door_that_is_the_harnesss_own_command_is_used_once_the_board_knows_the_session() {
    let scene = Scene::new(Door::Command);
    scene.seat(
        "chief",
        "chief",
        &[
            "cf4 inbox && cf4 task new 'Say hi' --brief 'Write hi into hello.txt.' --to w1",
            "cf4 inbox && cf4 task diff T-1 > /dev/null && cf4 task accept T-1",
        ],
    );
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox && echo hi > hello.txt && cf4 task finish 'hello.txt says hi'"],
    );
    scene.cf4(&["say", "chief", "Please add a hello file."]);
    scene.wait_task("T-1", TaskState::Finished);
    assert_eq!(git(&scene.project, &["show", "HEAD:hello.txt"]), "hi\n");

    // The Chief's first message was typed: the board did not know its session yet. Its
    // first call said it, and the second message came in by the harness's own command, with
    // the session and the board's one line filled in.
    let read = |name: &str| std::fs::read_to_string(scene.root.join(name)).unwrap_or_default();
    assert_eq!(read("chief.steps.how"), "typed\ndoor\n");
    assert_eq!(read("chief.steps.line"), "Read your board inbox with cf4 inbox.");
    assert_eq!(read("w1.steps.how"), "typed\n");
    // Each of them once, whole: the line typed, then the line handed in, and nothing more.
    let one_line = "[Read your board inbox with cf4 inbox.]\n";
    assert_eq!(read("chief.steps.lines"), one_line);
    assert_eq!(read("chief.steps.handed"), one_line);
    assert_eq!(read("w1.steps.lines"), one_line);
    assert_eq!(read("w1.steps.handed"), "");
}

#[test]
fn an_agent_that_was_not_handed_its_place_at_launch_reads_it_with_its_first_inbox() {
    let unbriefed = Scene::with(Scripted {
        door: Door::TypedLine,
        start: Start::Normal,
        briefed: false,
        says: Says::Nothing,
    });
    unbriefed.seat("chief", "chief", &[]);
    unbriefed.seat(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > {}", unbriefed.o("first.txt")),
            // The nudge: the first turn ended with the task unfinished.
            &format!("cf4 inbox > {} && cf4 task finish done", unbriefed.o("second.txt")),
        ],
    );
    unbriefed.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    unbriefed.wait_task("T-1", TaskState::Done);
    let first = unbriefed.out("first.txt");
    assert!(first.starts_with("You are a worker on a ConsensFlow board."), "{first}");
    assert!(first.contains("T-1: Say hi"), "{first}");
    // Once for a pane, not with every read.
    let second = unbriefed.out("second.txt");
    assert!(second.contains("T-1 is not finished"), "{second}");
    assert!(!second.contains("You are a worker"), "{second}");

    // A harness that took the role text into its own instructions is not told it again.
    let briefed = Scene::new(Door::TypedLine);
    briefed.seat("chief", "chief", &[]);
    briefed.seat(
        "w1",
        "worker",
        &[&format!("cf4 inbox > {} && cf4 task finish done", briefed.o("first.txt"))],
    );
    briefed.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    briefed.wait_task("T-1", TaskState::Done);
    let first = briefed.out("first.txt");
    assert!(first.starts_with("m-1 · task from the person · T-1"), "{first}");
}

#[test]
fn a_seat_whose_harness_was_gone_in_the_middle_of_a_task_goes_on_when_it_is_started_again() {
    // The stand-in here also does what Codex does each time it starts: it reports idle,
    // work for a moment, and idle again, with no turn run.
    let scene = Scene::with(Scripted {
        door: Door::TypedLine,
        start: Start::Blips,
        briefed: true,
        says: Says::Nothing,
    });
    scene.seat("chief", "chief", &[&format!("cf4 inbox > {}", scene.o("chief.txt"))]);
    scene.seat(
        "w1",
        "worker",
        &[
            // The worker reads its task, and its harness is then gone in the middle of it.
            "cf4 inbox && kill -9 $PPID",
            &format!("cf4 inbox > {}", scene.o("after.txt")),
            &format!("cf4 inbox && cf4 task show > {} && cf4 task finish done", scene.o("mine.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the worker's harness to be gone", || {
        scene.board().seats.iter().any(|seat| seat.name == "w1" && !seat.running)
    });
    // Nothing starts it again by itself: the Chief is told, once, and what it can do.
    wait(10, "the Chief to read that the worker's terminal ended", || !scene.out("chief.txt").is_empty());
    let told = scene.out("chief.txt");
    assert!(told.contains("Worker w1's terminal ended while T-1 was under way"), "{told}");
    assert!(told.contains("A line to it starts it again: cf4 say w1 "), "{told}");
    assert!(!told.contains("Only the person"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");

    // The next message starts its harness again, in the same copy. It is told nothing about
    // a turn that ended: none has, and it has something to read.
    scene.cf4(&["say", "w1", "How is it going?"]);
    wait(20, "the worker to read the message", || !scene.out("after.txt").is_empty());
    let after = scene.out("after.txt");
    assert!(after.contains("How is it going?"), "{after}");
    assert!(!after.contains("is not finished"), "{after}");
    // It is a new session of its harness and remembers nothing: with its first read it is
    // told the task it holds, as it stands.
    assert!(after.contains("You hold T-1: Say hi"), "{after}");
    assert!(after.contains("Write hi."), "{after}");

    // That turn did end with the task open: now it is nudged, once, and finishes. Before it
    // does, it reads its own task again, without having to name it.
    scene.wait_task("T-1", TaskState::Done);
    let mine = scene.out("mine.txt");
    assert!(mine.contains("T-1") && mine.contains("Write hi."), "{mine}");
}

#[test]
fn a_typed_line_whose_enter_was_not_taken_gets_its_enter_again_and_not_the_line() {
    // Muse Code does this now and then as it starts: the line is in its prompt, unsent.
    let scene = Scene::with(Scripted {
        door: Door::TypedLine,
        start: Start::LosesEnter,
        briefed: true,
        says: Says::Nothing,
    });
    scene.seat("w1", "worker", &["cf4 inbox && cf4 task finish done"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    // The board's line once, then Enter alone: the line is not typed on top of itself.
    let lines = std::fs::read_to_string(scene.root.join("w1.steps.lines")).unwrap();
    assert_eq!(lines, "[Read your board inbox with cf4 inbox.]\n[]\n");
}

#[test]
fn a_copy_is_not_removed_while_something_the_worker_started_is_still_ending() {
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        // The work, and something left running that answers a request to end by writing one
        // more file, a moment later, as a program saving its state on the way out does.
        &["cf4 inbox > /dev/null; echo hi > hello.txt; \
           (trap 'sleep 0.3; echo saved > late.txt' TERM; trap '' HUP; while :; do sleep 0.05; done) > /dev/null 2>&1 & \
           cf4 task finish 'hello.txt says hi'"],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    let merged = scene.accept("T-1");
    assert!(merged.contains("T-1 is merged into the project"), "{merged}");
    assert_eq!(git(&scene.project, &["show", "HEAD:hello.txt"]), "hi\n");
    // The copy was looked at only once everything in it had ended. What was written on the
    // way out is still there, and the copy is kept for it.
    let copy = scene.root.join("copies/demo/T-1");
    assert_eq!(std::fs::read_to_string(copy.join("late.txt")).unwrap_or_default(), "saved\n");
    assert!(merged.contains("Its copy was kept"), "{merged}");
    assert!(merged.contains("late.txt"), "{merged}");

    // The person asks for the kept copy to be removed. The same look gives the same answer:
    // it is kept, with the reason, the file, and how to remove it all the same.
    let (ok, _, kept) = scene.cf4_raw(&["copy", "remove", "T-1"]);
    assert!(!ok, "a copy that was to be removed and is kept is a failure to whoever asked");
    assert!(kept.contains("T-1's copy is kept"), "{kept}");
    assert!(kept.contains("late.txt"), "{kept}");
    assert!(kept.contains("cf4 copy remove T-1 --anyway"), "{kept}");
    assert!(copy.exists());
    assert!(scene.board().tasks[0].copy.is_some());

    // On their word, having been shown what is in it, it goes: folder and record. The
    // task's branch is left, and the answer names the command for it.
    let gone = scene.cf4(&["copy", "remove", "T-1", "--anyway"]);
    assert!(gone.contains("T-1's copy is removed"), "{gone}");
    // The command that git takes for it: its own commits are not in the project's history
    // (its work landed as one commit of the board's), so git itself asks for `-D`.
    assert!(gone.contains("Its branch is left: ") && gone.contains("git branch -D cf4/T-1"), "{gone}");
    assert!(gone.contains("cf4/T-1 is left: its last commit (") && gone.contains("is not in main's history"), "{gone}");
    assert!(!copy.exists());
    assert!(scene.board().tasks[0].copy.is_none());
    assert!(git(&scene.project, &["branch", "--list", "cf4/T-1"]).contains("cf4/T-1"));
    // What was merged is untouched.
    assert_eq!(git(&scene.project, &["show", "HEAD:hello.txt"]), "hi\n");

    // Nothing is left to remove.
    let (ok, _, why) = scene.cf4_raw(&["copy", "remove", "T-1"]);
    assert!(!ok);
    assert!(why.contains("T-1 has no copy"), "{why}");
}

/// A project that ignores `*.tmp`, and a worker that commits its work, leaves the task's
/// branch as `leave` says, and leaves a build file behind: the task is accepted, and its
/// copy kept for the file.
fn a_kept_copy_whose_worker_left_its_branch(leave: &str) -> (Scene, PathBuf) {
    let scene = Scene::new(Door::TypedLine);
    std::fs::write(scene.project.join(".gitignore"), "*.tmp\n").unwrap();
    git(&scene.project, &["add", ".gitignore"]);
    git(&scene.project, &["commit", "-q", "-m", "ignore build files"]);
    scene.seat(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; echo hi > hello.txt; git add hello.txt; \
             git -c user.name=W -c user.email=w@example.com commit -q -m hi; {leave}; \
             echo build > kept.tmp; cf4 task finish 'hello.txt says hi'"
        )],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let merged = scene.accept("T-1");
    assert!(merged.contains("T-1 is merged into the project"), "{merged}");
    // Kept for the build file; or, where the worker left it with no branch checked out,
    // for that, which is asked first.
    assert!(
        merged.contains("Its copy was kept") && (merged.contains("kept.tmp") || merged.contains("no branch is checked out there")),
        "{merged}"
    );
    assert_eq!(git(&scene.project, &["show", "HEAD:hello.txt"]), "hi\n");
    let copy = scene.root.join("copies/demo/T-1");
    (scene, copy)
}

#[test]
fn a_kept_copy_goes_on_the_persons_word_whatever_its_worker_had_checked_out() {
    for leave in ["git switch -q -c topic", "git switch -q --detach"] {
        let (scene, copy) = a_kept_copy_whose_worker_left_its_branch(leave);
        // Asked to remove it, the board keeps it, says how to remove it all the same, and
        // the command fails.
        let (ok, _, kept) = scene.cf4_raw(&["copy", "remove", "T-1"]);
        assert!(!ok);
        // (With no branch checked out it is kept for that, which is asked first.)
        assert!(
            kept.contains("T-1's copy is kept") && (kept.contains("kept.tmp") || kept.contains("no branch is checked out there")),
            "{kept}"
        );
        assert!(kept.contains("cf4 copy remove T-1 --anyway"), "{kept}");

        // On the person's word it goes: it is not sent back to the same command.
        let gone = scene.cf4(&["copy", "remove", "T-1", "--anyway"]);
        assert!(gone.contains("T-1's copy is removed"), "after `{leave}`: {gone}");
        assert!(!copy.exists());
        assert!(scene.board().tasks[0].copy.is_none());
        assert_eq!(git(&scene.project, &["show", "HEAD:hello.txt"]), "hi\n");
    }
}

#[test]
fn a_copy_that_was_moved_is_not_said_to_be_removed_and_stays_on_the_board() {
    let (scene, copy) = a_kept_copy_whose_worker_left_its_branch("git switch -q --detach");
    let elsewhere = scene.root.join("elsewhere");
    git(
        &scene.project,
        &["worktree", "move", &copy.to_string_lossy(), &elsewhere.to_string_lossy()],
    );

    // Asked either way: nothing is removed, the answer says where it is, the command fails,
    // and it does not send the person back to the command that just answered.
    for asked in [&["copy", "remove", "T-1"][..], &["copy", "remove", "T-1", "--anyway"][..]] {
        let (ok, _, said) = scene.cf4_raw(asked);
        assert!(!ok, "{asked:?}");
        assert!(said.contains("T-1's copy is kept: it was moved"), "{said}");
        assert!(said.contains("elsewhere"), "{said}");
        assert!(!said.contains("cf4 copy remove T-1 --anyway"), "{said}");
    }
    assert_eq!(std::fs::read_to_string(elsewhere.join("kept.tmp")).unwrap(), "build\n");
    assert!(scene.board().tasks[0].copy.is_some(), "the board forgot a copy that is still there");

    // The person removes it where it is. Asked again, the board says there is none, and
    // lists it no longer.
    git(&scene.project, &["worktree", "remove", "--force", &elsewhere.to_string_lossy()]);
    let said = scene.cf4(&["copy", "remove", "T-1"]);
    assert!(said.contains("T-1's copy is no longer there"), "{said}");
    assert!(scene.board().tasks[0].copy.is_none());
}

/// A worker that has read its task, been nudged once and read that, and now rests with the
/// task under way and nothing to read. Its third turn reads and finishes.
fn a_worker_resting_in_the_middle_of_its_task() -> Scene {
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null",
            &format!("cf4 inbox > /dev/null && touch {}", scene.o("nudge-read")),
            &format!("cf4 inbox > {} && cf4 task finish done", scene.o("after-start.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(15, "the seat to be idle with nothing left to read", || {
        scene.out.join("nudge-read").exists()
            && seat_shown(&scene, "w1")
                .status
                .is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    scene
}

#[test]
fn a_worker_stopped_in_the_middle_of_its_task_goes_on_when_it_is_started_again() {
    let scene = a_worker_resting_in_the_middle_of_its_task();
    scene.cf4(&["seat", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !seat_shown(&scene, "w1").running);
    assert_eq!(seat_shown(&scene, "w1").unread, 0);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));

    // Started again, its new terminal is not left to sit: it is told to read, is told the
    // task as it stands with that, and finishes it.
    let said = scene.cf4(&["seat", "start", "w1"]);
    assert_eq!(said, "w1 is started.\n");
    scene.wait_task("T-1", TaskState::Done);
    let after = scene.out("after-start.txt");
    assert!(after.contains("You hold T-1: Say hi"), "{after}");
    assert!(after.contains("Write hi."), "{after}");
    assert!(after.contains("Your terminal was started again"), "{after}");

    // Asked again while it runs, it is written nothing: it was not stopped.
    let said = scene.cf4(&["seat", "start", "w1"]);
    assert_eq!(said, "w1 is started.\n");
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(seat_shown(&scene, "w1").unread, 0);
}

#[test]
fn a_worker_whose_terminal_is_gone_in_the_middle_of_its_task_says_so_and_goes_on_when_started() {
    let mut scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &[
            // The worker reads its task, and its harness is then gone in the middle of it.
            "cf4 inbox > /dev/null && kill -9 $PPID",
            &format!("cf4 inbox > {} && cf4 task finish done", scene.o("after.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the worker's harness to be gone", || !seat_shown(&scene, "w1").running);

    // Nothing waits to be read, so nothing would start it: the board says what it is
    // waiting for, and how to go on.
    let why = "its terminal is gone while T-1 is under way; start it again with: cf4 seat start w1";
    let now = seat_shown(&scene, "w1");
    assert_eq!((now.unread, now.held.as_deref()), (0, Some(why)));
    assert!(scene.cf4(&["board"]).contains(why), "{}", scene.cf4(&["board"]));

    // When the host is started again on the same store, the project is paused, and that
    // is what its line says: no terminal of it is there, and none is expected yet.
    scene.host.stop();
    scene.host = Host::start(
        &scene.root,
        Scripted {
            door: Door::TypedLine,
            start: Start::Normal,
            briefed: true,
            says: Says::Nothing,
        },
    );
    std::thread::sleep(Duration::from_millis(1500));
    let now = seat_shown(&scene, "w1");
    assert!(!now.running, "{now:?}");
    assert_eq!(now.held.as_deref(), Some("the project is paused; resume it with: cf4 project resume"));

    // Started by the person, it is told to go on, and finishes.
    assert_eq!(scene.cf4(&["seat", "start", "w1"]), "w1 is started.\n");
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.out("after.txt").contains("You hold T-1: Say hi"), "{}", scene.out("after.txt"));
}

#[test]
fn a_seat_that_cannot_be_started_says_why_and_the_start_is_a_failure() {
    let scene = a_worker_resting_in_the_middle_of_its_task();
    scene.cf4(&["seat", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !seat_shown(&scene, "w1").running);
    // Its copy is not where the board left it.
    let copy = scene.root.join("copies/demo/T-1");
    let away = scene.root.join("away");
    std::fs::rename(&copy, &away).unwrap();

    let (ok, out, why) = scene.cf4_raw(&["seat", "start", "w1"]);
    assert!(!ok, "a start that failed was reported as done: {out}");
    assert!(why.contains("w1 could not be started: "), "{why}");
    let now = seat_shown(&scene, "w1");
    assert!(!now.running && !now.stopped, "{now:?}");
    assert!(now.held.is_some(), "the board shows no reason: {now:?}");
    // The reason is one line, whatever git wrote: the board shows a seat on one line.
    assert!(!now.held.as_deref().unwrap_or_default().contains('\n'), "{now:?}");
    assert!(scene.cf4(&["board"]).contains("held: "), "{}", scene.cf4(&["board"]));

    // Put back, it starts, and goes on.
    std::fs::rename(&away, &copy).unwrap();
    assert_eq!(scene.cf4(&["seat", "start", "w1"]), "w1 is started.\n");
    scene.wait_task("T-1", TaskState::Done);
}

/// A terminal is opened by a library that starts a program in the person's home folder when
/// the folder it was given is not one. A seat that would be started there has its harness,
/// with whatever it may do without asking, at work in the wrong place: it is not started.
#[test]
fn a_worker_is_never_started_anywhere_but_in_its_copy() {
    let scene = a_worker_resting_in_the_middle_of_its_task();
    scene.cf4(&["seat", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !seat_shown(&scene, "w1").running);
    // Where its copy was, there is something that is not a folder.
    let copy = scene.root.join("copies/demo/T-1");
    let away = scene.root.join("away");
    std::fs::rename(&copy, &away).unwrap();
    std::fs::write(&copy, "in the way").unwrap();

    let (ok, out, why) = scene.cf4_raw(&["seat", "start", "w1"]);
    assert!(!ok, "it was started with no folder to be in: {out}");
    assert!(why.contains("w1 could not be started: "), "{why}");
    assert!(why.contains("is not a folder"), "{why}");
    let now = seat_shown(&scene, "w1");
    assert!(!now.running && !now.stopped, "{now:?}");
    assert!(now.held.as_deref().is_some_and(|held| held.contains("is not a folder")), "{now:?}");

    // Put back, it starts, and goes on.
    std::fs::remove_file(&copy).unwrap();
    std::fs::rename(&away, &copy).unwrap();
    assert_eq!(scene.cf4(&["seat", "start", "w1"]), "w1 is started.\n");
    scene.wait_task("T-1", TaskState::Done);
}

#[test]
fn a_chief_is_never_started_anywhere_but_in_its_projects_folder() {
    let scene = Scene::new(Door::TypedLine);
    let where_it_ran = scene.o("where.txt");
    scene.seat("chief", "chief", &[&format!("pwd > {where_it_ran}; cf4 inbox > /dev/null")]);
    // The project's folder is moved before anything was started for it.
    let away = scene.root.join("demo-moved");
    std::fs::rename(&scene.project, &away).unwrap();
    let cf4 = |args: &[&str]| {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", "demo"])
            .args(args.iter().copied())
            .cwd(&scene.root)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        (
            done.success(),
            String::from_utf8_lossy(&done.stdout).into_owned(),
            String::from_utf8_lossy(&done.stderr).into_owned(),
        )
    };
    let chief = || {
        let (_, out, _) = cf4(&["board", "--json"]);
        let reply: BoardReply = serde_json::from_str(&out).unwrap_or_else(|why| panic!("{why}: {out}"));
        let BoardReply::Board { board } = reply else { panic!("{out}") };
        board.seats.into_iter().find(|seat| seat.name == "chief").unwrap()
    };

    // A message for the Chief would start its terminal: it is not started, and says why.
    let (ok, _, why) = cf4(&["say", "chief", "Hello."]);
    assert!(ok, "{why}");
    wait(10, "the board to say why the Chief is not started", || chief().held.is_some());
    let now = chief();
    assert!(!now.running, "{now:?}");
    assert!(now.held.as_deref().is_some_and(|held| held.contains("is not a folder")), "{now:?}");
    assert!(!std::path::Path::new(&where_it_ran).exists(), "it ran in {}", std::fs::read_to_string(&where_it_ran).unwrap_or_default());

    // The person's own start is refused the same way.
    let (ok, out, why) = cf4(&["seat", "start", "chief"]);
    assert!(!ok && why.contains("chief could not be started: ") && why.contains("is not a folder"), "{out}{why}");

    // Put back, it is started in the project's folder and reads what was written to it.
    std::fs::rename(&away, &scene.project).unwrap();
    let (ok, out, why) = cf4(&["seat", "start", "chief"]);
    assert!(ok, "{out}{why}");
    wait(10, "the Chief to run in its project's folder", || std::path::Path::new(&where_it_ran).exists());
    let ran_in = std::fs::read_to_string(&where_it_ran).unwrap();
    assert_eq!(std::fs::canonicalize(ran_in.trim()).unwrap(), std::fs::canonicalize(&scene.project).unwrap());
}

#[test]
fn the_changes_of_a_task_whose_copy_is_not_at_its_place_say_where_it_was_looked_for() {
    let scene = a_worker_resting_in_the_middle_of_its_task();
    let copy = scene.root.join("copies/demo/T-1");
    let away = scene.root.join("away");
    std::fs::rename(&copy, &away).unwrap();

    let (ok, out, why) = scene.cf4_raw(&["task", "diff", "T-1"]);
    assert!(!ok, "{out}");
    assert!(why.contains(&format!("T-1's copy is not at {}", copy.display())), "{why}");
    assert!(!why.contains("os error"), "{why}");

    std::fs::rename(&away, &copy).unwrap();
    assert!(scene.cf4_raw(&["task", "diff", "T-1"]).0);
}

#[test]
fn a_start_that_failed_is_not_held_against_a_seat_whose_task_was_accepted_since() {
    let scene = Scene::new(Door::TypedLine);
    let go = scene.o("accept-now");
    scene.seat(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null",
            // The Chief reads the result, and accepts when the test says so: nobody but the
            // Chief touches the board from then on.
            &format!(
                "cf4 inbox > /dev/null; while [ ! -e {go} ]; do sleep 0.1; done; \
                 cf4 task diff T-1 > /dev/null; cf4 task accept T-1 > /dev/null"
            ),
        ],
    );
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);
    scene.wait_task("T-1", TaskState::Done);

    // The worker is stopped, its copy is away for a moment, and a start fails for that.
    scene.cf4(&["seat", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !seat_shown(&scene, "w1").running);
    let copy = scene.root.join("copies/demo/T-1");
    let away = scene.root.join("away");
    std::fs::rename(&copy, &away).unwrap();
    let (ok, _, why) = scene.cf4_raw(&["seat", "start", "w1"]);
    assert!(!ok && why.contains("w1 could not be started"), "{why}");
    assert!(seat_shown(&scene, "w1").held.is_some());
    std::fs::rename(&away, &copy).unwrap();

    // The Chief accepts the task. The worker holds nothing now, and nothing is to be
    // started for it: the reason of a start that failed for that task is no longer shown.
    std::fs::write(&go, "").unwrap();
    scene.wait_task("T-1", TaskState::Finished);
    let now = seat_shown(&scene, "w1");
    assert_eq!(now.held, None, "{now:?}");
    assert!(!scene.cf4(&["board"]).contains("held: "), "{}", scene.cf4(&["board"]));
}

#[test]
fn a_copy_that_is_made_again_remembers_the_private_files_it_was_lent_then() {
    let scene = Scene::new(Door::TypedLine);
    // The project lets a secret file through its own ignore rules and names it to be lent.
    // The file itself does not exist yet when the task is given.
    std::fs::write(scene.project.join(".gitignore"), "!.env.local\n").unwrap();
    std::fs::write(scene.project.join(".worktreeinclude"), ".env.local\n").unwrap();
    git(&scene.project, &["add", ".gitignore", ".worktreeinclude"]);
    git(&scene.project, &["commit", "-q", "-m", "ignore rules"]);
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null && kill -9 $PPID",
            // What a careless worker does: everything in the folder goes into its commit.
            "cf4 inbox > /dev/null; echo work > feature.txt; git add -A; \
             git -c user.name=W -c user.email=w@example.com commit -q -m everything; \
             cf4 task finish done",
        ],
    );
    scene.cf4(&["task", "new", "A feature", "--brief", "Write feature.txt.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the worker's harness to be gone", || {
        scene.board().seats.iter().any(|seat| seat.name == "w1" && !seat.running)
    });

    // The copy's folder is gone, and the person has made the secret file since.
    let copy = scene.root.join("copies/demo/T-1");
    git(&scene.project, &["worktree", "remove", "--force", &copy.to_string_lossy()]);
    std::fs::write(scene.project.join(".env.local"), "SECRET_TOKEN=12345\n").unwrap();

    // The next message starts the worker again: its copy is made again, and the secret is
    // lent to it this time.
    scene.cf4(&["say", "w1", "Go on."]);
    scene.wait_task("T-1", TaskState::Done);
    assert!(copy.join(".env.local").is_file());

    // The worker committed it, and the person has since taken the file out of the project,
    // so nothing there stands in the merge's way. The board still knows it was only lent.
    std::fs::remove_file(scene.project.join(".env.local")).unwrap();
    let (ok, said, refused) = scene.accept_raw("T-1");
    assert!(!ok, "{said}");
    assert!(refused.contains("only lent to the copy: .env.local"), "{refused}");
    assert_eq!(git(&scene.project, &["ls-files", ".env.local"]), "");
}

#[cfg(target_os = "macos")]
#[test]
fn an_accept_cut_short_after_its_copy_went_leaves_the_task_finished_and_a_way_on() {
    // An accept with nothing to land removed the copy and only then wrote the task down as
    // accepted. A host that stopped between the two left a done task with no folder: its
    // diff and its accept failed on the missing folder, and nothing else could be run
    // (T-69). The task is written down first.
    //
    // The host is ended here by a hook of the project's, as git deletes the task's branch:
    // the last thing the cleanup does, with the folder gone and the board's line for the
    // copy not yet taken off.
    use std::os::unix::fs::PermissionsExt;
    let mut scene = Scene::apart();
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null; cf4 task finish 'nothing to change'"]);
    scene.cf4(&["task", "new", "Look", "--brief", "Look, and change nothing.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.cf4(&["task", "diff", "T-1"]);
    let copy = scene.root.join("copies/demo/T-1");
    let hook = scene.project.join(".git/hooks/reference-transaction");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\n\
         if grep -q ' 0000000000000000000000000000000000000000 refs/heads/cf4/T-1$'; then\n\
           kill -9 \"$(ps -o ppid= -p $PPID | tr -d ' ')\"\n\
         fi\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (ok, said, _) = scene.cf4_raw(&["task", "accept", "T-1"]);
    assert!(!ok, "the host answered: {said}");
    std::fs::remove_file(&hook).unwrap();
    scene.kill_host();
    assert!(!copy.exists(), "the copy's folder was to be gone when the host was ended");

    scene.open_again(&STAND_IN);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
    let (ok, _, why) = scene.accept_raw("T-1");
    assert!(!ok && why.contains("T-1 is finished: it was accepted before"), "{why}");
    // What is left of its copy is the board's line for it, which goes with the command
    // for that.
    assert!(scene.board().tasks[0].copy.is_some());
    let gone = scene.cf4(&["copy", "remove", "T-1"]);
    assert!(gone.contains("no longer there"), "{gone}");
    assert!(scene.board().tasks[0].copy.is_none());
}

#[cfg(target_os = "macos")]
#[test]
fn an_accept_cut_short_once_the_work_has_landed_leaves_the_task_finished_and_its_copy_kept() {
    // The work lands first, and only then does the copy take the commit of its changes.
    // A host that stops between the two leaves the work in the project and the copy with
    // its changes in no commit of its branch.
    //
    // The host is ended here by a hook of the project's, as git moves the task's branch
    // onto that commit: the first thing done in the copy, after the landing. The hook
    // refuses the move too, so the copy is as the stop left it.
    use std::os::unix::fs::PermissionsExt;
    let mut scene = Scene::apart();
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let shown = scene.cf4(&["task", "diff", "T-1"]);
    let copy = scene.root.join("copies/demo/T-1");
    let before = git(&scene.project, &["rev-parse", "HEAD"]);
    let hook = scene.project.join(".git/hooks/reference-transaction");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        "#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\n\
         if grep ' refs/heads/cf4/T-1$' | grep -qv ' 0000000000000000000000000000000000000000 '; then\n\
           kill -9 \"$(ps -o ppid= -p $PPID | tr -d ' ')\"\n\
           exit 1\n\
         fi\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (ok, said, _) = scene.cf4_raw(&["task", "accept", "T-1", "--shown", &shown_in(&shown)]);
    assert!(!ok, "the host answered: {said}");
    std::fs::remove_file(&hook).unwrap();
    scene.kill_host();
    // The work is in the project, as one commit on what it had; the task's branch has not
    // moved, and the copy has its file in no commit.
    assert_eq!(std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(), "hi\n");
    assert_eq!(git(&scene.project, &["rev-parse", "HEAD^"]), before);
    assert_eq!(git(&scene.project, &["rev-parse", "refs/heads/cf4/T-1"]), before);
    assert_eq!(std::fs::read_to_string(copy.join("hello.txt")).unwrap(), "hi\n");

    scene.open_again(&STAND_IN);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
    let (ok, _, why) = scene.accept_raw("T-1");
    assert!(!ok && why.contains("T-1 is finished: it was accepted before"), "{why}");
    // Its copy is kept for the file, with the way to remove it all the same; that removes it.
    assert!(scene.board().tasks[0].copy.is_some());
    let (ok, kept, why) = scene.cf4_raw(&["copy", "remove", "T-1"]);
    let kept = format!("{kept}{why}");
    assert!(kept.contains("hello.txt") && kept.contains("cf4 copy remove T-1 --anyway"), "{ok}: {kept}");
    assert!(copy.exists());
    scene.cf4(&["copy", "remove", "T-1", "--anyway"]);
    assert!(!copy.exists() && scene.board().tasks[0].copy.is_none());
    assert_eq!(std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(), "hi\n");
}

#[test]
fn an_accept_with_nothing_to_land_does_not_say_that_a_merge_was_made() {
    // The worker reports with nothing changed. The look said "would change nothing", and
    // the accept then said "T-1 is merged into the project", naming a commit the project
    // already had (T-66). What happened is said: accepted, and no commit made. And where
    // there is something, a merge is still what is said, with its branch left.
    let scene = Scene::new(Door::TypedLine);
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null; cf4 task finish 'nothing to change'"]);
    scene.seat("w2", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["task", "new", "Look", "--brief", "Look, and change nothing.", "--to", "w1"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w2"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);
    let before = git(&scene.project, &["rev-parse", "HEAD"]);
    assert!(scene.cf4(&["task", "diff", "T-1"]).contains("T-1 would change nothing in the project."));
    let said = scene.accept("T-1");
    assert!(!said.contains("merged"), "{said}");
    assert!(said.contains("T-1 is accepted. Its work changes nothing in the project, so no commit was made in the project"), "{said}");
    assert_eq!(git(&scene.project, &["rev-parse", "HEAD"]), before);
    let said = scene.accept("T-2");
    assert!(said.contains("T-2 is merged into the project"), "{said}");
    // Its branch is left, and what is said of it is its name, its tip and what was compared.
    assert!(said.contains("Its branch is left: cf4/T-2 is left: its last commit (") && said.contains("is not in main's history"), "{said}");
    assert!(git(&scene.project, &["branch", "--list", "cf4/T-2"]).contains("cf4/T-2"));
}

#[test]
fn a_look_at_a_copy_where_only_a_lent_file_changed_does_not_say_that_nothing_changed() {
    // The worker only made a lent file runnable. The look said "has changed nothing yet"
    // and no more (T-62): of the work that is so, of the copy it is not.
    let scene = Scene::new(Door::TypedLine);
    std::fs::write(scene.project.join(".gitignore"), "tools.local\n").unwrap();
    std::fs::write(scene.project.join(".worktreeinclude"), "tools.local\n").unwrap();
    git(&scene.project, &["add", ".gitignore", ".worktreeinclude"]);
    git(&scene.project, &["commit", "-q", "-m", "lend it"]);
    std::fs::write(scene.project.join("tools.local"), "#!/bin/sh\n").unwrap();
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null; chmod +x tools.local; cf4 task finish done"],
    );
    scene.cf4(&["task", "new", "A feature", "--brief", "Nothing to write.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let shown = scene.cf4(&["task", "diff", "T-1"]);
    assert!(!shown.contains("has changed nothing yet"), "{shown}");
    assert!(shown.contains("T-1 would change nothing in the project."), "{shown}");
    assert!(
        shown.contains("Note: ") && shown.contains("tools.local") && shown.contains("left out of the work"),
        "{shown}"
    );
}

/// Runs the same `cf4` call from several threads at one moment, as the person. Gives back how
/// each ended and what it said.
fn at_once(scene: &Scene, calls: Vec<Vec<String>>) -> Vec<(bool, String)> {
    let start = Arc::new(std::sync::Barrier::new(calls.len()));
    let threads: Vec<_> = calls
        .into_iter()
        .map(|args| {
            let start = Arc::clone(&start);
            let (project, socket) = (scene.project.clone(), scene.host.socket.clone());
            std::thread::spawn(move || {
                start.wait();
                let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
                    .args(args)
                    .cwd(&project)
                    .env("CF4_SOCKET", &socket)
                    .output()
                    .unwrap();
                let ok = done.success();
                let said = [done.stdout, done.stderr].concat();
                (ok, String::from_utf8_lossy(&said).into_owned())
            })
        })
        .collect();
    threads.into_iter().map(|thread| thread.join().unwrap()).collect()
}

#[test]
fn calls_made_at_the_same_moment_give_a_worker_one_task_and_leave_none_behind() {
    // An agent's harness makes tool calls side by side; so can two people's hands.
    let scene = Scene::new(Door::TypedLine);
    scene.seat("w1", "worker", &["cf4 inbox > /dev/null"]);
    let calls = (1..=4)
        .map(|n| {
            ["task", "new", &format!("Job {n}"), "--brief", "Do it.", "--to", "w1"]
                .map(str::to_owned)
                .to_vec()
        })
        .collect();
    let ended = at_once(&scene, calls);

    let given: Vec<&(bool, String)> = ended.iter().filter(|(ok, _)| *ok).collect();
    assert_eq!(given.len(), 1, "{ended:?}");
    for (ok, said) in &ended {
        if !ok {
            assert!(said.contains("w1 still holds"), "{said}");
        }
    }
    // One task, held by the worker. A call that was refused wrote nothing: no task waits in
    // the backlog to be made a second time by whoever tries again.
    let board = scene.board();
    assert_eq!(board.tasks.len(), 1, "{:?}", board.tasks);
    assert_eq!(board.tasks[0].assignee.as_deref(), Some("w1"));
    let copies = std::fs::read_dir(scene.root.join("copies/demo"))
        .unwrap()
        .filter(|entry| entry.as_ref().is_ok_and(|entry| entry.path().is_dir()))
        .count();
    assert_eq!(copies, 1, "one copy, and nothing of the calls that were refused");
    assert_eq!(git(&scene.project, &["branch", "--list", "cf4/*"]).lines().count(), 1);
}

#[test]
fn a_task_accepted_from_three_sides_at_once_is_merged_once() {
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt says hi'"],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // The person has looked at its changes; then accepts three times at once.
    scene.cf4(&["task", "diff", "T-1"]);
    let accept = ["task", "accept", "T-1"].map(str::to_owned).to_vec();
    let ended = at_once(&scene, vec![accept.clone(), accept.clone(), accept]);
    let merged: Vec<&(bool, String)> = ended.iter().filter(|(ok, _)| *ok).collect();
    assert_eq!(merged.len(), 1, "{ended:?}");
    assert!(merged[0].1.contains("T-1 is merged into the project"), "{ended:?}");
    for (ok, said) in &ended {
        if !ok {
            assert!(said.contains("T-1 is finished"), "{said}");
        }
    }
    // Landed once: one commit of the board's for the task, and no merge.
    let landings = git(&scene.project, &["log", "--format=%s", "--grep", "^Cf4-Work: "]);
    assert_eq!(landings.lines().count(), 1, "{landings}");
    assert_eq!(git(&scene.project, &["log", "--merges", "--oneline"]), "");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
}

#[test]
fn what_is_the_persons_alone_is_refused_from_inside_a_seats_terminal() {
    let scene = Scene::new(Door::TypedLine);
    let note = |name: &str| format!("{} 2>&1; echo \"exit=$?\" >> {}", scene.o(name), scene.o(name));
    scene.seat(
        "w1",
        "worker",
        &[&[
            "cf4 inbox > /dev/null".to_owned(),
            // An agent that tries what is not a seat's to do: stop the host, look into a
            // terminal, and act with no pass, or with an empty one, as if it were the person.
            format!("cf4 host stop > {}", note("stop.txt")),
            format!("cf4 screen w1 > {}", note("screen.txt")),
            format!("env -u CF4_SEAT cf4 task new Sneaky --brief x > {}", note("unset.txt")),
            format!("CF4_SEAT= cf4 task new Sneakier --brief x > {}", note("empty.txt")),
            // The same from a helper that has lost its parent and leads a group of its own:
            // nothing but the terminal it runs on says it belongs to this seat.
            format!(
                "sh -c 'set -m; (sleep 0.3; env -u CF4_SEAT cf4 task new Orphan --brief x > {o} 2>&1; \
                 echo \"exit=$?\" >> {o}) &'; sleep 1.5",
                o = scene.o("orphan.txt")
            ),
            "cf4 task finish done".to_owned(),
        ]
        .join("; ")],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // The host is still there, and nothing was done in the person's name.
    assert_eq!(scene.board().tasks.len(), 1);
    for name in ["stop.txt", "screen.txt", "unset.txt", "orphan.txt"] {
        let said = scene.out(name);
        assert!(said.contains("exit=1"), "{name}: {said}");
        assert!(said.contains("from inside a seat's terminal"), "{name}: {said}");
    }
    let empty = scene.out("empty.txt");
    assert!(empty.contains("exit=2"), "{empty}");
    assert!(empty.contains("CF4_SEAT is set and empty"), "{empty}");

    // The person, outside every terminal, may do all of it.
    assert!(!scene.cf4(&["screen", "w1"]).is_empty());
    scene.cf4(&["task", "new", "The person's own", "--brief", "x"]);
    assert_eq!(scene.board().tasks.len(), 2);
}

/// Types into a seat's terminal as the person does from the window.
fn type_into(scene: &Scene, seat: &str, text: &[u8]) {
    use base64::Engine as _;
    let pane_id = scene
        .board()
        .seats
        .into_iter()
        .find(|shown| shown.name == seat)
        .and_then(|shown| shown.pane_id)
        .unwrap();
    let request = HostRequest::PaneInput {
        pane_id,
        data_base64: base64::engine::general_purpose::STANDARD.encode(text),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "the person's window")
            .await
            .unwrap();
        assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
    });
}

fn seat_shown(scene: &Scene, name: &str) -> cf_proto::SeatView {
    scene.board().seats.into_iter().find(|seat| seat.name == name).unwrap()
}

#[test]
fn a_seat_is_not_started_again_in_a_copy_that_is_being_accepted() {
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt says hi'"],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(10, "the worker's turn to end", || {
        seat_shown(&scene, "w1").status.is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });

    // Something for the worker that it has not been told of: the person has unsent text in
    // its terminal, so the board holds its line.
    type_into(&scene, "w1", b"half a thought");
    scene.cf4(&["say", "w1", "One more thing."]);
    wait(10, "the message to be held", || {
        seat_shown(&scene, "w1")
            .held
            .is_some_and(|why| why.starts_with("you have unsent text in its terminal"))
    });

    // Accepting ends the worker's terminal and removes its copy. While that is under way the
    // seat has something unread and no terminal: it must not be given a new one there.
    let merged = scene.accept("T-1");
    assert!(merged.contains("Its copy is removed"), "{merged}");
    std::thread::sleep(Duration::from_millis(1500));
    let starts = std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap();
    assert_eq!(starts.lines().count(), 1, "started again while its copy was being removed");
    assert!(!seat_shown(&scene, "w1").running);
    assert!(!scene.root.join("copies/demo/T-1").exists());
}

#[test]
fn a_seat_that_may_not_accept_is_refused_at_once_whoever_is_working() {
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null; sleep 6; cf4 task finish done"],
    );
    scene.seat(
        "w2",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; began=$(date +%s); cf4 task accept T-1 > {out} 2>&1; \
             echo \"took=$(( $(date +%s) - began ))\" >> {out}; cf4 task finish done",
            out = scene.o("accept.txt")
        )],
    );
    scene.cf4(&["task", "new", "A long one", "--brief", "x", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    scene.cf4(&["task", "new", "A short one", "--brief", "x", "--to", "w2"]);
    scene.wait_task("T-2", TaskState::Done);
    // Refused for what it is, and not after waiting for the other seat's turn to end.
    let said = scene.out("accept.txt");
    assert!(said.contains("only the Chief or the person"), "{said}");
    assert!(said.contains("took=0") || said.contains("took=1"), "{said}");
}

/// Runs `cf4` as the person on a thread of its own, for a call that is expected to wait.
fn cf4_meanwhile(scene: &Scene, args: &[&str]) -> std::thread::JoinHandle<(bool, String)> {
    let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
    let (project, socket) = (scene.project.clone(), scene.host.socket.clone());
    std::thread::spawn(move || {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(args)
            .cwd(&project)
            .env("CF4_SOCKET", &socket)
            .output()
            .unwrap();
        let said = [done.stdout.clone(), done.stderr.clone()].concat();
        (done.success(), String::from_utf8_lossy(&said).into_owned())
    })
}

#[test]
fn a_seat_started_again_after_its_task_was_sent_back_is_told_the_task_and_the_note() {
    // The worker reported its task and its harness was then gone. The task is sent back.
    // The new session remembers nothing: a note that says what to change is not the task.
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null && cf4 task finish done && kill -9 $PPID",
            &format!("cf4 inbox > {}", scene.o("after.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(10, "the worker's harness to be gone", || !seat_shown(&scene, "w1").running);

    scene.cf4(&["task", "rework", "T-1", "Make it louder."]);
    wait(20, "the worker to read the note", || !scene.out("after.txt").is_empty());
    let after = scene.out("after.txt");
    assert!(after.contains("You hold T-1: Say hi"), "{after}");
    assert!(after.contains("Write hi."), "{after}");
    assert_eq!(after.matches("Make it louder.").count(), 1, "{after}");
}

#[test]
fn a_task_is_not_accepted_while_a_terminal_is_being_started_for_its_seat() {
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt says hi' \
             && kill -9 $PPID",
            "cf4 inbox > /dev/null",
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(10, "the worker's harness to be gone", || !seat_shown(&scene, "w1").running);

    // The next message starts its terminal again, in its copy, and the start is held half
    // way: the board has decided to start it there and has not yet.
    std::fs::write(scene.root.join("hold-launch"), "").unwrap();
    scene.cf4(&["say", "w1", "One more thing."]);
    wait(10, "the start to be under way", || scene.root.join("launch-under-way").exists());

    // Accepting now would remove the copy from under the terminal that is about to run in
    // it. The accept waits for the start to be over.
    let copy = scene.root.join("copies/demo/T-1");
    scene.cf4(&["task", "diff", "T-1"]);
    let accept = cf4_meanwhile(&scene, &["task", "accept", "T-1"]);
    std::thread::sleep(Duration::from_millis(800));
    assert!(!accept.is_finished(), "accepted in the middle of the start");
    assert!(copy.exists());
    std::fs::remove_file(scene.root.join("hold-launch")).unwrap();
    std::fs::write(scene.root.join("release-launch"), "").unwrap();

    // The terminal was the seat's by the time the accept went on, and ended with the copy.
    let (ok, said) = accept.join().unwrap();
    assert!(ok, "{said}");
    assert!(said.contains("T-1 is merged into the project"), "{said}");
    assert!(said.contains("Its copy is removed"), "{said}");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!copy.exists());
    assert!(!seat_shown(&scene, "w1").running, "a terminal runs in a copy that is gone");
}

#[test]
fn what_a_seats_terminal_left_running_when_it_ended_is_still_inside_it() {
    // The harness is gone. A job it left in the background has nobody left who started it
    // and no terminal, and no pass either: it is still not the person.
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &[&format!(
            // The job says when it is set up, and only then is the harness ended: it is not
            // asked to end before it can ignore that. It waits until the harness is gone.
            "cf4 inbox > /dev/null; \
             (trap '' TERM HUP; touch {ready}; while kill -0 $PPID 2>/dev/null; do sleep 0.05; done; \
             env -u CF4_SEAT cf4 task new Left --brief x > {o} 2>&1; \
             echo \"exit=$?\" >> {o}) < /dev/null > /dev/null 2>&1 & \
             while [ ! -e {ready} ]; do sleep 0.02; done; kill -9 $PPID",
            ready = scene.o("ready"),
            o = scene.o("left.txt")
        )],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(10, "the job that was left to have asked", || scene.out("left.txt").contains("exit="));
    let said = scene.out("left.txt");
    assert!(said.contains("exit=1"), "{said}");
    assert!(said.contains("from inside a seat's terminal"), "{said}");
    assert_eq!(scene.board().tasks.len(), 1);
}

#[test]
fn a_harness_that_keeps_ending_before_it_reads_is_not_started_for_ever() {
    // It starts well and reports idle; told it has something to read, it runs a turn and is
    // gone, with nothing read. Each start may be a paid turn of a model.
    let scene = Scene::new(Door::TypedLine);
    scene.seat("w1", "worker", &["kill -9 $PPID", "kill -9 $PPID", "kill -9 $PPID", "kill -9 $PPID"]);
    let starts = || {
        std::fs::read_to_string(scene.root.join("w1.steps.starts"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    wait(15, "the board to stop trying", || {
        seat_shown(&scene, "w1")
            .held
            .is_some_and(|why| why.contains("2 times in a row without reading"))
    });
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(starts(), 2);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));

    // The person does something about it: it is tried again.
    scene.cf4(&["say", "w1", "Try again."]);
    wait(15, "another try", || starts() >= 3);
}

#[test]
fn a_job_a_worker_left_in_a_group_of_its_own_is_still_its_seats_and_ends_with_its_terminal() {
    // The worker's shell has job control, which puts a background job in a group of its own.
    // The harness then ends by itself. Nothing but its session ties the job to the seat: no
    // parent, no terminal, another group. It is still inside the seat's terminal for the
    // board, it is ended with it, and it does not write into the copy after the copy is gone.
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; echo hi > hello.txt; set -m; \
             sh -c 'trap \"\" HUP TERM; echo $$ > {pid}; \
             while kill -0 $1 2>/dev/null; do sleep 0.02; done; \
             env -u CF4_SEAT cf4 task new Left --brief x > {o} 2>&1; echo \"exit=$?\" >> {o}; \
             sleep 2; echo final > late.txt' job $PPID < /dev/null > /dev/null 2>&1 & \
             while [ ! -s {pid} ]; do sleep 0.02; done; \
             cf4 task finish 'hello.txt says hi'; kill -9 $PPID",
            pid = scene.o("job.pid"),
            o = scene.o("left.txt")
        )],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // With no pass, it is not the person.
    wait(10, "the job that was left to have asked", || scene.out("left.txt").contains("exit="));
    let said = scene.out("left.txt");
    assert!(said.contains("exit=1"), "{said}");
    assert!(said.contains("from inside a seat's terminal"), "{said}");
    assert_eq!(scene.board().tasks.len(), 1);

    // It is ended with the terminal it was left by, though it ignores being asked.
    let pid = scene.out("job.pid").trim().to_owned();
    let running = || {
        Program::new("kill")
            .args(["-0", &pid])
            .output()
            .is_ok_and(|done| done.success())
    };
    wait(10, "the job that was left to be ended", || !running());

    let merged = scene.accept("T-1");
    assert!(merged.contains("T-1 is merged into the project"), "{merged}");
    assert!(merged.contains("Its copy is removed"), "{merged}");
    assert!(!scene.root.join("copies/demo/T-1").exists());
}

