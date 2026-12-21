//! Pi.
//!
//! Pi reports its status itself, takes a message through its own extension API with no key
//! typed, and adds an MCP server for one session from the same extension.

use crate::{
    Conversation, DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchFile, LaunchSpec,
    MemberLaunch, Named, StatusSource,
};

mod models;
mod record;

const DOOR_EXTENSION: &str = include_str!("../../assets/pi-door.mjs");

const FLAGS: &[Flag] = &[
    Flag {
        flag: "--extension <launch folder>/cf4-door.mjs",
        why: "the door: hands in the board's one line while Pi is idle, and adds the board's \
              MCP server for this session",
    },
    Flag {
        flag: "--append-system-prompt <launch folder>/role.md",
        why: "adds the team member's place on the board to Pi's own instructions; nothing of Pi's is \
              replaced",
    },
    Flag {
        flag: "--approve",
        why: "Pi's own \"trust project-local files for this run\": the project's files are \
              trusted for this launch, and nothing is saved. Its own --approve or -a is dropped; \
              where the team member says --no-approve (or -na), the project's own files are left \
              out, and --no-approve is passed in its place. The board's extension and role are \
              given on the command line, which no project trust holds back",
    },
    Flag {
        flag: "--session-id <a name the board made>",
        why: "the session's name, given as it starts and again when the team member comes back to \
              it; left out when the team member's own arguments say which session it is to be in",
    },
    Flag {
        flag: "--session <existing file>",
        why: "opens the verified Pi session file for an imported conversation. A bare ID can create a blank session",
    },
    Flag { flag: "--model <model>", why: "only when the team member names a model" },
    Flag {
        flag: "--thinking <effort>",
        why: "only when the team member's model was picked at an effort: Pi's thinking level for \
              this run",
    },
    Flag { flag: "PI_PROGRAM_STATUS=1", why: "Pi reports its status without waiting to be asked" },
    Flag {
        flag: "CF4_DOOR=<launch folder>/door.txt",
        why: "tells the door extension which file to hand in; it takes this and CF4_MCP out of Pi's \
              environment as it reads them, so that no Pi started from this one has them",
    },
    Flag {
        flag: "CF4_MCP=<the board's MCP server>",
        why: "tells the door extension how to start the board's MCP server",
    },
    Flag {
        flag: "CF4_BIN=<the cf4 program>",
        why: "where the conversation is kept, or for the Chief or Counsel: the door \
              extension runs `cf4 session-role --quiet` with the session each `session_start` is in \
              (startup, `/new`, `/resume`, `/fork`), so that the board hears a session begun in the \
              terminal",
    },
    Flag {
        flag: "CF4_TURN=1",
        why: "for the Chief or Counsel: as each turn starts (`before_agent_start`), the \
              door extension runs `cf4 session-role --turn` and adds what changed of the team since \
              its conversation was last told (the whole team, the first time), and a word to read \
              its role brief first where its session was not given it as it is now, to the turn, as a \
              message the model reads and the screen does not show, whether the person typed or \
              the board did. It asks the board nothing between turns, so an idle member stays idle",
    },
];

pub struct Pi;

impl Harness for Pi {
    fn id(&self) -> &'static str {
        "pi"
    }

    fn meta(&self) -> HarnessMeta {
        HarnessMeta {
            id: "pi",
            display_name: "Pi",
            program: "pi",
            capabilities: HarnessCapabilities { supports_mcp: true },
            install: InstallPaths {
                home_dirs: &[&[".pi", "bin"], &[".local", "bin"]],
                windows_local_dir: None,
                managed_bin_env: Some(("PI_CODING_AGENT_DIR", &[".pi", "agent"])),
            },
            asks_folder_trust: false,
            login_args: &[],
        }
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    /// By `pi --help`: the options that say which session it is to be in, or that none is
    /// kept.
    fn names_a_conversation(&self, own_args: &[String]) -> bool {
        const NAMING: &[&str] =
            &["-c", "--continue", "-r", "--resume", "--session", "--session-id", "--fork", "--no-session"];
        crate::any_option(own_args, NAMING)
    }

    /// `--model` (with `--provider`, or `provider/id`, and a thinking level after a colon),
    /// `--thinking` (`pi --help`).
    fn pick_flags(&self) -> crate::pick::PickFlags {
        crate::pick::PickFlags {
            model: &["--model"],
            effort: &["--thinking"],
            provider: Some("--provider"),
            effort_after_model: &["off", "minimal", "low", "medium", "high", "xhigh", "max"],
            fixed: crate::pick::Options { flags: &["--approve", "-a"], ..Default::default() },
            // The person's choice to leave the project's own files out, which the board's
            // `--approve` would undo: it stands in for it (`launch`).
            merged: crate::pick::Options { flags: &["--no-approve", "-na"], ..Default::default() },
            ..Default::default()
        }
    }
    /// `pi --mode rpc`'s `get_available_models`, asked until the list stands still
    /// ([`models`]); on a Refresh, after `pi update --models`.
    fn model_read(&self, place: &crate::models::ReadPlace<'_>) -> Option<crate::models::ModelRead> {
        Some(models::read(place))
    }

    /// The session file of the session it was started on (`--session-id`), as ConsensFlow 3
    /// finds and reads it ([`record`]).
    fn record_at(&self, place: &crate::record::RecordPlace<'_>, name: &str) -> Result<crate::record::RecordAt, String> {
        record::at(place, name)
    }

    fn record_entries(&self, text: &str) -> Vec<crate::record::Entry> {
        record::entries(text)
    }

    fn record_last_used(&self, text: &str) -> Option<crate::record::LastUsed> {
        record::last_used(text)
    }

    fn record_refusal(&self, text: &str) -> Option<crate::record::Refusal> {
        record::refusal(text)
    }
    fn supersedes_error(&self, text: &str, said: Option<&str>, since_ms: Option<u64>) -> bool {
        record::supersedes_error(text, said, since_ms)
    }
    fn record_turn_error(&self, text: &str) -> Option<crate::record::TurnError> {
        record::turn_error(text)
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        self.launch_with_capabilities(member, &crate::capabilities::LaunchCapabilities::default())
    }

    fn launch_with_capabilities(
        &self,
        member: &MemberLaunch<'_>,
        caps: &crate::capabilities::LaunchCapabilities,
    ) -> LaunchSpec {
        let extension = member.launch_dir.join("cf4-door.mjs");
        let door = member.launch_dir.join("door.txt");

        let role = member.launch_dir.join("role.md");
        let mut args = vec![
            "--extension".to_owned(),
            extension.to_string_lossy().into_owned(),
            "--append-system-prompt".to_owned(),
            role.to_string_lossy().into_owned(),
        ];
        // The project's files trusted for this run, unless the person leaves them out: a
        // member's own `--approve` is dropped before the launch (`pick_flags`), and its own
        // `--no-approve` passed once, in the place of the board's.
        let flags = self.pick_flags();
        let (no_approve, own_args) = crate::pick::take_out(&flags, &flags.merged, member.args);
        args.push(if no_approve.is_empty() { "--approve" } else { "--no-approve" }.to_owned());
        if let Some(model) = member.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        // Pi's thinking level, for this run.
        if let Some(effort) = member.effort {
            args.extend(["--thinking".to_owned(), effort.to_owned()]);
        }
        // The conversation: Pi takes one name both to begin a session under and to come
        // back to it ("existing session with the ID, creating it otherwise").
        let named = match member.conversation {
            Some(Conversation::TakeUpFile { path, .. }) => {
                args.extend(["--session".to_owned(), path.to_owned()]);
                Named::AsAsked
            }
            Some(Conversation::New { name } | Conversation::TakeUp { name }) => {
                args.extend(["--session-id".to_owned(), name.to_owned()]);
                Named::AsAsked
            }
            None => Named::NotKept,
        };
        if caps.pi.exclude_tools.is_empty() {
            args.extend(own_args);
        } else {
            let mut merged: Vec<String> = Vec::new();
            let mut rest: Vec<String> = Vec::with_capacity(own_args.len());
            let mut iter = own_args.into_iter();
            let mut after_sep = false;
            while let Some(arg) = iter.next() {
                if !after_sep && arg == "--" {
                    after_sep = true;
                    rest.push(arg);
                    continue;
                }
                if !after_sep && arg == "--exclude-tools" {
                    if let Some(val) = iter.next() {
                        for part in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                            if !merged.iter().any(|x| x == part) {
                                merged.push(part.to_owned());
                            }
                        }
                    }
                    continue;
                }
                if !after_sep {
                    if let Some(val) = arg.strip_prefix("--exclude-tools=") {
                        for part in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                            if !merged.iter().any(|x| x == part) {
                                merged.push(part.to_owned());
                            }
                        }
                        continue;
                    }
                }
                rest.push(arg);
            }
            for pat in &caps.pi.exclude_tools {
                if !merged.iter().any(|x| x == pat) {
                    merged.push(pat.clone());
                }
            }
            args.push("--exclude-tools".to_owned());
            args.push(merged.join(","));
            args.extend(rest);
        }

        let mut env = vec![
            ("PI_PROGRAM_STATUS".to_owned(), "1".to_owned()),
            ("CF4_DOOR".to_owned(), door.to_string_lossy().into_owned()),
        ];
        if let Some(mcp) = member.mcp {
            let server_env: serde_json::Map<String, serde_json::Value> =
                mcp.env.iter().map(|(name, value)| (name.clone(), serde_json::Value::from(value.as_str()))).collect();
            let config = serde_json::json!({
                "name": mcp.name,
                "command": mcp.command,
                "args": mcp.args,
                "env": server_env,
                "exposure": "direct",
                "description": "The ConsensFlow board: read your inbox, finish your task, ask a question.",
            });
            env.push(("CF4_MCP".to_owned(), config.to_string()));
        }
        // Where the conversation is kept, the door tells the host each session Pi starts on,
        // `/new` included (`ARCH-13`). A standing terminal for the Chief or Counsel has each
        // turn told what changed of its team as it starts (`BCC-05`).
        if member.conversation.is_some() || member.pre_turn {
            env.push(("CF4_BIN".to_owned(), member.cf4.to_string_lossy().into_owned()));
        }
        if member.pre_turn {
            env.push(("CF4_TURN".to_owned(), "1".to_owned()));
        }
        // Pi hands its own environment to the commands the agent runs.
        env.extend(member.agent_env.iter().cloned());

        LaunchSpec {
            conversation: named,
            program: "pi".to_owned(),
            args,
            env,
            files: vec![
                LaunchFile { path: extension, contents: DOOR_EXTENSION.to_owned() },
                LaunchFile { path: role, contents: member.role_brief.to_owned() },
            ],
            door: DeliveryDoor::File { path: door },
            status: StatusSource { settle_ms: 500, first_turn_within_ms: 0, passive_permission_block: None },
            briefed: true,
            // Unified last reply from Pi's own session transcript (`ARCH-14`).
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::McpServer;

    #[test]
    fn located_session_uses_the_exact_file_and_never_asks_pi_to_create_an_id() {
        let path = "/home/person/.pi/agent/sessions/with spaces/when_abc.jsonl";
        let spec = Pi.launch(&MemberLaunch {
            conversation: Some(Conversation::TakeUpFile { name: "abc", path }),
            pre_turn: true,
            ..crate::tests::member_launch(&[], false)
        });
        assert_eq!(spec.conversation, Named::AsAsked);
        assert!(spec.args.windows(2).any(|p| p == ["--session", path]));
        assert!(!spec.args.iter().any(|arg| arg == "--session-id" || arg == "abc"));
        assert!(spec.env.iter().any(|(name, _)| name == "CF4_TURN"));
    }

    fn launch(model: Option<&str>, own: &[String], mcp: Option<&McpServer>) -> LaunchSpec {
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        Pi.launch(&MemberLaunch {
            conversation: None,
            model,
            effort: None,
            args: own,
            cwd: Path::new("/work/demo"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &agent_env,
            mcp,
            role_brief: "You are a worker.",
            board_only_ask: true,
            own_settings: crate::OwnSettings::None,
            global_settings: crate::OwnSettings::None,
            via_batch_shim: false,
            pre_turn: false,
        })
    }

    #[test]
    fn board_only_ask_leaves_pi_arguments_alone() {
        let own = ["--exclude-tools".to_owned(), "edit".to_owned()];
        let native = Pi.launch(&crate::tests::member_launch(&own, false));
        let board = Pi.launch(&crate::tests::member_launch(&own, true));
        assert_eq!(board.args, native.args);
        assert!(board.args.ends_with(&own));
        assert_eq!(board.args.iter().filter(|arg| *arg == "--exclude-tools").count(), 1);
    }

    #[test]
    fn capability_exclude_tools_merges_with_member_exclude_tools() {
        let mut caps = crate::capabilities::LaunchCapabilities::default();
        caps.pi.exclude_tools = vec!["mcp__chrome_devtools__*".to_owned(), "mcp__playwright__*".to_owned()];
        let own = ["--exclude-tools".to_owned(), "edit".to_owned(), "--verbose".to_owned()];
        let spec = Pi.launch_with_capabilities(&crate::tests::member_launch(&own, false), &caps);
        assert_eq!(spec.args.iter().filter(|a| *a == "--exclude-tools").count(), 1);
        let at = spec.args.iter().position(|a| a == "--exclude-tools").unwrap();
        assert_eq!(spec.args[at + 1], "edit,mcp__chrome_devtools__*,mcp__playwright__*");
        assert_eq!(spec.args.last().map(String::as_str), Some("--verbose"));
    }

    #[test]
    fn the_door_is_a_file_handed_in_by_the_extension_written_for_this_launch() {
        let ext = Path::new("/launch/w1").join("cf4-door.mjs");
        let role = Path::new("/launch/w1").join("role.md");
        let door = Path::new("/launch/w1").join("door.txt");
        let spec = launch(None, &[], None);
        assert_eq!(spec.program, "pi");
        assert_eq!(
            spec.args,
            [
                "--extension",
                ext.to_string_lossy().as_ref(),
                "--append-system-prompt",
                role.to_string_lossy().as_ref(),
                "--approve",
            ]
        );
        // The member's place on the board is added to Pi's instructions from a file.
        assert_eq!(spec.files.len(), 2);
        assert_eq!(spec.files[1].path, role);
        assert_eq!(spec.files[1].contents, "You are a worker.");
        assert_eq!(spec.files[0].path, ext);
        assert!(spec.files[0].contents.contains("pi.sendUserMessage"));
        // Replies are read directly from Pi's session transcript (`ARCH-14`).
        assert!(!spec.env.iter().any(|(k, _)| k == "CF4_LAST_REPLY"));
        assert!(spec.files[0].contents.contains(".taking"));
        assert_eq!(spec.door, DeliveryDoor::File { path: door.clone() });
        let env = |name: &str| spec.env.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str());
        assert_eq!(env("PI_PROGRAM_STATUS"), Some("1"));
        assert_eq!(env("CF4_DOOR"), Some(door.to_string_lossy().as_ref()));
        // What must reach the agent's commands rides in Pi's own environment.
        assert_eq!(env("CF4_MEMBER"), Some("pass"));
        assert_eq!(env("CF4_MCP"), None);
    }

    #[test]
    fn the_projects_own_files_are_trusted_for_this_run_and_their_arguments_come_last() {
        // Pi's `--approve`: "Trust project-local files for this run" (`pi --help`, 1.7.0).
        let own = vec!["--no-session".to_owned()];
        let ext = Path::new("/launch/w1").join("cf4-door.mjs");
        let role = Path::new("/launch/w1").join("role.md");
        let with_its_own = launch(Some("openai/small"), &own, None);
        assert_eq!(
            with_its_own.args,
            [
                "--extension",
                ext.to_string_lossy().as_ref(),
                "--append-system-prompt",
                role.to_string_lossy().as_ref(),
                "--approve",
                "--model",
                "openai/small",
                "--no-session"
            ]
        );
        // A member's own `--approve` is kept as it was given (`m-3434`), and dropped from its
        // launch: the board's stands.
        for theirs in ["--approve", "-a"] {
            let own = vec![theirs.to_owned(), "--verbose".to_owned()];
            assert_eq!(Pi.own_pick(&own).rest, own);
            assert_eq!(Pi.drop_fixed(&own), ["--verbose"], "{theirs}");
        }
    }

    /// `m-3430`: the person's own `--no-approve` (`-na`) leaves the project's own files out of
    /// the run: it stands, once, in the place of the board's `--approve`, fresh or taken up. The
    /// board's extension and role are on the command line, which no project trust holds back.
    #[test]
    fn the_persons_no_approve_stands_in_place_of_the_boards_approve() {
        let extension = Path::new("/launch/w1").join("cf4-door.mjs").to_string_lossy().into_owned();
        for theirs in [&["--no-approve"][..], &["-na"], &["-na", "--approve", "--no-approve"], &["--no-approve=1"]] {
            let mut own: Vec<String> = theirs.iter().map(|word| (*word).to_owned()).collect();
            own.push("--verbose".to_owned());
            assert_eq!(Pi.own_pick(&own).rest, own);
            for conversation in [None, Some(Conversation::TakeUp { name: "s-1" })] {
                let spec = Pi
                    .launch(&MemberLaunch { conversation, ..crate::tests::member_launch(&Pi.drop_fixed(&own), false) });
                let approves: Vec<&String> = spec
                    .args
                    .iter()
                    .filter(|arg| ["--approve", "-a", "--no-approve", "-na"].iter().any(|o| crate::is_option(arg, o)))
                    .collect();
                assert_eq!(approves, ["--no-approve"], "{theirs:?}: {:?}", spec.args);
                assert_eq!(spec.args[..2], ["--extension".to_owned(), extension.clone()]);
                assert_eq!(spec.args.last().map(String::as_str), Some("--verbose"));
            }
        }
    }

    /// The extension itself, run by Node with a stand-in for Pi: atomically renames `door.txt`
    /// to `door.txt.taking` before reading and survives a throwing `sendUserMessage` (`ARCH-16`).
    #[test]
    fn the_extension_claims_door_atomically_and_survives_send_errors() {
        let Ok(node) = cf_process::Program::new("node").arg("--version").output() else {
            eprintln!("node is not installed: the extension was not run");
            return;
        };
        assert!(node.success());
        let tmp = tempfile::tempdir().unwrap();
        let extension = tmp.path().join("cf4-door.mjs");
        std::fs::write(&extension, DOOR_EXTENSION).unwrap();
        let door = tmp.path().join("door.txt");
        let script = r#"
import { existsSync, writeFileSync } from 'node:fs'
const handlers = {}
const received = []
let failNext = true
const pi = {
  on: (name, handler) => { handlers[name] = handler },
  registerMcpServer() {},
  sendUserMessage(msg) {
    if (failNext) { failNext = false; throw new Error('transient busy') }
    received.push(msg)
  },
}
const door = process.env.CF4_DOOR
const { default: loadDoor } = await import(process.env.THE_EXTENSION)
loadDoor(pi)
writeFileSync(door, 'first line\n')
handlers.session_start({}, { isIdle: () => true, hasPendingMessages: () => false })
await new Promise((r) => setTimeout(r, 300))
writeFileSync(door, 'second line\n')
await new Promise((r) => setTimeout(r, 300))
handlers.session_shutdown()
console.log(JSON.stringify({ received, leftover: existsSync(door), taking: existsSync(`${door}.taking`) }))
"#;
        let run = cf_process::Program::new("node")
            .args(["--input-type=module", "-e", script])
            .env("THE_EXTENSION", format!("file://{}", extension.display()))
            .env("CF4_DOOR", &door)
            .env("CF4_MCP", "")
            // No cf4 to tell the session to: `session_start` does nothing more (and never throws).
            .without("CF4_BIN")
            .output()
            .unwrap();
        assert!(run.success(), "{}", String::from_utf8_lossy(&run.stderr));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            r#"{"received":["second line"],"leftover":false,"taking":false}"#
        );
    }

    /// A Pi started from a team member's Pi inherits neither its door nor the board's server
    /// (`T-1102`). Pi 1.10.0 runs the extension again in the same process on `/new`, `/resume` and
    /// `/fork`, and reads its module anew on `/reload`: each time the door is still there, and the
    /// server is added again.
    #[test]
    fn the_extension_keeps_its_door_over_a_new_session_and_leaves_none_to_a_child() {
        let Ok(node) = cf_process::Program::new("node").arg("--version").output() else {
            eprintln!("node is not installed: the extension was not run");
            return;
        };
        assert!(node.success());
        let tmp = tempfile::tempdir().unwrap();
        let extension = tmp.path().join("cf4-door.mjs");
        std::fs::write(&extension, DOOR_EXTENSION).unwrap();
        let door = tmp.path().join("door.txt");
        let script = r#"
import { execFileSync } from 'node:child_process'
import { writeFileSync } from 'node:fs'
const door = process.env.CF4_DOOR
const seen = []
const session = async (loadDoor, line) => {
  const handlers = {}
  let server, handed
  loadDoor({
    on: (name, handler) => { handlers[name] = handler },
    registerMcpServer: (name, config) => { server = { name, ...config } },
    sendUserMessage: (text) => { handed = text },
  })
  const names = "JSON.stringify(Object.keys(process.env).filter((name) => /^CF4_(DOOR|MCP|MEMBER)$/.test(name)))"
  const child = JSON.parse(execFileSync(process.execPath, ['-p', names], { encoding: 'utf8' }))
  writeFileSync(door, line)
  handlers.session_start?.({}, { isIdle: () => true, hasPendingMessages: () => false })
  await new Promise((r) => setTimeout(r, 300))
  handlers.session_shutdown?.()
  seen.push({ server, handed, child })
}
const { default: started } = await import(process.env.THE_EXTENSION)
await session(started, 'at the start')
await session(started, 'after /new')
const { default: reloaded } = await import(`${process.env.THE_EXTENSION}?reload`)
await session(reloaded, 'after /reload')
console.log(JSON.stringify(seen))
"#;
        let run = cf_process::Program::new("node")
            .args(["--input-type=module", "-e", script])
            .env("THE_EXTENSION", format!("file://{}", extension.display()))
            .env("CF4_DOOR", &door)
            .env("CF4_MCP", r#"{"name":"cf-board","command":"/bin/cf4"}"#)
            .env("CF4_MEMBER", "pass")
            .without("CF4_BIN")
            .output()
            .unwrap();
        assert!(run.success(), "{}", String::from_utf8_lossy(&run.stderr));
        let seen: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
        let session = |line: &str| {
            serde_json::json!({
                "server": { "name": "cf-board", "command": "/bin/cf4" },
                "handed": line,
                "child": ["CF4_MEMBER"],
            })
        };
        assert_eq!(seen, serde_json::json!([session("at the start"), session("after /new"), session("after /reload")]));
    }

    /// The extension tells the host each session Pi starts on (`/new` reloads it and starts the
    /// session again: Pi 1.9.0 has no event for a switch), by `cf4 session-role --quiet` with
    /// the session's id on its input; nothing for a session that is not kept, one with no id, or
    /// no member; and a cf4 that cannot be started takes nothing down (`ARCH-13`).
    #[cfg(unix)]
    #[test]
    fn the_extension_tells_each_kept_session_to_cf4_and_survives_a_missing_one() {
        use std::os::unix::fs::PermissionsExt as _;
        let Ok(node) = cf_process::Program::new("node").arg("--version").output() else {
            eprintln!("node is not installed: the extension was not run");
            return;
        };
        assert!(node.success());
        let tmp = tempfile::tempdir().unwrap();
        let extension = tmp.path().join("cf4-door.mjs");
        std::fs::write(&extension, DOOR_EXTENSION).unwrap();
        let told = tmp.path().join("told");
        std::fs::create_dir(&told).unwrap();
        // A stand-in for cf4: what each run was asked, and what it was handed, in files of its own.
        let cf4 = tmp.path().join("cf4");
        let dir = told.display();
        std::fs::write(&cf4, format!("#!/bin/sh\nprintf '%s' \"$*\" > '{dir}/args-'$$\ncat > '{dir}/in-'$$\n"))
            .unwrap();
        std::fs::set_permissions(&cf4, std::fs::Permissions::from_mode(0o755)).unwrap();
        let script = r#"
const handlers = {}
const pi = { on: (name, handler) => { handlers[name] = handler }, registerMcpServer() {}, sendUserMessage() {} }
const { default: loadDoor } = await import(process.env.THE_EXTENSION)
loadDoor(pi)
const ctx = (id, persisted) => ({
  isIdle: () => false,
  hasPendingMessages: () => false,
  sessionManager: { getSessionId: () => id, isPersisted: () => persisted },
})
handlers.session_start({ reason: 'startup' }, ctx('sess-a', true))
handlers.session_start({ reason: 'new' }, ctx('sess-unkept', false))
handlers.session_start({ reason: 'new' }, ctx('', true))
handlers.session_start({ reason: 'new' }, { isIdle: () => false })
handlers.session_start({ reason: 'new' }, ctx('sess-b', true))
await new Promise((r) => setTimeout(r, 1500))
handlers.session_shutdown()
console.log('done')
"#;
        let run = |bin: &Path, member: &str| {
            cf_process::Program::new("node")
                .args(["--input-type=module", "-e", script])
                .env("THE_EXTENSION", format!("file://{}", extension.display()))
                .env("CF4_DOOR", tmp.path().join("door.txt"))
                .env("CF4_MCP", "")
                .env("CF4_BIN", bin)
                .env("CF4_MEMBER", member)
                .output()
                .unwrap()
        };
        let ran = run(&cf4, "rg-pass");
        assert!(ran.success(), "{}", String::from_utf8_lossy(&ran.stderr));
        assert_eq!(String::from_utf8_lossy(&ran.stdout).trim(), "done");
        let read = |prefix: &str| {
            let mut all: Vec<String> = std::fs::read_dir(&told)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with(prefix))
                .map(|path| std::fs::read_to_string(path).unwrap())
                .collect();
            all.sort();
            all
        };
        assert_eq!(read("args-"), ["session-role --quiet", "session-role --quiet"]);
        assert_eq!(read("in-"), [r#"{"session_id":"sess-a"}"#, r#"{"session_id":"sess-b"}"#]);
        // No member: nothing is told.
        std::fs::remove_dir_all(&told).unwrap();
        std::fs::create_dir(&told).unwrap();
        let ran = run(&cf4, "");
        assert!(ran.success(), "{}", String::from_utf8_lossy(&ran.stderr));
        assert!(read("").is_empty());
        // A cf4 that is not there: Pi goes on.
        let ran = run(&tmp.path().join("no-such-cf4"), "rg-pass");
        assert!(ran.success(), "{}", String::from_utf8_lossy(&ran.stderr));
        assert_eq!(String::from_utf8_lossy(&ran.stdout).trim(), "done");
    }

    /// `CF4_BIN` (the cf4 the door runs to tell the host the session) is set where the
    /// conversation is kept, and only there.
    #[test]
    fn cf4_is_handed_to_the_door_only_where_the_conversation_is_kept() {
        let launched = |conversation: Option<Conversation<'_>>| {
            Pi.launch(&MemberLaunch {
                conversation,
                model: None,
                effort: None,
                args: &[],
                cwd: Path::new("/work/demo"),
                launch_dir: Path::new("/launch/w1"),
                cf4: Path::new("/Applications/ConsensFlow 4.app/cf4"),
                agent_env: &[],
                mcp: None,
                role_brief: "",
                board_only_ask: false,
                own_settings: crate::OwnSettings::None,
                global_settings: crate::OwnSettings::None,
                via_batch_shim: false,
                pre_turn: false,
            })
        };
        let bin = |spec: &LaunchSpec| spec.env.iter().find(|(key, _)| key == "CF4_BIN").map(|(_, value)| value.clone());
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        for conversation in [Conversation::New { name }, Conversation::TakeUp { name }] {
            let spec = launched(Some(conversation));
            assert_eq!(spec.conversation, Named::AsAsked);
            assert_eq!(bin(&spec).as_deref(), Some("/Applications/ConsensFlow 4.app/cf4"));
        }
        let none = launched(None);
        assert_eq!(none.conversation, Named::NotKept);
        assert_eq!(bin(&none), None);
    }

    /// `BCC-05`: a standing terminal (`pre_turn`) has the door hand
    /// each turn its team news (`CF4_TURN=1`), with the cf4 to ask, whether its conversation is
    /// kept or not; any other terminal, neither.
    #[test]
    fn a_standing_seats_door_is_told_to_hand_each_turn_its_team_news() {
        let env = |pre_turn, conversation| {
            let spec = Pi.launch(&MemberLaunch {
                conversation,
                pre_turn,
                cf4: Path::new("/bin/cf4"),
                ..crate::tests::member_launch(&[], false)
            });
            let read = |name: &str| spec.env.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
            (read("CF4_TURN"), read("CF4_BIN"))
        };
        let bin = Some("/bin/cf4".to_owned());
        assert_eq!(env(true, None), (Some("1".to_owned()), bin.clone()));
        assert_eq!(env(true, Some(Conversation::TakeUp { name: "s" })), (Some("1".to_owned()), bin.clone()));
        assert_eq!(env(false, Some(Conversation::New { name: "s" })), (None, bin));
        assert_eq!(env(false, None), (None, None));
    }

    /// `BCC-05`: the extension itself, run by Node with a stand-in for Pi and one for cf4. As each
    /// turn starts (`before_agent_start`), it runs `cf4 session-role --turn` with the kept
    /// session's id (`{}` for one that is not kept), and adds what it answers as a message the
    /// model reads and the screen does not show (Pi 1.9.1's docs/extensions.md). Nothing for no
    /// answer, an answer that is no JSON, a cf4 that is not there, or one too slow: Pi goes on,
    /// within the door's wait. Without CF4_TURN, it hands nothing at all.
    #[cfg(unix)]
    #[test]
    fn the_extension_hands_each_turn_its_team_news_and_never_holds_pi_up() {
        use std::os::unix::fs::PermissionsExt as _;
        let Ok(node) = cf_process::Program::new("node").arg("--version").output() else {
            eprintln!("node is not installed: the extension was not run");
            return;
        };
        assert!(node.success());
        let tmp = tempfile::tempdir().unwrap();
        let extension = tmp.path().join("cf4-door.mjs");
        std::fs::write(&extension, DOOR_EXTENSION).unwrap();
        let told = tmp.path().join("told");
        std::fs::create_dir(&told).unwrap();
        // Stand-ins for cf4, each saying what it was asked and handed, then answering as named.
        let stand_in = |name: &str, answer: &str| {
            let path = tmp.path().join(name);
            let dir = told.display();
            std::fs::write(
                &path,
                format!("#!/bin/sh\nprintf '%s' \"$*\" > '{dir}/args-{name}'\ncat > '{dir}/in-{name}'\n{answer}\n"),
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let news = r#"printf '%s' '{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"Your team as it stands:\n@chief: chief on pi"}}'"#;
        let script = r#"
const handlers = {}
const pi = { on: (name, handler) => { handlers[name] = handler }, registerMcpServer() {}, sendUserMessage() {} }
const { default: loadDoor } = await import(process.env.THE_EXTENSION)
loadDoor(pi)
const ctx = (id, persisted) => ({ sessionManager: { getSessionId: () => id, isPersisted: () => persisted } })
const started = Date.now()
const said = handlers.before_agent_start
  ? await handlers.before_agent_start({ messageType: 'user', prompt: 'hi' }, ctx('sess-a', process.env.PERSISTED === '1'))
  : 'no handler'
console.log(JSON.stringify({ said: said ?? null, waited: Date.now() - started }))
"#;
        let run = |bin: &Path, persisted: bool, turn: bool| {
            let mut program = cf_process::Program::new("node")
                .args(["--input-type=module", "-e", script])
                .env("THE_EXTENSION", format!("file://{}", extension.display()))
                .env("CF4_DOOR", tmp.path().join("door.txt"))
                .env("CF4_MCP", "")
                .env("CF4_BIN", bin)
                .env("CF4_MEMBER", "rg-pass")
                .env("PERSISTED", if persisted { "1" } else { "0" });
            program = if turn { program.env("CF4_TURN", "1") } else { program.without("CF4_TURN") };
            let ran = program.output().unwrap();
            assert!(ran.success(), "{}", String::from_utf8_lossy(&ran.stderr));
            serde_json::from_slice::<serde_json::Value>(&ran.stdout).unwrap()
        };
        let read = |name: &str| std::fs::read_to_string(told.join(name)).unwrap_or_default();

        let answering = stand_in("news", news);
        let ran = run(&answering, true, true);
        assert_eq!(
            ran["said"],
            serde_json::json!({ "message": {
                "customType": "consensflow-team",
                "content": "Your team as it stands:\n@chief: chief on pi",
                "display": false,
            } })
        );
        assert_eq!(
            (read("args-news"), read("in-news")),
            ("session-role --turn".to_owned(), r#"{"session_id":"sess-a"}"#.to_owned())
        );
        run(&answering, false, true);
        assert_eq!(read("in-news"), "{}", "a session that is not kept is not named");

        for (name, answer) in [("silent", ""), ("garbled", "printf 'not json'"), ("slow", "exec sleep 6")] {
            let ran = run(&stand_in(name, answer), true, true);
            assert_eq!(ran["said"], serde_json::Value::Null, "{name}");
            assert!(ran["waited"].as_u64().unwrap() < 5_000, "{name}: {ran}");
        }
        let ran = run(&tmp.path().join("no-such-cf4"), true, true);
        assert_eq!(ran["said"], serde_json::Value::Null);
        // Not asked for: no handler, and no cf4 run.
        let ran = run(&stand_in("unasked", news), true, false);
        assert_eq!(ran["said"], "no handler");
        assert_eq!(read("args-unasked"), "");
    }

    #[test]
    fn the_boards_mcp_server_is_handed_to_the_extension_as_pi_reads_one() {
        let mcp = McpServer {
            name: "cf-board".to_owned(),
            command: "/app/cf4".to_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![("CF4_MEMBER".to_owned(), "pass".to_owned())],
        };
        let spec = launch(None, &[], Some(&mcp));
        let text = spec.env.iter().find(|(key, _)| key == "CF4_MCP").map(|(_, value)| value.clone()).unwrap();
        let config: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(config["name"], "cf-board");
        assert_eq!(config["command"], "/app/cf4");
        assert_eq!(config["args"][0], "mcp");
        assert_eq!(config["env"]["CF4_MEMBER"], "pass");
        assert_eq!(config["exposure"], "direct");
    }

    #[test]
    fn everything_the_adapter_adds_is_in_its_list_of_flags() {
        let mcp = McpServer {
            name: "cf-board".to_owned(),
            command: "/app/cf4".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
        };
        let spec = Pi.launch(&MemberLaunch {
            conversation: None,
            model: Some("m"),
            effort: None,
            args: &[],
            cwd: Path::new("/work/demo"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &[],
            mcp: Some(&mcp),
            role_brief: "",
            board_only_ask: false,
            own_settings: crate::OwnSettings::None,
            global_settings: crate::OwnSettings::None,
            via_batch_shim: false,
            pre_turn: false,
        });
        let listed = |what: &str| Pi.flags().iter().any(|flag| flag.flag.starts_with(what));
        for arg in spec.args.iter().filter(|arg| arg.starts_with("--")) {
            assert!(listed(arg), "{arg} is passed and not listed");
        }
        for (name, _) in &spec.env {
            assert!(listed(&format!("{name}=")), "{name} is set and not listed");
        }
    }
}
