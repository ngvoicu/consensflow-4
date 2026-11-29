//! Devin.
//!
//! Devin reports its status itself and hands its own environment to the commands the agent
//! runs. It has no door of its own, so the board's one line is typed. It has no flag that
//! adds to its instructions or adds an MCP server for one launch: the agent reads the seat's
//! role text with its first inbox, and reaches the board by the `cf4` command.

use crate::{DeliveryDoor, Flag, Harness, LaunchSpec, SeatLaunch, StatusSource};

const FLAGS: &[Flag] = &[
    Flag {
        flag: "--process-model in-process",
        why: "the agent runs inside this pane and not in Devin's shared background daemon, so \
              closing the pane ends it and the seat's pass reaches its commands",
    },
    Flag {
        flag: "--respect-workspace-trust false",
        why: "only in a copy ConsensFlow made of the project: the copy is not asked about; \
              nothing is saved",
    },
    Flag {
        flag: "--model <model>",
        why: "only when the seat names a model",
    },
];

pub struct Devin;

impl Harness for Devin {
    fn id(&self) -> &'static str {
        "devin"
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    fn launch(&self, seat: &SeatLaunch<'_>) -> LaunchSpec {
        let mut args = vec!["--process-model".to_owned(), "in-process".to_owned()];
        if seat.in_copy {
            args.push("--respect-workspace-trust".to_owned());
            args.push("false".to_owned());
        }
        if let Some(model) = seat.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        args.extend(seat.args.iter().cloned());

        LaunchSpec {
            conversation: crate::Named::NotKept,
            program: "devin".to_owned(),
            args,
            env: seat.agent_env.to_vec(),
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
        let agent_env = vec![("CF4_SEAT".to_owned(), "pass".to_owned())];
        Devin.launch(&SeatLaunch {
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
    fn the_agent_runs_in_the_pane_and_only_a_copy_is_not_asked_about() {
        let in_project = launch(false, None, &[]);
        assert_eq!(in_project.program, "devin");
        assert_eq!(in_project.args, ["--process-model", "in-process"]);
        let own = vec!["--permission-mode".to_owned(), "smart".to_owned()];
        let in_copy = launch(true, Some("swe-2-1"), &own);
        assert_eq!(
            in_copy.args,
            [
                "--process-model",
                "in-process",
                "--respect-workspace-trust",
                "false",
                "--model",
                "swe-2-1",
                "--permission-mode",
                "smart"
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
