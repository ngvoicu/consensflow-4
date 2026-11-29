//! Claude Code.
//!
//! Claude Code reports its status when the terminal answers its question, which the host
//! does. It has no door of its own that can be used from outside, so the board's one line is
//! typed. It has no flag that trusts a folder for one launch and needs none: a copy is a
//! git worktree of the project, and Claude Code trusts a worktree of a project the person
//! has trusted.

use crate::{Conversation, Named, 
    sh_quoted, DeliveryDoor, Flag, Harness, LastReply, LaunchFile, LaunchSpec, SeatLaunch,
    StatusSource,
};

const FLAGS: &[Flag] = &[
    Flag {
        flag: "--mcp-config <launch folder>/mcp.json",
        why: "the board's MCP server, beside the person's own",
    },
    Flag {
        flag: "--allowedTools mcp__cf-board,Bash(cf4 inbox),Bash(cf4 task *),Bash(cf4 ask *),Bash(cf4 answer *),Bash(cf4 say *),Bash(cf4 board)",
        why: "the board's own tools, and the cf4 commands a seat has, run without a question \
              each time; everything else asks as the person has set it",
    },
    Flag {
        flag: "--append-system-prompt <the seat's role text>",
        why: "adds the seat's place on the board to Claude Code's own instructions; nothing \
              of them is replaced",
    },
    Flag {
        flag: "--settings {\"hooks\":{\"Stop\":[run: cf4 turn-said <launch folder>/said.txt]}}",
        why: "one hook for this launch, beside the person's own: as a turn ends, Claude Code \
              hands it the agent's last reply, which it leaves in a file so that the Chief \
              can be told in the worker's own words. It prints nothing and never holds a \
              turn. Left out when the seat's own arguments carry --settings: those are kept",
    },
    Flag {
        flag: "--session-id <a name the board made>",
        why: "the conversation's name, given as it starts, so that the seat comes back to it; \
              left out when the seat's own arguments say which conversation it is to be in",
    },
    Flag {
        flag: "--resume <that name>",
        why: "in place of --session-id, when the seat comes back to its conversation",
    },
    Flag {
        flag: "--model <model>",
        why: "only when the seat names a model",
    },
];

/// The `cf4` commands a seat's agent runs, as Claude Code's allow rules name them.
const SEAT_COMMANDS: &[&str] = &["inbox", "task *", "ask *", "answer *", "say *", "board"];

pub struct Claude;

impl Harness for Claude {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    /// By `claude --help` (2.1): the options that say which conversation it is to be in, or
    /// that it is none to come back to.
    fn names_a_conversation(&self, own_args: &[String]) -> bool {
        const NAMING: &[&str] = &[
            "-c",
            "--continue",
            "-r",
            "--resume",
            "--session-id",
            "--fork-session",
            "--from-pr",
            "--teleport",
            "--cloud",
            "--bg",
            "--background",
            "--no-session-persistence",
        ];
        crate::any_option(own_args, NAMING)
    }

    fn launch(&self, seat: &SeatLaunch<'_>) -> LaunchSpec {
        let mut args = Vec::new();
        let mut files = Vec::new();
        // The commands a seat has, one by one: `cf4 *` would also name what is the person's
        // alone, such as stopping the host.
        let mut allowed: Vec<String> = SEAT_COMMANDS
            .iter()
            .map(|command| format!("Bash(cf4 {command})"))
            .collect();
        if let Some(mcp) = seat.mcp {
            let env: serde_json::Map<String, serde_json::Value> = mcp
                .env
                .iter()
                .map(|(name, value)| (name.clone(), serde_json::Value::from(value.as_str())))
                .collect();
            let mut servers = serde_json::Map::new();
            servers.insert(
                mcp.name.clone(),
                serde_json::json!({
                    "type": "stdio",
                    "command": mcp.command,
                    "args": mcp.args,
                    "env": env,
                }),
            );
            let config = seat.launch_dir.join("mcp.json");
            args.push("--mcp-config".to_owned());
            args.push(config.to_string_lossy().into_owned());
            files.push(LaunchFile {
                path: config,
                contents: serde_json::json!({ "mcpServers": servers }).to_string(),
            });
            allowed.insert(0, format!("mcp__{}", mcp.name));
        }
        // Each of these two takes a list: the option that follows ends it, so that none of
        // the person's own arguments is taken for part of one.
        args.push("--allowedTools".to_owned());
        args.push(allowed.join(","));
        args.push("--append-system-prompt".to_owned());
        args.push(seat.role_brief.to_owned());
        // What the agent said as its turn ended. Claude Code takes one --settings: where the
        // seat's own arguments carry theirs, theirs is the one, and the board says what
        // happened without the agent's words.
        let own_settings = seat
            .args
            .iter()
            .any(|arg| arg == "--settings" || arg.starts_with("--settings="));
        let said = (!own_settings).then(|| seat.launch_dir.join("said.txt"));
        if let Some(said) = &said {
            let command = format!(
                "{} turn-said {}",
                sh_quoted(&seat.cf4.to_string_lossy()),
                sh_quoted(&said.to_string_lossy())
            );
            let hook = serde_json::json!({ "type": "command", "command": command, "timeout": 5 });
            args.push("--settings".to_owned());
            args.push(serde_json::json!({ "hooks": { "Stop": [{ "hooks": [hook] }] } }).to_string());
        }
        if let Some(model) = seat.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        // The conversation: named as it starts, and taken up by that name later. Claude Code
        // ends at once when asked to resume a name it has no conversation for (one that
        // never had a turn; one it was kept from saving): the host then starts a new one.
        let named = match seat.conversation {
            Some(Conversation::New { name }) => {
                args.extend(["--session-id".to_owned(), name.to_owned()]);
                Named::AsAsked
            }
            Some(Conversation::TakeUp { name }) => {
                args.extend(["--resume".to_owned(), name.to_owned()]);
                Named::AsAsked
            }
            None => Named::NotKept,
        };
        args.extend(seat.args.iter().cloned());

        LaunchSpec {
            conversation: named,
            program: "claude".to_owned(),
            args,
            // Claude Code hands its own environment to the commands the agent runs.
            env: seat.agent_env.to_vec(),
            files,
            door: DeliveryDoor::TypedLine { enter_after_ms: 300 },
            status: StatusSource { settle_ms: 500 },
            briefed: true,
            last_reply: said.map(LastReply::File),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::McpServer;

    fn launch(in_copy: bool, model: Option<&str>, own: &[String], mcp: Option<&McpServer>) -> LaunchSpec {
        let agent_env = vec![("CF4_SEAT".to_owned(), "pass".to_owned())];
        Claude.launch(&SeatLaunch {
            conversation: None,
            model,
            args: own,
            cwd: Path::new("/copies/demo/T-1"),
            in_copy,
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &agent_env,
            mcp,
            role_brief: "You are a worker.",
        })
    }

    /// The settings added for one launch: one hook, run as a turn ends, with a limit of five
    /// seconds; the program and the file each as one word for the shell.
    const SAID_HOOK: &str = "{\"hooks\":{\"Stop\":[{\"hooks\":[{\"command\":\"'/bin/cf4' turn-said '/launch/w1/said.txt'\",\"timeout\":5,\"type\":\"command\"}]}]}}";

    #[test]
    fn the_hook_is_left_out_when_the_person_names_settings_of_their_own() {
        // Claude Code takes one --settings: theirs is kept, and nothing is said to be left
        // where nothing will be.
        for own in [
            vec!["--settings".to_owned(), "/their/settings.json".to_owned()],
            vec!["--settings={\"model\":\"x\"}".to_owned()],
        ] {
            let spec = launch(true, None, &own, None);
            assert_eq!(spec.args.iter().filter(|arg| arg.starts_with("--settings")).count(), 1, "{own:?}");
            assert!(spec.args.ends_with(&own), "{:?}", spec.args);
            assert_eq!(spec.last_reply, None);
        }
    }

    #[test]
    fn a_folder_with_a_space_or_a_quote_in_its_name_is_one_word_for_the_shell() {
        assert_eq!(sh_quoted("/Users/me/Library/Application Support/cf4"), "'/Users/me/Library/Application Support/cf4'");
        assert_eq!(sh_quoted("/it's/here"), "'/it'\\''s/here'");
    }

    #[test]
    fn the_board_is_added_beside_the_persons_own_servers_and_its_tools_do_not_ask() {
        let mcp = McpServer {
            name: "cf-board".to_owned(),
            command: "/app/cf4".to_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![("CF4_SEAT".to_owned(), "pass".to_owned())],
        };
        let spec = launch(true, Some("haiku"), &["--permission-mode".to_owned(), "plan".to_owned()], Some(&mcp));
        assert_eq!(spec.program, "claude");
        assert_eq!(
            spec.args,
            [
                "--mcp-config",
                "/launch/w1/mcp.json",
                "--allowedTools",
                "mcp__cf-board,Bash(cf4 inbox),Bash(cf4 task *),Bash(cf4 ask *),\
                 Bash(cf4 answer *),Bash(cf4 say *),Bash(cf4 board)",
                "--append-system-prompt",
                "You are a worker.",
                // One hook for this launch: it leaves what the agent said in a file.
                "--settings",
                SAID_HOOK,
                "--model",
                "haiku",
                // The person's own arguments, last.
                "--permission-mode",
                "plan",
            ]
        );
        assert_eq!(spec.last_reply, Some(LastReply::File("/launch/w1/said.txt".into())));
        assert_eq!(spec.files.len(), 1);
        assert_eq!(spec.files[0].path, Path::new("/launch/w1/mcp.json"));
        let config: serde_json::Value = serde_json::from_str(&spec.files[0].contents).unwrap();
        let server = &config["mcpServers"]["cf-board"];
        assert_eq!(server["command"], "/app/cf4");
        assert_eq!(server["args"][0], "mcp");
        assert_eq!(server["env"]["CF4_SEAT"], "pass");
        // The role text is in Claude Code's own instructions: the server does not repeat it.
        assert!(server["env"].get("CF4_BRIEF").is_none());
        assert!(spec.briefed);
    }

    #[test]
    fn a_copy_and_the_project_are_launched_alike_and_the_line_is_typed() {
        // No flag trusts a folder: a copy is a worktree of the project, which Claude Code
        // trusts when the person has trusted the project.
        let in_copy = launch(true, None, &[], None);
        let in_project = launch(false, None, &[], None);
        assert_eq!(in_copy.args, in_project.args);
        assert_eq!(
            in_copy.args,
            [
                "--allowedTools",
                "Bash(cf4 inbox),Bash(cf4 task *),Bash(cf4 ask *),Bash(cf4 answer *),\
                 Bash(cf4 say *),Bash(cf4 board)",
                "--append-system-prompt",
                "You are a worker.",
                "--settings",
                SAID_HOOK,
            ]
        );
        assert!(in_copy.files.is_empty());
        assert_eq!(in_copy.door, DeliveryDoor::TypedLine { enter_after_ms: 300 });
        // What must reach the agent's commands rides in Claude Code's own environment.
        assert_eq!(in_copy.env, [("CF4_SEAT".to_owned(), "pass".to_owned())]);
    }
}
