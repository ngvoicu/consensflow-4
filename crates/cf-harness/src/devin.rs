//! Devin.
//!
//! Devin reports its status itself and hands its own environment to the commands the agent
//! runs. It has no door of its own, so the board's one line is typed. It has no flag that
//! adds to its instructions or adds an MCP server for one launch: the agent reads the member's
//! role text with its first inbox, and reaches the board by the `cf4` command.

use crate::{DeliveryDoor, Flag, Harness, LaunchSpec, MemberLaunch, StatusSource};

const FLAGS: &[Flag] = &[
    Flag {
        flag: "--process-model in-process",
        why: "the agent runs inside this pane and not in Devin's shared background daemon, so \
              closing the pane ends it and the team member's pass reaches its commands",
    },
    Flag {
        flag: "--model <model>",
        why: "only when the team member names a model",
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

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let mut args = vec!["--process-model".to_owned(), "in-process".to_owned()];
        if let Some(model) = member.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        args.extend(member.args.iter().cloned());

        LaunchSpec {
            conversation: crate::Named::NotKept,
            program: "devin".to_owned(),
            args,
            env: member.agent_env.to_vec(),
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
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        Devin.launch(&MemberLaunch {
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
    fn the_agent_runs_in_the_pane_and_no_folder_is_trusted_for_the_person() {
        let plain = launch(None, &[]);
        assert_eq!(plain.program, "devin");
        assert_eq!(plain.args, ["--process-model", "in-process"]);
        let own = vec!["--permission-mode".to_owned(), "smart".to_owned()];
        let with_its_own = launch(Some("swe-2-1"), &own);
        assert_eq!(
            with_its_own.args,
            [
                "--process-model",
                "in-process",
                "--model",
                "swe-2-1",
                "--permission-mode",
                "smart"
            ]
        );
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
