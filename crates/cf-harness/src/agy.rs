//! `agy`, the Antigravity command line.
//!
//! `agy` reports its status when the terminal answers its question, which the host does, and
//! hands its own environment to the commands the agent runs. It has no door of its own, so
//! the board's one line is typed. The agent reads the seat's role text with its first inbox,
//! and reaches the board by the `cf4` command.

use crate::{DeliveryDoor, Flag, Harness, LastReply, LaunchSpec, SeatLaunch, StatusSource};

const FLAGS: &[Flag] = &[
    Flag {
        flag: "--settings {\"trustedWorkspaces\":[\"<the copy>\"]}",
        why: "only in a copy ConsensFlow made of the project: trusts that folder for this \
              session only; `agy` never saves what --settings is given",
    },
    Flag {
        flag: "--model <model>",
        why: "only when the seat names a model",
    },
];

pub struct Agy;

impl Harness for Agy {
    fn id(&self) -> &'static str {
        "agy"
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    fn launch(&self, seat: &SeatLaunch<'_>) -> LaunchSpec {
        let mut args = Vec::new();
        if seat.in_copy {
            let settings = serde_json::json!({ "trustedWorkspaces": [seat.cwd.to_string_lossy()] });
            args.push("--settings".to_owned());
            args.push(settings.to_string());
        }
        if let Some(model) = seat.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        args.extend(seat.args.iter().cloned());

        LaunchSpec {
            conversation: crate::Named::NotKept,
            program: "agy".to_owned(),
            args,
            env: seat.agent_env.to_vec(),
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

    fn launch(in_copy: bool, model: Option<&str>, own: &[String]) -> LaunchSpec {
        let agent_env = vec![("CF4_SEAT".to_owned(), "pass".to_owned())];
        Agy.launch(&SeatLaunch {
            conversation: None,
            model,
            args: own,
            cwd: Path::new("/copies/demo/T-1"),
            in_copy,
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
        let spec = launch(true, None, &[]);
        assert_eq!(spec.last_reply, Some(LastReply::WithReport));
        assert!(spec.files.is_empty());
        assert!(!spec.args.iter().any(|arg| arg.contains("hook")), "{:?}", spec.args);
    }

    #[test]
    fn only_a_copy_is_trusted_for_the_session_and_the_persons_arguments_come_last() {
        let in_project = launch(false, None, &[]);
        assert_eq!(in_project.program, "agy");
        assert!(in_project.args.is_empty());
        let own = vec!["--mode".to_owned(), "plan".to_owned()];
        let in_copy = launch(true, Some("gemini-3.8-flash-low"), &own);
        assert_eq!(
            in_copy.args,
            [
                "--settings",
                "{\"trustedWorkspaces\":[\"/copies/demo/T-1\"]}",
                "--model",
                "gemini-3.8-flash-low",
                "--mode",
                "plan"
            ]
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
