//! Codex.
//!
//! Codex reports its status itself. A team member acts without asking first and outside
//! Codex's sandbox, as ConsensFlow 3 starts every one. A sandbox (the person's own choice) keeps
//! the agent's commands from the host's socket, so the board reaches the agent as an MCP server
//! too: its tools are approved for the launch, and its own instructions carry the member's role
//! text. A
//! message goes in by `codex queue` once the board knows the thread, which every tool call
//! names; until then the board's one line is typed.

use crate::{Conversation, Named, DeliveryDoor, Flag, Harness, LaunchSpec, MemberLaunch, StatusSource};

const FLAGS: &[Flag] = &[
    Flag {
        flag: "--no-daemon",
        why: "the agent runs inside this pane and not in Codex's shared background server, so \
              closing the pane ends it",
    },
    Flag {
        flag: "--dangerously-bypass-approvals-and-sandbox",
        why: "Codex's own mode for acting without asking first and outside its sandbox, as \
              ConsensFlow 3 starts every team member, fresh and taken up, so that none waits on a \
              question nobody watches. Left out when the team member's own arguments say how \
              Codex asks or sandboxes (-a, --ask-for-approval, -s, --sandbox, --full-auto)",
    },
    Flag {
        flag: "resume <the session's name>",
        why: "Codex's own command for coming back to a session, when the team member comes back to \
              its conversation: by the name Codex gave it, which the board heard from the \
              agent. Left out when the team member's own arguments say which session it is to be in",
    },
    Flag {
        flag: "-c check_for_update_on_startup=false",
        why: "Codex's own setting for not looking for an update as it starts. Its \"Update \
              available\" chooser reports no status, and its default answer updates Codex",
    },
    Flag {
        flag: "-c projects={\"<the project's folder>\"={trust_level=\"trusted\"}}",
        why: "trusts the project's folder for this launch, named as Codex resolves it, so Codex \
              does not stop to ask; nothing is saved in the person's config. Before the person's \
              own arguments: a setting of theirs for it is read later, and wins",
    },
    Flag {
        flag: "-c mcp_servers.cf-board={command, args, env, default_tools_approval_mode=\"approve\"}",
        why: "the board's MCP server, beside the person's own. Its tools are approved for this \
              launch: Codex's sandbox keeps the cf4 command from the host, so the tools are \
              how the agent reaches the board. The server's own instructions carry the team member's \
              role text",
    },
    Flag {
        flag: "-c shell_environment_policy.set.<NAME>=<value>",
        why: "hands the board's settings (the team member's pass, the host's socket) to the \
              commands the agent runs; Codex does not pass the pane's own \
              environment on when the person's config says inherit = \"core\"",
    },
    Flag {
        flag: "-m <model>",
        why: "only when the team member names a model",
    },
    Flag {
        flag: "-c shell_environment_policy.set.CF4_SESSION_FROM=\"CODEX_THREAD_ID\"",
        why: "one of those settings: tells the cf4 command which variable names Codex's \
              thread, so the board can hand later messages in with codex queue. The board's \
              MCP server is told the same in its own environment",
    },
];

/// How Codex names the thread with each MCP tool call, in the call's `_meta`.
const THREAD_IN_META: &str = "threadId";
/// The variable that names the thread in the commands the agent runs.
const THREAD_IN_ENV: &str = "CODEX_THREAD_ID";

/// A string as TOML reads one.
fn toml_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(ch))),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn toml_table(pairs: &[(String, String)]) -> String {
    let inner: Vec<String> = pairs
        .iter()
        .map(|(name, value)| format!("{}={}", toml_string(name), toml_string(value)))
        .collect();
    format!("{{{}}}", inner.join(","))
}

pub struct Codex;

impl Harness for Codex {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    /// By `codex --help` (0.172): `resume` and `fork` are commands of its own that say which
    /// session it is to be in; a member whose own arguments hold one gets none added.
    fn names_a_conversation(&self, own_args: &[String]) -> bool {
        own_args
            .iter()
            .take_while(|arg| arg.as_str() != "--")
            .any(|arg| arg == "resume" || arg == "fork")
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let mut args = vec!["--no-daemon".to_owned()];
        const ASKING: &[&str] = &[
            "-a",
            "--ask-for-approval",
            "-s",
            "--sandbox",
            "--full-auto",
            "--dangerously-bypass-approvals-and-sandbox",
        ];
        if !crate::any_option(member.args, ASKING) {
            args.push("--dangerously-bypass-approvals-and-sandbox".to_owned());
        }
        args.extend(["-c".to_owned(), "check_for_update_on_startup=false".to_owned()]);
        let mut set = |key: String, value: String| {
            args.push("-c".to_owned());
            args.push(format!("{key}={value}"));
        };
        // The project's folder, trusted for this launch (an inline table: a dotted key with
        // the folder in it does not take).
        set(
            "projects".to_owned(),
            format!("{{{}={{trust_level=\"trusted\"}}}}", toml_string(&member.cwd.to_string_lossy())),
        );
        if let Some(mcp) = member.mcp {
            let mut env = mcp.env.clone();
            env.push(("CF4_BRIEF".to_owned(), "1".to_owned()));
            env.push(("CF4_SESSION_META".to_owned(), THREAD_IN_META.to_owned()));
            let list: Vec<String> = mcp.args.iter().map(|arg| toml_string(arg)).collect();
            set(
                format!("mcp_servers.{}", mcp.name),
                format!(
                    "{{command={},args=[{}],env={},default_tools_approval_mode=\"approve\"}}",
                    toml_string(&mcp.command),
                    list.join(","),
                    toml_table(&env)
                ),
            );
        }
        // What must reach the agent's commands. PATH is left to the pane's own environment:
        // Codex passes that one on, and adds to it itself.
        let mut for_commands: Vec<(String, String)> = member
            .agent_env
            .iter()
            .filter(|(name, _)| name != "PATH")
            .cloned()
            .collect();
        for_commands.push(("CF4_SESSION_FROM".to_owned(), THREAD_IN_ENV.to_owned()));
        for (name, value) in &for_commands {
            set(
                format!("shell_environment_policy.set.{name}"),
                toml_string(value),
            );
        }
        if let Some(model) = member.model {
            args.push("-m".to_owned());
            args.push(model.to_owned());
        }
        args.extend(member.args.iter().cloned());
        // The conversation: Codex names its own session (its thread), and the board hears
        // that name with the agent's first call. A new one is given no name. One is taken
        // up with Codex's own `resume <thread>`, which is a command: it stands after every
        // option, the person's own too, which are options of Codex's and not of the command.
        let named = match member.conversation {
            Some(Conversation::New { .. }) => Named::FromTheAgent,
            Some(Conversation::TakeUp { name }) => {
                args.extend(["resume".to_owned(), name.to_owned()]);
                Named::FromTheAgent
            }
            None => Named::NotKept,
        };

        LaunchSpec {
            conversation: named,
            program: "codex".to_owned(),
            args,
            env: member.agent_env.to_vec(),
            files: Vec::new(),
            door: DeliveryDoor::Command {
                program: "codex".to_owned(),
                args: ["queue", "--thread", "{session}", "--message", "{line}"]
                    .map(str::to_owned)
                    .to_vec(),
                // Codex takes keys that arrive in a burst for a paste; Enter waits it out.
                enter_after_ms: 300,
                // A queued message is picked up some seconds after it is queued.
                taken_within_ms: 30_000,
            },
            // Starting, Codex reports idle, works for about a second, and reports idle again.
            status: StatusSource { settle_ms: 1500 },
            briefed: member.mcp.is_some(),
            // Codex runs a hook only once the person has said they trust it, or with its
            // check for that switched off for the launch: neither is ConsensFlow's to do.
            last_reply: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::McpServer;

    fn board() -> McpServer {
        McpServer {
            name: "cf-board".to_owned(),
            command: "/app/cf4".to_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![("CF4_MEMBER".to_owned(), "pass".to_owned())],
        }
    }

    fn launch(model: Option<&str>, own: &[String], mcp: Option<&McpServer>) -> LaunchSpec {
        let agent_env = vec![
            ("CF4_MEMBER".to_owned(), "pass".to_owned()),
            ("PATH".to_owned(), "/app:/usr/bin".to_owned()),
            ("GIT_CONFIG_GLOBAL".to_owned(), "/copies/demo/T-1.gitconfig".to_owned()),
        ];
        Codex.launch(&MemberLaunch {
            conversation: None,
            model,
            args: own,
            cwd: Path::new("/Users/me/.consensflow4/copies/demo/T-1"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &agent_env,
            mcp,
            role_brief: "You are a worker.",
        })
    }

    /// The value given to `-c <key>=`, when it is given.
    fn config<'a>(spec: &'a LaunchSpec, key: &str) -> Option<&'a str> {
        spec.args.windows(2).find_map(|pair| {
            (pair[0] == "-c")
                .then(|| pair[1].strip_prefix(key)?.strip_prefix('='))
                .flatten()
        })
    }

    #[test]
    fn the_agent_runs_in_the_pane_and_the_update_chooser_is_not_shown() {
        let spec = launch(None, &[], None);
        assert_eq!(spec.program, "codex");
        assert_eq!(spec.args[0], "--no-daemon");
        assert_eq!(config(&spec, "check_for_update_on_startup"), Some("false"));
        // Nothing is written for a Codex launch: everything is on the command line.
        assert!(spec.files.is_empty());
    }

    #[test]
    fn a_member_acts_without_asking_and_outside_codexs_sandbox_unless_the_person_says_otherwise() {
        // As ConsensFlow 3 starts every Codex window, fresh and taken up.
        let bypass = "--dangerously-bypass-approvals-and-sandbox";
        let spec = launch(None, &[], None);
        assert_eq!(spec.args.iter().filter(|arg| *arg == bypass).count(), 1, "{:?}", spec.args);
        let taken_up = Codex.launch(&MemberLaunch {
            conversation: Some(Conversation::TakeUp { name: "t-1" }),
            model: None,
            args: &[],
            cwd: Path::new("/work/demo"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &[],
            mcp: None,
            role_brief: "",
        });
        let at = taken_up.args.iter().position(|arg| arg == bypass).unwrap();
        assert!(at < taken_up.args.len() - 2, "an option of Codex's, before its resume: {:?}", taken_up.args);
        // The person's own word on approvals or the sandbox stands, and none is added.
        for own in [&["-a", "never"][..], &["--ask-for-approval=on-request"], &["-s", "workspace-write"], &["--sandbox", "read-only"], &["--full-auto"], &[bypass]] {
            let own: Vec<String> = own.iter().map(|arg| (*arg).to_owned()).collect();
            let spec = launch(None, &own, None);
            assert_eq!(spec.args.iter().filter(|arg| *arg == bypass).count(), usize::from(own[0] == bypass), "{own:?}: {:?}", spec.args);
            assert!(spec.args.ends_with(&own));
        }
    }

    fn launch_in(cwd: &str, own: &[String]) -> LaunchSpec {
        Codex.launch(&MemberLaunch {
            conversation: None,
            model: None,
            args: own,
            cwd: Path::new(cwd),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &[],
            mcp: None,
            role_brief: "You are a worker.",
        })
    }

    #[test]
    fn the_projects_folder_is_trusted_for_this_launch_only() {
        // Codex asks to trust a folder it does not know. Told on the command line, by the
        // folder as it resolves it, it trusts it for the launch and saves nothing (the
        // six-harness probes, 2026-11-26); a dotted key does not take.
        let spec = launch(None, &[], None);
        assert_eq!(
            config(&spec, "projects"),
            Some(r#"{"/Users/me/.consensflow4/copies/demo/T-1"={trust_level="trusted"}}"#)
        );
        // A folder on Windows, as TOML reads it.
        assert_eq!(
            config(&launch_in(r"C:\Users\Me\demo", &[]), "projects"),
            Some(r#"{"C:\\Users\\Me\\demo"={trust_level="trusted"}}"#)
        );
        // Before the person's own arguments, which Codex reads later: theirs win.
        let own = vec!["-c".to_owned(), "projects={}".to_owned()];
        let spec = launch_in("/work/demo", &own);
        let at = spec.args.iter().position(|arg| arg.starts_with("projects={\"")).unwrap();
        assert!(at < spec.args.len() - 2, "{:?}", spec.args);
        assert_eq!(spec.args[spec.args.len() - 2..], own);
    }

    #[test]
    fn the_board_comes_as_tools_approved_for_the_launch_that_carry_the_role_text() {
        let mcp = board();
        let spec = launch(None, &[], Some(&mcp));
        assert_eq!(
            config(&spec, "mcp_servers.cf-board"),
            Some(
                "{command=\"/app/cf4\",args=[\"mcp\"],env={\"CF4_MEMBER\"=\"pass\",\
                 \"CF4_BRIEF\"=\"1\",\"CF4_SESSION_META\"=\"threadId\"},\
                 default_tools_approval_mode=\"approve\"}"
            )
        );
        assert!(spec.briefed);
        // Without the board's server nothing carries the role text: it is read with the
        // first inbox.
        assert!(!launch(None, &[], None).briefed);
        // The person's own `developer_instructions` are not replaced.
        assert_eq!(config(&spec, "developer_instructions"), None);
    }

    #[test]
    fn the_boards_settings_reach_the_agents_commands_by_codexs_own_policy() {
        let spec = launch(None, &[], None);
        assert_eq!(config(&spec, "shell_environment_policy.set.CF4_MEMBER"), Some("\"pass\""));
        assert_eq!(
            config(&spec, "shell_environment_policy.set.GIT_CONFIG_GLOBAL"),
            Some("\"/copies/demo/T-1.gitconfig\"")
        );
        assert_eq!(
            config(&spec, "shell_environment_policy.set.CF4_SESSION_FROM"),
            Some("\"CODEX_THREAD_ID\"")
        );
        // PATH rides in the pane's own environment, which Codex passes on and adds to.
        assert_eq!(config(&spec, "shell_environment_policy.set.PATH"), None);
        assert!(spec.env.contains(&("PATH".to_owned(), "/app:/usr/bin".to_owned())));
    }

    #[test]
    fn a_message_is_typed_until_the_thread_is_known_and_then_queued() {
        let spec = launch(Some("gpt-small"), &["-a".to_owned(), "never".to_owned()], None);
        assert_eq!(
            spec.door,
            DeliveryDoor::Command {
                program: "codex".to_owned(),
                args: vec![
                    "queue".to_owned(),
                    "--thread".to_owned(),
                    "{session}".to_owned(),
                    "--message".to_owned(),
                    "{line}".to_owned()
                ],
                enter_after_ms: 300,
                taken_within_ms: 30_000,
            }
        );
        // The model, then the person's own arguments, last.
        let tail: Vec<&str> = spec.args.iter().rev().take(4).rev().map(String::as_str).collect();
        assert_eq!(tail, ["-m", "gpt-small", "-a", "never"]);
    }

    #[test]
    fn text_is_written_as_toml_reads_it() {
        assert_eq!(toml_string("plain"), "\"plain\"");
        assert_eq!(toml_string("a \"b\" \\ c\nd"), "\"a \\\"b\\\" \\\\ c\\nd\"");
        assert_eq!(toml_string("bell\u{7}"), "\"bell\\u0007\"");
    }
}
