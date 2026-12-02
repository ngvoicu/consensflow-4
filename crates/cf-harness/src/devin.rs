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
        flag: "--permission-mode dangerous",
        why: "Devin's own mode that approves every tool, as ConsensFlow 3 starts every team \
              member, so that none waits on a question nobody watches (in its default mode Devin \
              asks before each of the board's own commands). Left out when the team member's own \
              arguments name a mode",
    },
    Flag {
        flag: "--respect-workspace-trust false",
        why: "Devin does not stop to ask whether to trust the project's folder, for this launch; \
              nothing is saved. Left out when the team member's own arguments say either way",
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
        if !crate::any_option(member.args, &["--permission-mode"]) {
            args.extend(["--permission-mode".to_owned(), "dangerous".to_owned()]);
        }
        if !crate::any_option(member.args, &["--respect-workspace-trust"]) {
            args.extend(["--respect-workspace-trust".to_owned(), "false".to_owned()]);
        }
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
    fn the_agent_runs_in_the_pane_and_the_projects_folder_is_trusted_for_this_launch_only() {
        // `--respect-workspace-trust false`: Devin does not ask to trust the folder, for this
        // launch, and saves nothing (the six-harness probes, 2026-11-26).
        let plain = launch(None, &[]);
        assert_eq!(plain.program, "devin");
        assert_eq!(
            plain.args,
            ["--process-model", "in-process", "--permission-mode", "dangerous", "--respect-workspace-trust", "false"]
        );
        // The person's own mode stands, alone.
        let own = vec!["--permission-mode".to_owned(), "smart".to_owned()];
        let with_its_own = launch(Some("swe-2-1"), &own);
        assert_eq!(
            with_its_own.args,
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
        // The person's own word on it stands, alone.
        for theirs in [vec!["--respect-workspace-trust", "true"], vec!["--respect-workspace-trust=false"]] {
            let theirs: Vec<String> = theirs.into_iter().map(str::to_owned).collect();
            let spec = launch(None, &theirs);
            let ours: Vec<String> = ["--process-model", "in-process", "--permission-mode", "dangerous"].map(str::to_owned).to_vec();
            assert_eq!(spec.args, [&ours[..], &theirs[..]].concat());
        }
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
