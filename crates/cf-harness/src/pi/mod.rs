//! Pi.
//!
//! Pi reports its status itself, takes a message through its own extension API with no key
//! typed, and adds an MCP server for one session from the same extension.

use crate::{
    Conversation, DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, HarnessTiming, InstallPaths,
    LastReply, LaunchFile, LaunchSpec, MemberLaunch, Named, StatusSource,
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
              trusted for this launch, and nothing is saved. Always: the team member's own word on \
              it (--approve, -a, --no-approve, -na) is dropped",
    },
    Flag {
        flag: "--session-id <a name the board made>",
        why: "the session's name, given as it starts and again when the team member comes back to \
              it; left out when the team member's own arguments say which session it is to be in",
    },
    Flag { flag: "--model <model>", why: "only when the team member names a model" },
    Flag {
        flag: "--thinking <effort>",
        why: "only when the team member's model was picked at an effort: Pi's thinking level for \
              this run",
    },
    Flag { flag: "PI_PROGRAM_STATUS=1", why: "Pi reports its status without waiting to be asked" },
    Flag { flag: "CF4_DOOR=<launch folder>/door.txt", why: "tells the door extension which file to hand in" },
    Flag {
        flag: "CF4_MCP=<the board's MCP server>",
        why: "tells the door extension how to start the board's MCP server",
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
            capabilities: HarnessCapabilities {
                can_generate_images: false,
                supports_mcp: true,
                has_model_listing: true,
                has_history_record: true,
                has_last_used_model: true,
                has_refusal_detection: true,
            },
            timing: HarnessTiming { settle_ms: 500, enter_again: 2, sign_in_stands_ms: 4_000 },
            install: InstallPaths {
                home_dirs: &[&[".pi", "bin"], &[".local", "bin"]],
                windows_local_dir: None,
                managed_bin_env: Some(("PI_CODING_AGENT_DIR", &[".pi", "agent"])),
            },
            session_env_exact: &[
                "PI_CODING_AGENT",
                "PI_SESSION_ID",
                "PI_SESSION_FILE",
                "PI_PROVIDER",
                "PI_MODEL",
                "PI_REASONING_LEVEL",
            ],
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
            fixed_flags: &["--approve", "-a", "--no-approve", "-na"],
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

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let extension = member.launch_dir.join("cf4-door.mjs");
        let door = member.launch_dir.join("door.txt");

        let role = member.launch_dir.join("role.md");
        let mut args = vec![
            "--extension".to_owned(),
            extension.to_string_lossy().into_owned(),
            "--append-system-prompt".to_owned(),
            role.to_string_lossy().into_owned(),
        ];
        // The project's files trusted for this run, always: a member's own choice of it is
        // dropped before the launch (`pick_flags`).
        args.push("--approve".to_owned());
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
            Some(Conversation::New { name } | Conversation::TakeUp { name }) => {
                args.extend(["--session-id".to_owned(), name.to_owned()]);
                Named::AsAsked
            }
            None => Named::NotKept,
        };
        if let Some(placed) = member.specmint.filter(|s| s.own_root.is_some()) {
            args.extend(["--skill".to_owned(), placed.skill_file.to_string_lossy().into_owned()]);
        }
        args.extend(member.args.iter().cloned());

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
            status: StatusSource { settle_ms: 500 },
            briefed: true,
            // Unified last reply from Pi's own session transcript (`ARCH-14`).
            last_reply: Some(LastReply::FromRecord),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::McpServer;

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
            own_settings: crate::OwnSettings::None,
            via_batch_shim: false,
            specmint: None,
        })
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
        assert_eq!(spec.last_reply, Some(LastReply::FromRecord));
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
        // A member's own word on it is dropped before the launch: the files are always trusted.
        for theirs in ["--approve", "-a", "--no-approve", "-na"] {
            let own = vec![theirs.to_owned(), "--verbose".to_owned()];
            assert_eq!(Pi.own_pick(&own).rest, ["--verbose"], "{theirs}");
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
const { default: loadDoor } = await import(process.env.THE_EXTENSION)
loadDoor(pi)
const door = process.env.CF4_DOOR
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
            .output()
            .unwrap();
        assert!(run.success(), "{}", String::from_utf8_lossy(&run.stderr));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            r#"{"received":["second line"],"leftover":false,"taking":false}"#
        );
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
            own_settings: crate::OwnSettings::None,
            via_batch_shim: false,
            specmint: None,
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
