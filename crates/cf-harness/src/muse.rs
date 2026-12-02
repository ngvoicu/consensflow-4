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
        flag: "--yolo",
        why: "Muse Code's own \"disable approval and sandbox, trust this workspace\", for this run, \
              as ConsensFlow 3 starts every team member, so that none waits on a question nobody \
              watches; nothing is saved (a throwaway home, 2026-12-02). When the team member's own \
              arguments say how it asks (--yolo, --approval-mode, --disable-approval, \
              --permission-profile), theirs stand, and --trust-workspace is added in its place \
              unless theirs trust the folder already: the folder trusted for this run, and Muse \
              Code's own record of trusted folders left as it was",
    },
    Flag {
        flag: "--model <model>",
        why: "only when the team member names a model",
    },
    Flag {
        flag: "resume <session>",
        why: "Muse Code's own command for coming back to a session, when the team member comes \
              back to its own: by the id Muse Code gave it, which the board heard from the \
              agent's first call. It takes no prompt: a startup prompt among the person's own \
              arguments, given when the conversation began, is left out then, and every option \
              of theirs stays",
    },
    Flag {
        flag: "CF4_SESSION_FROM=MUSE_SESSION_ID",
        why: "in the pane's environment, handed by name to the board's server: tells it which \
              variable names Muse Code's session, so the board hears it; added only where the \
              board keeps the session",
    },
];

/// Muse Code's root options that are followed by their value, as `muse --help` lists them
/// (1.4.25).
const TAKES_A_VALUE: &[&str] = &[
    "--agents",
    "--provider",
    "--preset",
    "--model",
    "--contributor-mode",
    "-c",
    "--config",
    "--reasoning-effort",
    "--base-url",
    "--image",
    "--workspace",
    "--worktree-base",
    "--worktree-existing",
    "--approval-mode",
    "--permission-profile",
    "--approval-judge",
    "--echo-delay-ms",
    "--sandbox-network",
];

/// Its options whose value may be left out (`-w, --worktree [<MODE>]`): the word after one is
/// its value when that word is no option.
const MAY_TAKE_A_VALUE: &[&str] = &["-w", "--worktree"];

/// The person's own arguments without their startup prompt: every option, with its value,
/// and no word that is no option's. After a bare `--` all is the prompt. An option this list
/// does not know is taken to have no value.
fn options_only(own: &[String]) -> Vec<String> {
    let mut kept = Vec::with_capacity(own.len());
    let mut words = own.iter().peekable();
    while let Some(word) = words.next() {
        if word == "--" {
            break;
        }
        if !word.starts_with('-') {
            continue;
        }
        kept.push(word.clone());
        let written_with_it = word.contains('=') || (word.starts_with("-c") && word.len() > 2);
        if written_with_it {
            continue;
        }
        let takes = TAKES_A_VALUE.contains(&word.as_str());
        let may = MAY_TAKE_A_VALUE.contains(&word.as_str());
        if takes || (may && words.peek().is_some_and(|next| !next.starts_with('-'))) {
            if let Some(value) = words.next() {
                kept.push(value.clone());
            }
        }
    }
    kept
}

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
        let asks = crate::any_option(
            member.args,
            &["--yolo", "--approval-mode", "--disable-approval", "--permission-profile"],
        );
        if !asks {
            args.push("--yolo".to_owned());
        } else if !crate::any_option(member.args, &["--trust-workspace", "--yolo"]) {
            args.push("--trust-workspace".to_owned());
        }
        if let Some(model) = member.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        if kept && !env.contains(&from) {
            env.push(from);
        }
        match member.conversation {
            // Root options may stand on either side of `resume`; a prompt may not.
            Some(crate::Conversation::TakeUp { name }) => {
                args.push("resume".to_owned());
                args.push(name.to_owned());
                args.extend(options_only(member.args));
            }
            _ => args.extend(member.args.iter().cloned()),
        }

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

    fn taken_up(own: &[&str]) -> Vec<String> {
        let own: Vec<String> = own.iter().map(|arg| (*arg).to_owned()).collect();
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        Muse.launch(&MemberLaunch {
            conversation: Some(crate::Conversation::TakeUp { name: "4f1c2d3e-0000-4000-8000-000000000001" }),
            model: Some("small"),
            args: &own,
            cwd: Path::new("/projects/demo"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &agent_env,
            mcp: None,
            role_brief: "You are a worker.",
        })
        .args
    }

    /// `muse resume <session>` takes the session and the root options, and no prompt: with a
    /// startup prompt beside it, Muse Code refuses the whole line ("unknown argument
    /// `resume`") and ends, and the team member would be started on a new conversation. The
    /// prompt was given when the conversation began; taken up, it is left out, and every
    /// option of the person's stays, with its value.
    #[test]
    fn a_conversation_taken_up_keeps_the_persons_options_and_leaves_out_their_startup_prompt() {
        // Not asking, which trusts the folder too (--yolo), unless the person's own options say
        // how it asks; then the folder trusted for the launch, unless they trust it already.
        let with = |rest: &[&str]| -> Vec<String> {
            let asks = rest.iter().any(|arg| ["--yolo", "--approval-mode", "--disable-approval", "--permission-profile"].contains(arg));
            let trusted = rest.iter().any(|arg| ["--trust-workspace", "--yolo"].contains(arg));
            let ours: &[&str] = if !asks { &["--yolo"] } else if !trusted { &["--trust-workspace"] } else { &[] };
            let session = [ours, &["--model", "small", "resume", "4f1c2d3e-0000-4000-8000-000000000001"]].concat();
            session.iter().chain(rest).map(|arg| (*arg).to_owned()).collect()
        };
        assert_eq!(
            taken_up(&["--approval-mode", "never", "--trust-workspace", "Start by reading README.md"]),
            with(&["--approval-mode", "never", "--trust-workspace"])
        );
        // Options written with their value after an equals sign, or stuck to `-c`; a value
        // that is not an option's own is the prompt.
        assert_eq!(
            taken_up(&["-c", "a.b=1", "-cx=2", "--provider=auto", "--yolo", "go on", "--echo-delay-ms", "5"]),
            with(&["-c", "a.b=1", "-cx=2", "--provider=auto", "--yolo", "--echo-delay-ms", "5"])
        );
        // `--worktree` takes the word after it when that is no option, as Muse Code reads it.
        assert_eq!(taken_up(&["-w", "auto", "--yolo"]), with(&["-w", "auto", "--yolo"]));
        assert_eq!(taken_up(&["--worktree", "--yolo", "hi"]), with(&["--worktree", "--yolo"]));
        // After a bare `--`, everything is the prompt.
        assert_eq!(taken_up(&["--yolo", "--", "--not-an-option"]), with(&["--yolo"]));
        // Nothing of the person's is left out where there is no prompt.
        assert_eq!(taken_up(&["--approval-mode", "never"]), with(&["--approval-mode", "never"]));
    }

    /// A first launch keeps the person's startup prompt: it begins the conversation.
    #[test]
    fn a_first_launch_keeps_the_persons_startup_prompt() {
        let spec = launch(None, &["--yolo".to_owned(), "Start by reading README.md".to_owned()]);
        assert_eq!(spec.args, ["--yolo", "Start by reading README.md"]);
    }

    #[test]
    fn the_projects_folder_is_trusted_for_this_launch_only_and_their_arguments_come_last() {
        // `--trust-workspace`: Muse Code trusts the folder for the run and leaves its own record
        // of trusted folders as it was (the six-harness probes, 2026-11-26).
        // `--yolo`, as ConsensFlow 3 starts every Muse Code window: no approval and no sandbox,
        // and the folder trusted, for this run; nothing saved (a throwaway home, 2026-12-02:
        // no settings or trust file written).
        let plain = launch(None, &[]);
        assert_eq!(plain.program, "muse");
        assert_eq!(plain.args, ["--yolo"]);
        // The person's own word on how it asks stands; the folder is still trusted for the run.
        let own = vec!["--approval-mode".to_owned(), "never".to_owned()];
        let with_its_own = launch(Some("muse-spark-1.3"), &own);
        assert_eq!(
            with_its_own.args,
            ["--trust-workspace", "--model", "muse-spark-1.3", "--approval-mode", "never"]
        );
        // The person's own options that trust it already, or say how it asks: nothing doubled.
        for theirs in ["--yolo", "--disable-approval", "--permission-profile=strict"] {
            let ours: &[&str] = if theirs == "--yolo" { &[] } else { &["--trust-workspace"] };
            assert_eq!(launch(None, &[theirs.to_owned()]).args, [ours, &[theirs]].concat());
        }
        assert_eq!(launch(None, &["--trust-workspace".to_owned()]).args, ["--yolo", "--trust-workspace"]);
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
        assert_eq!(again.args[2..], ["--trust-workspace", "resume", "s-1", "--approval-mode", "never"]);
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
