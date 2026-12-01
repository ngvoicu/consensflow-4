//! Muse Code.
//!
//! Muse Code reports its status when the terminal answers its questions, which the host
//! does. Its own door refuses a sender from outside, so the board's one line is typed. It
//! runs the agent's commands in a sandbox that keeps them from the host's socket, so the
//! board reaches the agent as an MCP server, added for the run beside the person's own. Muse
//! Code does not hand a server's instructions to its model: the agent reads the member's role
//! text with its first inbox. It hands the server its session's id, so the board hears the
//! session with the agent's first call, and takes it up with `muse resume`.

use crate::{DeliveryDoor, Flag, Harness, LaunchSpec, MemberLaunch, StatusSource};

const FLAGS: &[Flag] = &[
    Flag {
        flag: "-c mcpServers.cf-board={\"command\",\"args\",\"env\":{\"<NAME>\":\"${<NAME>}\"}}",
        why: "the board's MCP server for this run, beside the person's own: Muse Code's \
              sandbox keeps the cf4 command from the host, so the tools are how the agent \
              reaches the board. The team member's pass is handed to it by name, not written out",
    },
    Flag {
        flag: "--model <model>",
        why: "only when the team member names a model",
    },
    Flag {
        flag: "resume <session>",
        why: "Muse Code's own command for coming back to a session, when the team member comes \
              back to its own: by the id Muse Code gave it, which the board heard from the \
              agent's first call",
    },
    Flag {
        flag: "CF4_SESSION_FROM=MUSE_SESSION_ID",
        why: "in the pane's environment, handed by name to the board's server: tells it which \
              variable names Muse Code's session, so the board hears it; added only where the \
              board keeps the session",
    },
];

/// The variable Muse Code names the agent's session in, for the MCP servers it starts.
const SESSION_IN_ENV: &str = "MUSE_SESSION_ID";

/// Which variable names the session, to the board's `cf4` command and server.
const CF4_SESSION_FROM: &str = "CF4_SESSION_FROM";

pub struct Muse;

impl Harness for Muse {
    fn id(&self) -> &'static str {
        "muse"
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    /// By `muse --help`: its `resume` command says which session it is to be in, and
    /// `--no-session-log` keeps none.
    fn names_a_conversation(&self, own_args: &[String]) -> bool {
        own_args
            .iter()
            .take_while(|arg| arg.as_str() != "--")
            .any(|arg| arg == "resume" || arg == "--no-session-log")
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let mut args = Vec::new();
        let mut env = member.agent_env.to_vec();
        // Kept where the board asks for it: Muse Code names the session, and the board's
        // server is told which variable holds that name.
        let kept = member.conversation.is_some();
        let from = (CF4_SESSION_FROM.to_owned(), SESSION_IN_ENV.to_owned());
        if let Some(mcp) = member.mcp {
            // The server's settings ride in the pane's environment and are passed on by
            // name: Muse Code takes a value there only as one whole `${NAME}`.
            let mut by_name = serde_json::Map::new();
            let mut server_env = mcp.env.clone();
            if kept {
                server_env.push(from.clone());
            }
            for pair in &server_env {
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
        if let Some(model) = member.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        if let Some(crate::Conversation::TakeUp { name }) = member.conversation {
            // Root options may stand on either side of `resume`.
            args.push("resume".to_owned());
            args.push(name.to_owned());
        }
        if kept && !env.contains(&from) {
            env.push(from);
        }
        args.extend(member.args.iter().cloned());

        LaunchSpec {
            conversation: if kept { crate::Named::FromTheAgent } else { crate::Named::NotKept },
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

    fn launch(model: Option<&str>, own: &[String]) -> LaunchSpec {
        launch_with(model, own, None)
    }

    fn launch_with(
        model: Option<&str>,
        own: &[String],
        mcp: Option<&crate::McpServer>,
    ) -> LaunchSpec {
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        Muse.launch(&MemberLaunch {
            conversation: None,
            model,
            args: own,
            cwd: Path::new("/copies/demo/T-1"),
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
                ("CF4_MEMBER".to_owned(), "pass".to_owned()),
                ("CF4_ROLE".to_owned(), "worker".to_owned()),
            ],
        };
        let spec = launch_with(None, &[], Some(&mcp));
        assert_eq!(spec.args[0], "-c");
        let (key, value) = spec.args[1].split_once('=').unwrap();
        // One server under its own key: the person's own servers are neither read nor named.
        assert_eq!(key, "mcpServers.cf-board");
        let server: serde_json::Value = serde_json::from_str(value).unwrap();
        assert_eq!(server["command"], "/app/cf4");
        assert_eq!(server["args"][0], "mcp");
        assert_eq!(
            server["env"],
            serde_json::json!({ "CF4_MEMBER": "${CF4_MEMBER}", "CF4_ROLE": "${CF4_ROLE}" })
        );
        // Muse Code refuses the run for a key it does not know there.
        assert_eq!(server.as_object().unwrap().len(), 3);
        // The pass itself is nowhere on the command line.
        assert!(spec.args.iter().all(|arg| !arg.contains("pass")), "{:?}", spec.args);
        // The pane's environment holds what the server is handed, each once.
        assert_eq!(
            spec.env,
            [
                ("CF4_MEMBER".to_owned(), "pass".to_owned()),
                ("CF4_ROLE".to_owned(), "worker".to_owned())
            ]
        );
        // Muse Code does not hand a server's instructions to its model.
        assert!(!spec.briefed);
    }

    #[test]
    fn no_folder_is_trusted_for_the_person_and_their_arguments_come_last() {
        let plain = launch(None, &[]);
        assert_eq!(plain.program, "muse");
        assert!(plain.args.is_empty());
        let own = vec!["--approval-mode".to_owned(), "never".to_owned()];
        let with_its_own = launch(Some("muse-spark-1.3"), &own);
        assert_eq!(
            with_its_own.args,
            ["--model", "muse-spark-1.3", "--approval-mode", "never"]
        );
    }

    #[test]
    fn its_session_is_named_by_muse_and_heard_from_the_boards_server() {
        // Muse Code hands an MCP server its session's id in MUSE_SESSION_ID (seen with a
        // probe server on 2026-12-01). The board's server is told which variable that is, by
        // name like its other settings, and a session is taken up with `muse resume <id>`.
        let mcp = crate::McpServer {
            name: "cf-board".to_owned(),
            command: "/app/cf4".to_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![("CF4_MEMBER".to_owned(), "pass".to_owned())],
        };
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        let launched = |conversation: Option<crate::Conversation<'_>>, own: &[String]| {
            Muse.launch(&MemberLaunch {
                conversation,
                model: None,
                args: own,
                cwd: Path::new("/demo"),
                launch_dir: Path::new("/launch/w1"),
                cf4: Path::new("/bin/cf4"),
                agent_env: &agent_env,
                mcp: Some(&mcp),
                role_brief: "You are a worker.",
            })
        };
        let from = ("CF4_SESSION_FROM".to_owned(), "MUSE_SESSION_ID".to_owned());
        let server_env = |spec: &LaunchSpec| -> serde_json::Value {
            let (_, value) = spec.args[1].split_once('=').unwrap();
            serde_json::from_str::<serde_json::Value>(value).unwrap()["env"].clone()
        };
        let new = launched(Some(crate::Conversation::New { name: "made-by-the-host" }), &[]);
        assert_eq!(new.conversation, crate::Named::FromTheAgent);
        assert!(new.env.contains(&from), "{:?}", new.env);
        assert_eq!(server_env(&new)["CF4_SESSION_FROM"], "${CF4_SESSION_FROM}");
        assert!(!new.args.iter().any(|arg| arg == "made-by-the-host" || arg == "resume"), "{:?}", new.args);
        let own = vec!["--approval-mode".to_owned(), "never".to_owned()];
        let again = launched(Some(crate::Conversation::TakeUp { name: "s-1" }), &own);
        assert_eq!(again.conversation, crate::Named::FromTheAgent);
        assert_eq!(again.args[2..], ["resume", "s-1", "--approval-mode", "never"]);
        // Asked for none, none is kept and nothing is added.
        let none = launched(None, &[]);
        assert_eq!(none.conversation, crate::Named::NotKept);
        assert!(!none.env.iter().any(|(name, _)| name == "CF4_SESSION_FROM"));
        assert!(server_env(&none).get("CF4_SESSION_FROM").is_none());
        // The person's own arguments that say which session, or that none is kept.
        assert!(Muse.names_a_conversation(&["resume".to_owned(), "x".to_owned()]));
        assert!(Muse.names_a_conversation(&["--no-session-log".to_owned()]));
        assert!(!Muse.names_a_conversation(&own));
    }

    #[test]
    fn the_line_is_typed_and_the_role_text_is_read_with_the_first_inbox() {
        let spec = launch(None, &[]);
        assert_eq!(spec.door, DeliveryDoor::TypedLine { enter_after_ms: 300 });
        assert!(!spec.briefed);
        assert!(spec.files.is_empty());
        assert_eq!(spec.env, [("CF4_MEMBER".to_owned(), "pass".to_owned())]);
    }
}
