//! Live delivery probes (CF4-13): one per harness, each in a real pane.
//!
//! Every probe here runs ONE small real turn on the owner's own login for that harness, so
//! all are `#[ignore]` and run on demand, one at a time:
//!
//! ```sh
//! cargo test -p cf-panes --test v0_02_live_probes -- --ignored --nocapture codex
//! ```
//!
//! What each one holds: the harness reports idle before anything is sent to it; the message
//! arrives (typed as one line, or through the harness's own door); the agent runs the one
//! command it is asked to, which writes a receipt; a setting handed to the launch reaches
//! that command; and the harness reports the end of its turn. A fresh scratch folder is
//! trusted for the one launch only, by the harness's own flag, and no key is ever sent to a
//! pane that has not reported idle since it started.

// A test crate: its helpers fail by panicking, like the tests they serve.
#![allow(clippy::print_stdout, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use cf_panes::{PaneConfig, PaneEvent, PaneHandle};
use cf_proto::ProgramState;
use tokio::sync::broadcast::Receiver;
use tokio::time::Instant;

const LINE: &str = "Run this shell command exactly, then reply DONE: sh inbox.sh";

/// How the message is handed to the harness.
enum Door {
    /// One line typed into the terminal, then Enter.
    TypedLine,
    /// The message written to a file that the launch's own extension hands in.
    File(PathBuf),
}

struct Launch {
    label: &'static str,
    program: &'static str,
    args: Vec<String>,
    env: Vec<(String, String)>,
    cwd: PathBuf,
    door: Door,
    line: String,
}

struct Live {
    label: &'static str,
    pane: PaneHandle,
    rx: Receiver<PaneEvent>,
    started: Instant,
    state: Option<ProgramState>,
    exited: bool,
}

impl Live {
    fn settled(&self) -> bool {
        matches!(self.state, Some(ProgramState::Idle | ProgramState::Done))
    }

    /// Takes the pane's events until `done` holds or the time is up.
    async fn until(&mut self, secs: u64, done: impl Fn(&Live) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            if done(self) {
                return true;
            }
            if self.exited || Instant::now() >= deadline {
                return false;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                ev = self.rx.recv() => match ev {
                    Ok(PaneEvent::StatusChanged { root: Some(r), .. }) => {
                        println!(
                            "  [{}] +{:05}ms {:?} kind={:?} msg={:?}",
                            self.label,
                            self.started.elapsed().as_millis(),
                            r.state,
                            r.kind,
                            r.msg
                        );
                        self.state = Some(r.state);
                    }
                    Ok(PaneEvent::Exited { exit_code, .. }) => {
                        println!("  [{}] exited code={exit_code:?}", self.label);
                        self.exited = true;
                    }
                    _ => {}
                },
            }
        }
    }

    /// The readable end of what the pane has shown, for a failure's message.
    fn shown(&self) -> String {
        let replay = self.pane.replay_since(None);
        let text: String = String::from_utf8_lossy(&replay.bytes)
            .chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .collect();
        text.chars().rev().take(600).collect::<Vec<_>>().into_iter().rev().collect()
    }
}

fn which(bin: &str) -> Option<String> {
    let env = cf_base::env::Env::from_process();
    let path = env.os("PATH")?;
    std::env::split_paths(path)
        .map(|dir| dir.join(bin))
        .find(|candidate| candidate.is_file())
        .map(|found| found.to_string_lossy().into_owned())
}

/// A scratch git folder with the one script the agent is asked to run. The script writes
/// the receipt: every `CF_PROBE` variable its command was handed.
fn scratch(root: &Path) -> (PathBuf, PathBuf) {
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let work = std::fs::canonicalize(&work).unwrap();
    let receipt = work.join("receipt.txt");
    std::fs::write(
        work.join("inbox.sh"),
        format!("env | grep '^CF_PROBE' > '{}'\n", receipt.display()),
    )
    .unwrap();
    let _ = cf_process::Program::new("git")
        .args(["init", "-q"])
        .cwd(&work)
        .output();
    (work, receipt)
}

async fn message_is_delivered(launch: Launch, receipt: &Path) {
    let Some(program) = which(launch.program) else {
        println!("[{}] NOT INSTALLED, nothing probed", launch.label);
        return;
    };
    let mut cfg = PaneConfig::new(program, launch.cwd.to_string_lossy().to_string());
    cfg.args = launch.args;
    cfg.env = launch.env;
    let pane = PaneHandle::spawn(cfg).unwrap();
    let rx = pane.subscribe();
    let mut live = Live {
        label: launch.label,
        pane,
        rx,
        started: Instant::now(),
        state: None,
        exited: false,
    };

    // Idle first, and still idle once its startup work is over (Codex reports idle, works
    // for a second, and reports idle again).
    let idle = live.until(45, Live::settled).await;
    assert!(idle, "[{}] never reported idle; it showed: {:?}", live.label, live.shown());
    live.until(2, |_| false).await;
    let idle = live.until(20, Live::settled).await;
    assert!(idle, "[{}] did not stay idle; it showed: {:?}", live.label, live.shown());

    match &launch.door {
        Door::TypedLine => {
            live.pane.write_input(launch.line.as_bytes()).unwrap();
            live.until(1, |_| false).await;
            live.pane.write_input(b"\r").unwrap();
        }
        Door::File(inbox) => std::fs::write(inbox, &launch.line).unwrap(),
    }

    let arrived = live.until(150, |_| receipt.exists()).await;
    assert!(
        arrived,
        "[{}] the agent never ran the command; it showed: {:?}",
        live.label,
        live.shown()
    );
    let ended = live.until(90, Live::settled).await;
    assert!(ended, "[{}] never reported the end of its turn", live.label);

    let got = std::fs::read_to_string(receipt).unwrap();
    live.pane.kill();
    assert!(
        got.contains("CF_PROBE_PLAIN=plain"),
        "[{}] the setting handed to the launch did not reach the agent's command; it saw: {got:?}",
        live.label
    );
    println!("[{}] delivered; the agent's command saw: {}", live.label, got.trim());
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn plain_env() -> Vec<(String, String)> {
    vec![("CF_PROBE_PLAIN".to_owned(), "plain".to_owned())]
}

#[tokio::test]
#[ignore = "one real Codex turn on the owner's login"]
async fn codex_takes_a_typed_line_and_a_setting_through_its_own_policy() {
    let tmp = tempfile::tempdir().unwrap();
    let (work, receipt) = scratch(tmp.path());
    let trust = format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", work.display());
    let mut args = strings(&["--no-daemon", "-c"]);
    args.push(trust);
    args.extend(strings(&[
        "-c",
        "approval_policy=\"never\"",
        "-c",
        "model_reasoning_effort=\"low\"",
        "-s",
        "workspace-write",
        // The owner's Codex config may keep a pane's environment from the agent's commands
        // (`inherit = "core"`); Codex's own per-launch option hands the setting over.
        "-c",
        "shell_environment_policy.set.CF_PROBE_PLAIN=\"plain\"",
    ]));
    message_is_delivered(
        Launch {
            label: "codex",
            program: "codex",
            args,
            env: Vec::new(),
            cwd: work,
            door: Door::TypedLine,
            line: LINE.to_owned(),
        },
        &receipt,
    )
    .await;
}

#[tokio::test]
#[ignore = "one real Devin turn on the owner's login"]
async fn devin_takes_a_typed_line() {
    let tmp = tempfile::tempdir().unwrap();
    let (work, receipt) = scratch(tmp.path());
    message_is_delivered(
        Launch {
            label: "devin",
            program: "devin",
            args: strings(&[
                "--permission-mode",
                "dangerous",
                "--respect-workspace-trust",
                "false",
            ]),
            env: plain_env(),
            cwd: work,
            door: Door::TypedLine,
            line: LINE.to_owned(),
        },
        &receipt,
    )
    .await;
}

#[tokio::test]
#[ignore = "one real agy turn on the owner's login"]
async fn agy_takes_a_typed_line_in_a_folder_trusted_for_one_session() {
    let tmp = tempfile::tempdir().unwrap();
    let (work, receipt) = scratch(tmp.path());
    let trust = format!("{{\"trustedWorkspaces\":[\"{}\"]}}", work.display());
    let mut args = strings(&["--dangerously-skip-permissions", "--settings"]);
    args.push(trust);
    message_is_delivered(
        Launch {
            label: "agy",
            program: "agy",
            args,
            env: plain_env(),
            cwd: work,
            door: Door::TypedLine,
            line: LINE.to_owned(),
        },
        &receipt,
    )
    .await;
}

#[tokio::test]
#[ignore = "one real Muse turn on the owner's login"]
async fn muse_takes_a_typed_line_in_a_workspace_trusted_for_one_run() {
    let tmp = tempfile::tempdir().unwrap();
    let (work, receipt) = scratch(tmp.path());
    let mut env = plain_env();
    env.push(("MUSE_NO_AUTO_UPDATE".to_owned(), "1".to_owned()));
    message_is_delivered(
        Launch {
            label: "muse",
            program: "muse",
            args: strings(&[
                "--trust-workspace",
                "--approval-mode",
                "never",
                "--no-session-log",
            ]),
            env,
            cwd: work,
            door: Door::TypedLine,
            line: LINE.to_owned(),
        },
        &receipt,
    )
    .await;
}

#[tokio::test]
#[ignore = "one real Pi turn on the owner's login (Pi's default model)"]
async fn pi_takes_a_message_through_a_one_launch_extension() {
    let tmp = tempfile::tempdir().unwrap();
    let (work, receipt) = scratch(tmp.path());
    let inbox = tmp.path().join("pi.inbox");
    let extension = tmp.path().join("pi-door.mjs");
    std::fs::write(
        &extension,
        r"import { existsSync, readFileSync, unlinkSync } from 'node:fs'

export default function cfDoorProbe(pi) {
  const inbox = process.env.CF_PROBE_INBOX
  if (!inbox) return
  setInterval(() => {
    if (!existsSync(inbox)) return
    const text = readFileSync(inbox, 'utf8')
    unlinkSync(inbox)
    pi.sendUserMessage(text)
  }, 200)
}
",
    )
    .unwrap();
    let mut env = plain_env();
    env.push(("PI_PROGRAM_STATUS".to_owned(), "1".to_owned()));
    env.push(("CF_PROBE_INBOX".to_owned(), inbox.to_string_lossy().into_owned()));
    let mut args = strings(&["--no-session", "-e"]);
    args.push(extension.to_string_lossy().into_owned());
    message_is_delivered(
        Launch {
            label: "pi",
            program: "pi",
            args,
            env,
            cwd: work,
            door: Door::File(inbox),
            line: LINE.to_owned(),
        },
        &receipt,
    )
    .await;
}

#[tokio::test]
#[ignore = "one real Claude turn (Haiku) on the owner's login, in this repository's folder"]
async fn claude_takes_a_typed_line_with_one_command_allowed() {
    // Claude has no flag that trusts a fresh folder for one launch, and answering its trust
    // prompt saves into the owner's config. So this probe starts in this repository's own
    // folder, which is trusted already, and allows exactly one command.
    let tmp = tempfile::tempdir().unwrap();
    let (work, receipt) = scratch(tmp.path());
    let script = work.join("inbox.sh");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let allowed = format!("Bash(sh {})", script.display());
    let mut args = strings(&["--model", "haiku", "--allowedTools"]);
    args.push(allowed);
    message_is_delivered(
        Launch {
            label: "claude",
            program: "claude",
            args,
            env: plain_env(),
            cwd: repo,
            door: Door::TypedLine,
            line: format!(
                "Run this shell command exactly, then reply DONE: sh {}",
                script.display()
            ),
        },
        &receipt,
    )
    .await;
}
