//! `agy`, the Antigravity command line.
//!
//! `agy` reports its status when the terminal answers its question, which the host does, and
//! hands its own environment to the commands the agent runs. It has no door of its own, so
//! the board's one line is typed. The agent reads the member's role text with its first inbox,
//! and reaches the board by the `cf4` command. It names its own conversation and hands the
//! agent's commands its id, so the board hears the name with the agent's first call, as it
//! does Codex's, and takes the conversation up with `--conversation`.

use crate::{DeliveryDoor, Flag, Harness, LastReply, LaunchSpec, MemberLaunch, StatusSource};

const FLAGS: &[Flag] = &[
    Flag {
        flag: "--model <model>",
        why: "only when the team member names a model",
    },
    Flag {
        flag: "--conversation <id>",
        why: "agy's own way to come back to a conversation, when the team member comes back to \
              its own: by the id agy gave it, which the board heard from the agent's first call",
    },
    Flag {
        flag: "--dangerously-skip-permissions",
        why: "agy's own mode that approves every tool request, as ConsensFlow 3 starts every team \
              member, so that none waits on a question nobody watches. Left out when the team \
              member's own arguments name it or a --mode",
    },
    Flag {
        flag: "--settings {\"trustedWorkspaces\":[\"<the project's folder>\"]}",
        why: "trusts the project's folder for this launch, named as agy resolves it: agy asks \
              about a folder not in its trustedWorkspaces whatever its permission flag says. \
              Settings given here add to the person's own for the launch, and nothing is saved. \
              Left out when the team member's own arguments carry --settings: agy takes one, \
              and theirs is kept",
    },
    Flag {
        flag: "CF4_SESSION_FROM=ANTIGRAVITY_CONVERSATION_ID",
        why: "in the pane's environment, which agy hands to the agent's commands: tells the \
              cf4 command which variable names agy's conversation, so the board hears it; \
              added only where the board keeps the conversation",
    },
];

/// The variable `agy` names the agent's conversation in, for the commands the agent runs.
const CONVERSATION_IN_ENV: &str = "ANTIGRAVITY_CONVERSATION_ID";

pub struct Agy;

impl Harness for Agy {
    fn id(&self) -> &'static str {
        "agy"
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    /// By `agy --help`: `--conversation`, its aliases `-r` and `--resume`, and `--continue`
    /// (`-c`) say which conversation it is to be in.
    fn names_a_conversation(&self, own_args: &[String]) -> bool {
        crate::any_option(own_args, &["--conversation", "-r", "--resume", "--continue", "-c"])
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let mut args = Vec::new();
        if let Some(model) = member.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        let mut env = member.agent_env.to_vec();
        // Kept where the board asks for it: a new one is named by agy, and heard from the
        // agent; one to come back to is taken up by the id it was heard by.
        let conversation = match member.conversation {
            None => crate::Named::NotKept,
            Some(conversation) => {
                if let crate::Conversation::TakeUp { name } = conversation {
                    args.push("--conversation".to_owned());
                    args.push(name.to_owned());
                }
                env.push(("CF4_SESSION_FROM".to_owned(), CONVERSATION_IN_ENV.to_owned()));
                crate::Named::FromTheAgent
            }
        };
        if !crate::any_option(member.args, &["--dangerously-skip-permissions", "--mode"]) {
            args.push("--dangerously-skip-permissions".to_owned());
        }
        if !crate::any_option(member.args, &["--settings"]) {
            let trusted = serde_json::json!({ "trustedWorkspaces": [member.cwd.to_string_lossy()] });
            args.extend(["--settings".to_owned(), trusted.to_string()]);
        }
        args.extend(member.args.iter().cloned());

        LaunchSpec {
            conversation,
            program: "agy".to_owned(),
            args,
            env,
            files: Vec::new(),
            door: DeliveryDoor::TypedLine { enter_after_ms: 300 },
            // Starting, `agy` asks to sign in for a moment before it reports idle.
            status: StatusSource { settle_ms: 500 },
            briefed: false,
            // `agy` sends the first line of the agent's last reply with its own report that
            // the turn ended (seen: a reply of five lines, and its first in the report).
            // (Its hook for the end of a turn is handed a transcript's path and no reply.)
            last_reply: Some(LastReply::WithReport),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn launch(model: Option<&str>, own: &[String]) -> LaunchSpec {
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        Agy.launch(&MemberLaunch {
            conversation: None,
            model,
            args: own,
            cwd: Path::new("/copies/demo/T-1"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &agent_env,
            mcp: None,
            role_brief: "You are a worker.",
        })
    }

    #[test]
    fn what_the_agent_said_is_taken_from_agys_own_report_and_nothing_is_added_for_it() {
        // No hook, no file, no flag: the reply is in the report that the turn ended.
        let spec = launch(None, &[]);
        assert_eq!(spec.last_reply, Some(LastReply::WithReport));
        assert!(spec.files.is_empty());
        assert!(!spec.args.iter().any(|arg| arg.contains("hook")), "{:?}", spec.args);
    }

    fn launch_in(cwd: &str, own: &[String]) -> LaunchSpec {
        Agy.launch(&MemberLaunch {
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
    fn the_projects_folder_is_trusted_for_this_launch_only_and_their_arguments_come_last() {
        // agy asks to trust a folder not in its trustedWorkspaces "whatever the permission flag
        // says"; settings given on its command line add to the person's for the launch, and
        // nothing is saved (the six-harness probes, 2026-11-26). It compares the folder as it
        // resolves it.
        // And no question before acting: `--dangerously-skip-permissions`, as ConsensFlow 3
        // starts every agy window.
        let plain = launch(None, &[]);
        assert_eq!(plain.program, "agy");
        assert_eq!(
            plain.args,
            ["--dangerously-skip-permissions", "--settings", r#"{"trustedWorkspaces":["/copies/demo/T-1"]}"#]
        );
        // The person's own mode stands, alone.
        let own = vec!["--mode".to_owned(), "plan".to_owned()];
        let with_its_own = launch(Some("gemini-4-hydrogen-low"), &own);
        assert_eq!(
            with_its_own.args,
            [
                "--model",
                "gemini-4-hydrogen-low",
                "--settings",
                r#"{"trustedWorkspaces":["/copies/demo/T-1"]}"#,
                "--mode",
                "plan"
            ]
        );
        // A folder on Windows, as JSON reads it.
        assert_eq!(
            launch_in(r"C:\Users\Me\demo", &[]).args,
            ["--dangerously-skip-permissions", "--settings", r#"{"trustedWorkspaces":["C:\\Users\\Me\\demo"]}"#]
        );
        let theirs = vec!["--dangerously-skip-permissions".to_owned()];
        assert_eq!(launch(None, &theirs).args[..2], ["--settings", r#"{"trustedWorkspaces":["/copies/demo/T-1"]}"#]);
        // agy takes one --settings: the person's own is kept, and none is added.
        for theirs in [vec!["--settings", "/their/settings.json"], vec!["--settings={}"]] {
            let theirs: Vec<String> = theirs.into_iter().map(str::to_owned).collect();
            assert_eq!(launch(None, &theirs).args, [&["--dangerously-skip-permissions".to_owned()][..], &theirs[..]].concat());
        }
    }

    fn launched(conversation: Option<crate::Conversation<'_>>, own: &[String]) -> LaunchSpec {
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        Agy.launch(&MemberLaunch {
            conversation,
            model: None,
            args: own,
            cwd: Path::new("/demo"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &agent_env,
            mcp: None,
            role_brief: "You are a worker.",
        })
    }

    #[test]
    fn its_conversation_is_named_by_agy_and_heard_from_the_agents_own_calls() {
        // `agy` hands the agent's commands its conversation's id in ANTIGRAVITY_CONVERSATION_ID
        // (found in its program; tried live with the live come-back test). The cf4 command is
        // told which variable that is, and a conversation is taken up by `--conversation`.
        let from = ("CF4_SESSION_FROM".to_owned(), "ANTIGRAVITY_CONVERSATION_ID".to_owned());
        let new = launched(Some(crate::Conversation::New { name: "made-by-the-host" }), &[]);
        assert_eq!(new.conversation, crate::Named::FromTheAgent);
        assert!(new.env.contains(&from), "{:?}", new.env);
        assert!(!new.args.iter().any(|arg| arg == "made-by-the-host"), "{:?}", new.args);
        let own = vec!["--mode".to_owned(), "plan".to_owned()];
        let again = launched(Some(crate::Conversation::TakeUp { name: "c-1" }), &own);
        assert_eq!(again.conversation, crate::Named::FromTheAgent);
        assert_eq!(again.args, ["--conversation", "c-1", "--settings", r#"{"trustedWorkspaces":["/demo"]}"#, "--mode", "plan"]);
        assert!(again.env.contains(&from));
        // Asked for none, none is kept and nothing is added.
        let none = launched(None, &[]);
        assert_eq!(none.conversation, crate::Named::NotKept);
        assert!(!none.env.iter().any(|(name, _)| name == "CF4_SESSION_FROM"));
        // The person's own arguments that say which conversation: none is added.
        for own in [["--conversation", "x"], ["-r", "x"], ["--resume", "x"], ["--continue", "--mode"], ["-c", "--mode"]] {
            let own: Vec<String> = own.iter().map(|arg| (*arg).to_owned()).collect();
            assert!(Agy.names_a_conversation(&own), "{own:?}");
        }
        assert!(!Agy.names_a_conversation(&["--mode".to_owned(), "plan".to_owned()]));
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
