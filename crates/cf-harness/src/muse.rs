//! Muse Code.
//!
//! Muse Code reports its status when the terminal answers its questions, which the host
//! does. Its own door refuses a sender from outside, so the board's one line is typed. It
//! runs the agent's commands in a sandbox that keeps them from the host's socket, so the
//! board reaches the agent as an MCP server, added for the run beside the person's own. Muse
//! Code does not hand a server's instructions to its model: the agent reads the seat's role
//! text with its first inbox.

use crate::{DeliveryDoor, Flag, Harness, LaunchSpec, SeatLaunch, StatusSource};

const FLAGS: &[Flag] = &[
    Flag {
        flag: "-c mcpServers.cf-board={\"command\",\"args\",\"env\":{\"<NAME>\":\"${<NAME>}\"}}",
        why: "the board's MCP server for this run, beside the person's own: Muse Code's \
              sandbox keeps the cf4 command from the host, so the tools are how the agent \
              reaches the board. The seat's pass is handed to it by name, not written out",
    },
    Flag {
        flag: "--trust-workspace",
        why: "only in a copy ConsensFlow made of the project: trusts that folder for this one \
              run; Muse Code does not save it",
    },
    Flag {
        flag: "--model <model>",
        why: "only when the seat names a model",
    },
];

pub struct Muse;

impl Harness for Muse {
    fn id(&self) -> &'static str {
        "muse"
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    fn launch(&self, seat: &SeatLaunch<'_>) -> LaunchSpec {
        let mut args = Vec::new();
        let mut env = seat.agent_env.to_vec();
        if let Some(mcp) = seat.mcp {
            // The server's settings ride in the pane's environment and are passed on by
            // name: Muse Code takes a value there only as one whole `${NAME}`.
            let mut by_name = serde_json::Map::new();
            for pair in &mcp.env {
                if !env.contains(pair) {
                    env.push(pair.clone());
                }
                by_name.insert(pair.0.clone(), format!("${{{}}}", pair.0).into());
            }
            let server = serde_json::json!({
                "command": mcp.command,
                "args": mcp.args,
                "env": by_name,
            });
            args.push("-c".to_owned());
            args.push(format!("mcpServers.{}={server}", mcp.name));
        }
        if seat.in_copy {
            args.push("--trust-workspace".to_owned());
        }
        if let Some(model) = seat.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        args.extend(seat.args.iter().cloned());

        LaunchSpec {
            conversation: crate::Named::NotKept,
            program: "muse".to_owned(),
            args,
            env,
            files: Vec::new(),
            door: DeliveryDoor::TypedLine { enter_after_ms: 300 },
            status: StatusSource { settle_ms: 500 },
            briefed: false,
            last_reply: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn launch(in_copy: bool, model: Option<&str>, own: &[String]) -> LaunchSpec {
        launch_with(in_copy, model, own, None)
    }

    fn launch_with(
        in_copy: bool,
        model: Option<&str>,
        own: &[String],
        mcp: Option<&crate::McpServer>,
    ) -> LaunchSpec {
        let agent_env = vec![("CF4_SEAT".to_owned(), "pass".to_owned())];
        Muse.launch(&SeatLaunch {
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

    #[test]
    fn the_board_comes_as_one_server_added_for_the_run_with_its_settings_passed_by_name() {
        let mcp = crate::McpServer {
            name: "cf-board".to_owned(),
            command: "/app/cf4".to_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![
                ("CF4_SEAT".to_owned(), "pass".to_owned()),
                ("CF4_ROLE".to_owned(), "worker".to_owned()),
            ],
        };
        let spec = launch_with(true, None, &[], Some(&mcp));
        assert_eq!(spec.args[0], "-c");
        let (key, value) = spec.args[1].split_once('=').unwrap();
        // One server under its own key: the person's own servers are neither read nor named.
        assert_eq!(key, "mcpServers.cf-board");
        let server: serde_json::Value = serde_json::from_str(value).unwrap();
        assert_eq!(server["command"], "/app/cf4");
        assert_eq!(server["args"][0], "mcp");
        assert_eq!(
            server["env"],
            serde_json::json!({ "CF4_SEAT": "${CF4_SEAT}", "CF4_ROLE": "${CF4_ROLE}" })
        );
        // Muse Code refuses the run for a key it does not know there.
        assert_eq!(server.as_object().unwrap().len(), 3);
        // The pass itself is nowhere on the command line.
        assert!(spec.args.iter().all(|arg| !arg.contains("pass")), "{:?}", spec.args);
        // The pane's environment holds what the server is handed, each once.
        assert_eq!(
            spec.env,
            [
                ("CF4_SEAT".to_owned(), "pass".to_owned()),
                ("CF4_ROLE".to_owned(), "worker".to_owned())
            ]
        );
        // Muse Code does not hand a server's instructions to its model.
        assert!(!spec.briefed);
    }

    #[test]
    fn only_a_copy_is_trusted_for_the_run_and_the_persons_arguments_come_last() {
        let in_project = launch(false, None, &[]);
        assert_eq!(in_project.program, "muse");
        assert!(in_project.args.is_empty());
        let own = vec!["--approval-mode".to_owned(), "never".to_owned()];
        let in_copy = launch(true, Some("muse-spark-1.3"), &own);
        assert_eq!(
            in_copy.args,
            ["--trust-workspace", "--model", "muse-spark-1.3", "--approval-mode", "never"]
        );
    }

    #[test]
    fn the_line_is_typed_and_the_role_text_is_read_with_the_first_inbox() {
        let spec = launch(true, None, &[]);
        assert_eq!(spec.door, DeliveryDoor::TypedLine { enter_after_ms: 300 });
        assert!(!spec.briefed);
        assert!(spec.files.is_empty());
        assert_eq!(spec.env, [("CF4_SEAT".to_owned(), "pass".to_owned())]);
    }
}
