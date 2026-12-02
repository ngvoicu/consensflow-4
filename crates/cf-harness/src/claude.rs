//! Claude Code.
//!
//! Claude Code reports its status when the terminal answers its question, which the host
//! does. It has no door of its own that can be used from outside, so the board's one line is
//! typed. It has no flag that trusts a folder for one launch: a team member works in the
//! project's own folder, which the person trusts in Claude Code once, as for their own use. A
//! team member acts without asking first, in Claude Code's own mode for it.

use crate::{Conversation, Named, 
    sh_quoted, DeliveryDoor, Flag, Harness, LastReply, LaunchFile, LaunchSpec, MemberLaunch,
    StatusSource,
};

const FLAGS: &[Flag] = &[
    Flag {
        flag: "--mcp-config <launch folder>/mcp.json",
        why: "the board's MCP server, beside the person's own",
    },
    Flag {
        flag: "--allowedTools mcp__cf-board,Bash(cf4 inbox),Bash(cf4 task *),Bash(cf4 ask *),Bash(cf4 answer *),Bash(cf4 say *),Bash(cf4 board)",
        why: "the board's own tools, and the cf4 commands a team member has, run without a question \
              each time; everything else asks as the person has set it",
    },
    Flag {
        flag: "--append-system-prompt <the team member's role text>",
        why: "adds the team member's place on the board to Claude Code's own instructions; nothing \
              of them is replaced",
    },
    Flag {
        flag: "--permission-mode bypassPermissions",
        why: "Claude Code's own mode for acting without asking first, as ConsensFlow 3 starts every \
              team member, so that none waits on a question nobody watches; the checks Claude \
              Code keeps in that mode stay. Left out when the team member's own arguments name a \
              mode, or carry --settings (the settings below are what skip its one-time \
              acceptance dialog)",
    },
    Flag {
        flag: "--settings {\"hooks\":{\"Stop\":[run: cf4 turn-said <launch folder>/said.txt]}, \"permissions\":{\"defaultMode\":\"bypassPermissions\"}, \"skipDangerousModePermissionPrompt\":true}",
        why: "settings for this launch, beside the person's own: one hook, which as a turn ends \
              leaves the agent's last reply in a file so that the Chief can be told in the \
              worker's own words (it prints nothing and never holds a turn); and, with the mode \
              above, that mode without its one-time acceptance dialog. Left out when the team \
              member's own arguments carry --settings: those are kept",
    },
    Flag {
        flag: "--session-id <a name the board made>",
        why: "the conversation's name, given as it starts, so that the team member comes back to it; \
              left out when the team member's own arguments say which conversation it is to be in",
    },
    Flag {
        flag: "--resume <that name>",
        why: "in place of --session-id, when the team member comes back to its conversation",
    },
    Flag {
        flag: "--model <model>",
        why: "only when the team member names a model",
    },
];

/// The `cf4` commands a member's agent runs, as Claude Code's allow rules name them.
const MEMBER_COMMANDS: &[&str] = &["inbox", "task *", "ask *", "answer *", "say *", "board"];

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

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let mut args = Vec::new();
        let mut files = Vec::new();
        // The commands a member has, one by one: `cf4 *` would also name what is the person's
        // alone, such as stopping the host.
        let mut allowed: Vec<String> = MEMBER_COMMANDS
            .iter()
            .map(|command| format!("Bash(cf4 {command})"))
            .collect();
        if let Some(mcp) = member.mcp {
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
            let config = member.launch_dir.join("mcp.json");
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
        args.push(member.role_brief.to_owned());
        // What the agent said as its turn ended. Claude Code takes one --settings: where the
        // member's own arguments carry theirs, theirs is the one, and the board says what
        // happened without the agent's words.
        let own_settings = member
            .args
            .iter()
            .any(|arg| arg == "--settings" || arg.starts_with("--settings="));
        let said = (!own_settings).then(|| member.launch_dir.join("said.txt"));
        // Acting without asking first, unless the person's own arguments name a mode, or carry
        // the settings: the mode's one-time acceptance dialog is skipped only by ours.
        let bypass = !own_settings
            && !crate::any_option(member.args, &["--permission-mode", "--dangerously-skip-permissions"]);
        if bypass {
            args.extend(["--permission-mode".to_owned(), "bypassPermissions".to_owned()]);
        }
        if let Some(said) = &said {
            let command = format!(
                "{} turn-said {}",
                sh_quoted(&member.cf4.to_string_lossy()),
                sh_quoted(&said.to_string_lossy())
            );
            let hook = serde_json::json!({ "type": "command", "command": command, "timeout": 5 });
            let mut settings = serde_json::json!({ "hooks": { "Stop": [{ "hooks": [hook] }] } });
            if bypass {
                settings["permissions"] = serde_json::json!({ "defaultMode": "bypassPermissions" });
                settings["skipDangerousModePermissionPrompt"] = serde_json::json!(true);
            }
            args.push("--settings".to_owned());
            args.push(settings.to_string());
        }
        if let Some(model) = member.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        // The conversation: named as it starts, and taken up by that name later. Claude Code
        // ends at once when asked to resume a name it has no conversation for (one that
        // never had a turn; one it was kept from saving): the host then starts a new one.
        let named = match member.conversation {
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
        args.extend(member.args.iter().cloned());

        LaunchSpec {
            conversation: named,
            program: "claude".to_owned(),
            args,
            // Claude Code hands its own environment to the commands the agent runs.
            env: member.agent_env.to_vec(),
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

    fn launch(model: Option<&str>, own: &[String], mcp: Option<&McpServer>) -> LaunchSpec {
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        Claude.launch(&MemberLaunch {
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

    /// The settings added for one launch: one hook, run as a turn ends, with a limit of five
    /// seconds; the program and the file each as one word for the shell.
    const SAID_HOOK: &str = "{\"hooks\":{\"Stop\":[{\"hooks\":[{\"command\":\"'/bin/cf4' turn-said '/launch/w1/said.txt'\",\"timeout\":5,\"type\":\"command\"}]}]}}";

    /// The same, for a member that does not ask before it acts, as ConsensFlow 3 starts every
    /// one: Claude Code's own mode for it, with its one-time acceptance dialog skipped, which
    /// nobody could answer in a terminal the host started.
    const BYPASS_AND_SAID_HOOK: &str = "{\"hooks\":{\"Stop\":[{\"hooks\":[{\"command\":\"'/bin/cf4' turn-said '/launch/w1/said.txt'\",\"timeout\":5,\"type\":\"command\"}]}]},\"permissions\":{\"defaultMode\":\"bypassPermissions\"},\"skipDangerousModePermissionPrompt\":true}";

    #[test]
    fn the_hook_is_left_out_when_the_person_names_settings_of_their_own() {
        // Claude Code takes one --settings: theirs is kept, and nothing is said to be left
        // where nothing will be. The mode is theirs too: without the settings that skip its
        // acceptance dialog, bypassing would stop at that dialog.
        for own in [
            vec!["--settings".to_owned(), "/their/settings.json".to_owned()],
            vec!["--settings={\"model\":\"x\"}".to_owned()],
        ] {
            let spec = launch(None, &own, None);
            assert_eq!(spec.args.iter().filter(|arg| arg.starts_with("--settings")).count(), 1, "{own:?}");
            assert!(spec.args.ends_with(&own), "{:?}", spec.args);
            assert_eq!(spec.last_reply, None);
            assert!(!spec.args.iter().any(|arg| arg == "--permission-mode"), "{:?}", spec.args);
        }
    }

    #[test]
    fn a_member_acts_without_asking_unless_the_person_names_a_mode() {
        let spec = launch(None, &[], None);
        let mode = spec.args.iter().position(|arg| arg == "--permission-mode").map(|at| spec.args[at + 1].as_str());
        assert_eq!(mode, Some("bypassPermissions"), "{:?}", spec.args);
        let settings = spec.args.iter().position(|arg| arg == "--settings").map(|at| spec.args[at + 1].as_str());
        assert_eq!(settings, Some(BYPASS_AND_SAID_HOOK));
        // The person's own mode stands, alone, and the settings carry the hook only.
        for own in [vec!["--permission-mode", "default"], vec!["--permission-mode=plan"], vec!["--dangerously-skip-permissions"]] {
            let own: Vec<String> = own.into_iter().map(str::to_owned).collect();
            let spec = launch(None, &own, None);
            assert!(spec.args.ends_with(&own), "{:?}", spec.args);
            assert_eq!(spec.args.iter().filter(|arg| arg.starts_with("--permission-mode")).count(), usize::from(own[0].starts_with("--permission-mode")), "{:?}", spec.args);
            let settings = spec.args.iter().position(|arg| arg == "--settings").map(|at| spec.args[at + 1].as_str());
            assert_eq!(settings, Some(SAID_HOOK), "{own:?}");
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
            env: vec![("CF4_MEMBER".to_owned(), "pass".to_owned())],
        };
        let spec = launch(Some("haiku"), &["--permission-mode".to_owned(), "plan".to_owned()], Some(&mcp));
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
        assert_eq!(server["env"]["CF4_MEMBER"], "pass");
        // The role text is in Claude Code's own instructions: the server does not repeat it.
        assert!(server["env"].get("CF4_BRIEF").is_none());
        assert!(spec.briefed);
    }

    #[test]
    fn no_flag_trusts_a_folder_and_the_line_is_typed() {
        // Claude Code has no flag that trusts a folder for one launch: the person trusts the
        // project's folder in it once.
        let spec = launch(None, &[], None);
        assert_eq!(
            spec.args,
            [
                "--allowedTools",
                "Bash(cf4 inbox),Bash(cf4 task *),Bash(cf4 ask *),Bash(cf4 answer *),\
                 Bash(cf4 say *),Bash(cf4 board)",
                "--append-system-prompt",
                "You are a worker.",
                "--permission-mode",
                "bypassPermissions",
                "--settings",
                BYPASS_AND_SAID_HOOK,
            ]
        );
        assert!(spec.files.is_empty());
        assert_eq!(spec.door, DeliveryDoor::TypedLine { enter_after_ms: 300 });
        // What must reach the agent's commands rides in Claude Code's own environment.
        assert_eq!(spec.env, [("CF4_MEMBER".to_owned(), "pass".to_owned())]);
    }
}
