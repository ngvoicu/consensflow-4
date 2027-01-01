//! The board's hooks in a Codex launch, each trusted by its own hash. Codex resumes with the
//! original developer instructions: SessionStart can supply the current brief before the first
//! prompt, including one typed directly in the terminal.

use sha2::{Digest as _, Sha256};

use super::toml_string;
use crate::hook::{self, Asked, Syntax};
use crate::{Conversation, LaunchFile, MemberLaunch};

/// Codex 0.179.0, hooks/src/engine/discovery.rs (hook_hash) and config/src/fingerprint.rs.
/// The session flag layer has its own synthetic path. Trust is per event, group, handler
/// and normalized declaration. A different command or a new format fails closed. Never
/// bypass hook trust or write to the user's or the project's Codex configuration.
fn add_command(args: &mut Vec<String>, event: &str, command: &str) -> String {
    let label = match event {
        "SessionStart" => "session_start",
        "UserPromptSubmit" => "user_prompt_submit",
        _ => "post_tool_use",
    };
    let source = if cfg!(windows) { r"C:\<session-flags>\config.toml" } else { "/<session-flags>/config.toml" };
    let key = toml_string(&format!("{source}:{label}:0:0"));
    // Codex includes the default synchronous mode and omits unset fields, then sorts JSON keys.
    let mut identity = serde_json::json!({
        "event_name": label,
        "hooks": [{"type":"command", "command":command, "timeout":10, "async":false, "additionalContextLimit":0}]
    });
    identity.sort_all_objects();
    let hash = Sha256::digest(identity.to_string().as_bytes());
    let command = toml_string(command);
    args.extend([
        "-c".into(),
        format!(
            r#"hooks.{event}=[{{hooks=[{{type="command",command={command},timeout=10,additionalContextLimit=0}}]}}]"#
        ),
    ]);
    format!(r#"{key}={{trusted_hash="sha256:{hash:x}"}}"#)
}

/// Every launch has the hooks of its turns ([`hook::of_turns`]), and one that names the conversation
/// each prompt goes into, which proves it (`CID-06`). A standing seat and a resumed task
/// also get their current role as the session starts, from the file given back. Even with a native cf4.exe,
/// an unresolved batch shim sends -c through cmd.exe before Codex can read commandWindows.
/// The nested quotes and <session-flags> redirection characters are unsafe there.
/// Known npm shims have already been resolved to codex.exe by this point.
pub(super) fn install(member: &MemberLaunch<'_>, args: &mut Vec<String>) -> Option<LaunchFile> {
    if member.via_batch_shim {
        return None;
    }
    let syntax = if cfg!(windows) { Syntax::PowerShell } else { Syntax::Posix };
    let resumed = matches!(member.conversation, Some(Conversation::TakeUp { .. } | Conversation::TakeUpFile { .. }));
    let role = LaunchFile::role(member.launch_dir, member.role_brief);
    let start = (member.pre_turn || resumed)
        .then(|| syntax.command(member.cf4, Asked::Role(&role.path)))
        .flatten()
        .map(|command| ("SessionStart", command));
    let tells_role = start.is_some();
    // A standing seat's own hook of a prompt names the conversation as it asks for the team's news.
    let names_it = (!member.pre_turn).then_some(("UserPromptSubmit", Asked::Quiet));
    let turns = names_it
        .iter()
        .chain(hook::of_turns(member))
        .filter_map(|&(event, asked)| Some((event, syntax.command(member.cf4, asked)?)));
    let trust: Vec<_> =
        start.into_iter().chain(turns).map(|(event, command)| add_command(args, event, &command)).collect();
    if !trust.is_empty() {
        args.extend(["-c".into(), format!("hooks.state={{{}}}", trust.join(","))]);
    }
    tells_role.then_some(role)
}

#[cfg(test)]
mod tests {
    use crate::{Codex, Conversation, Harness, MemberLaunch};

    #[cfg(unix)]
    #[test]
    fn exact_session_flag_grants_match_codex_0_179_hooks_list() {
        for conversation in [Conversation::New { name: "fresh" }, Conversation::TakeUp { name: "existing" }] {
            let member = MemberLaunch {
                conversation: Some(conversation),
                cf4: "/app/cf4".as_ref(),
                launch_dir: "/launch".as_ref(),
                pre_turn: true,
                role_brief: "Current role and rules",
                ..crate::tests::member_launch(&[], false)
            };
            let spec = Codex.launch(&member);
            assert_eq!(
                spec.files,
                [crate::LaunchFile { path: "/launch/role.md".into(), contents: member.role_brief.into() }]
            );
            let settings: Vec<_> = spec.args.iter().filter(|a| a.starts_with("hooks.")).collect();
            assert_eq!(settings.len(), 4);
            assert!(settings[0].contains("'/app/cf4' session-role '/launch/role.md'"));
            assert!(settings[1].contains("'/app/cf4' session-role --turn"));
            assert!(settings[2].contains("'/app/cf4' session-role --mid-turn"));
            assert_eq!(Codex.launch_warning(&member), None);
            // Observed with a scratch HOME, no credentials or model turn. An unrelated Stop
            // hook remained untrusted and a changed SessionStart command was marked modified.
            assert_eq!(
                settings[3],
                concat!(
                    r#"hooks.state={"/<session-flags>/config.toml:session_start:0:0"={trusted_hash="sha256:863c7ec5e3b159c7d2875575dadfb891570a0116c04a657d7a6567c777dd8a56"},"#,
                    r#""/<session-flags>/config.toml:user_prompt_submit:0:0"={trusted_hash="sha256:79c6c3e2bf1997a891a213a10faa801ee7749bc269f965226c7d45528c60e3bf"},"#,
                    r#""/<session-flags>/config.toml:post_tool_use:0:0"={trusted_hash="sha256:8ddac95d17dc70e03b54a79b516d8f7b7eb8d6ec65df8c05b82fbc5bd0710062"}}"#
                )
            );
            assert!(!spec.args.iter().any(|a| a.contains("bypass-hook-trust")));
            let taking_tasks = Codex.launch(&MemberLaunch { pre_turn: false, ..member });
            assert!(taking_tasks.args.iter().any(|a| a.contains("'/app/cf4' session-role --mid-turn")));
            assert!(taking_tasks.args.iter().any(|a| a.contains("'/app/cf4' session-role --quiet")));
            // The quiet hook's as Codex 0.180.0 lists it, trusted.
            assert!(taking_tasks.args.iter().any(|a| a.starts_with("hooks.state=")
                && a.ends_with(concat!(
                    r#""/<session-flags>/config.toml:user_prompt_submit:0:0"={trusted_hash="#,
                    r#""sha256:87806882c6189bed04491607b77faa14fd8a0180530f304f0de2e2655fd03a6c"},"#,
                    r#""/<session-flags>/config.toml:post_tool_use:0:0"={trusted_hash="#,
                    r#""sha256:8ddac95d17dc70e03b54a79b516d8f7b7eb8d6ec65df8c05b82fbc5bd0710062"}}"#
                ))));
            if matches!(conversation, Conversation::TakeUp { .. }) {
                assert!(spec.args.ends_with(&["resume".into(), "existing".into()]));
            }
            let changed = Codex.launch(&MemberLaunch { launch_dir: "/another".as_ref(), ..member });
            assert!(!changed.args.contains(settings[3]));
        }
    }

    #[test]
    fn a_task_hears_of_messages_and_has_its_role_again_when_resumed_and_a_batch_shim_has_no_hook() {
        let member = MemberLaunch { role_brief: "worker", ..crate::tests::member_launch(&[], false) };
        let events = |member: &MemberLaunch<'_>| {
            let args = Codex.launch(member).args;
            let events = args.iter().filter_map(|arg| arg.strip_prefix("hooks.")?.split_once('='));
            events.map(|(event, _)| event.to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(events(&member), ["UserPromptSubmit", "PostToolUse", "state"]);
        assert!(Codex.launch(&member).files.is_empty());
        let member = MemberLaunch { conversation: Some(Conversation::TakeUp { name: "existing" }), ..member };
        assert_eq!(events(&member), ["SessionStart", "UserPromptSubmit", "PostToolUse", "state"]);
        let standing = MemberLaunch { pre_turn: true, ..member };
        assert_eq!(events(&standing), ["SessionStart", "UserPromptSubmit", "PostToolUse", "state"]);
        let through_a_shim = MemberLaunch { via_batch_shim: true, pre_turn: true, ..member };
        assert!(Codex.launch_warning(&through_a_shim).unwrap().contains("batch file"));
        let shim = Codex.launch(&through_a_shim);
        assert!(!shim.args.iter().any(|arg| arg.starts_with("hooks.")));
        assert!(shim.files.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_hooks_use_powershell_syntax_for_codex_0_179() {
        let member = MemberLaunch {
            conversation: Some(Conversation::New { name: "fresh" }),
            cf4: r"C:\Program Files\ConsensFlow 4\cf4.exe".as_ref(),
            launch_dir: r"C:\launch\O'Neil".as_ref(),
            pre_turn: true,
            role_brief: "Current role",
            ..crate::tests::member_launch(&[], false)
        };
        let spec = Codex.launch(&member);
        let settings: Vec<_> = spec.args.iter().filter(|a| a.starts_with("hooks.")).collect();
        assert_eq!(settings.len(), 4);
        assert!(
            settings[0]
                .contains(r"& 'C:\\Program Files\\ConsensFlow 4\\cf4.exe' session-role 'C:\\launch\\O''Neil\\role.md'"),
            "{}",
            settings[0]
        );
        assert!(
            settings[1].contains(r"& 'C:\\Program Files\\ConsensFlow 4\\cf4.exe' session-role --turn"),
            "{}",
            settings[1]
        );
        assert!(
            settings[2].contains(r"& 'C:\\Program Files\\ConsensFlow 4\\cf4.exe' session-role --mid-turn"),
            "{}",
            settings[2]
        );
        for event in ["session_start", "user_prompt_submit", "post_tool_use"] {
            let key = format!(r"C:\\<session-flags>\\config.toml:{event}:0:0");
            assert!(settings[3].contains(&key), "{}", settings[3]);
        }
        // One that takes tasks, in a new conversation: its role is in its launch.
        let taking_tasks = Codex.launch(&MemberLaunch { pre_turn: false, ..member });
        let settings: Vec<_> = taking_tasks.args.iter().filter(|a| a.starts_with("hooks.")).collect();
        assert_eq!(settings.len(), 3);
        for (setting, event, asked) in
            [(settings[0], "UserPromptSubmit", "--quiet"), (settings[1], "PostToolUse", "--mid-turn")]
        {
            let command = format!(r"& 'C:\\Program Files\\ConsensFlow 4\\cf4.exe' session-role {asked}");
            assert!(setting.starts_with(&format!("hooks.{event}=")) && setting.contains(&command), "{setting}");
        }
        for event in ["user_prompt_submit", "post_tool_use"] {
            let key = format!(r"C:\\<session-flags>\\config.toml:{event}:0:0");
            assert!(settings[2].contains(&key), "{}", settings[2]);
        }
    }
}
