//! Codex resumes with the original developer instructions. SessionStart can supply the
//! current brief before the first prompt, including one typed directly in the terminal.

use sha2::{Digest as _, Sha256};

use super::toml_string;
use crate::{session_role, Conversation, LaunchFile, MemberLaunch};

/// Codex 0.179.0, hooks/src/engine/discovery.rs (hook_hash) and config/src/fingerprint.rs.
/// The session flag layer has its own synthetic path. Trust is per event, group, handler
/// and normalized declaration. A different command or a new format fails closed. Never
/// bypass hook trust or write to the user's or the project's Codex configuration.
fn add_command(args: &mut Vec<String>, event: &str, label: &str, command: &str) -> String {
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

/// A standing seat receives team news before each prompt. A resumed task also gets its
/// current role, without asking for the team's roster. Even with a native cf4.exe,
/// an unresolved batch shim sends -c through cmd.exe before Codex can read commandWindows.
/// The nested quotes and <session-flags> redirection characters are unsafe there.
/// Known npm shims have already been resolved to codex.exe by this point.
pub(super) fn install(member: &MemberLaunch<'_>, args: &mut Vec<String>) -> Option<LaunchFile> {
    let resumed = matches!(member.conversation, Some(Conversation::TakeUp { .. } | Conversation::TakeUpFile { .. }));
    if member.via_batch_shim || !(member.pre_turn || resumed) {
        return None;
    }
    let path = member.launch_dir.join("role.md");
    let start = if cfg!(windows) {
        let bin = member.cf4.to_str()?;
        let file = path.to_str()?;
        if bin.contains(['"', '%']) || file.contains(['"', '%']) {
            return None;
        }
        format!(r#""{bin}" session-role "{file}""#)
    } else {
        session_role::command(member.cf4, &path)
    };
    let mut trust = add_command(args, "SessionStart", "session_start", &start);
    if member.pre_turn {
        let turn = session_role::turn_command(member.cf4, cfg!(windows))?;
        trust.push(',');
        trust.push_str(&add_command(args, "UserPromptSubmit", "user_prompt_submit", &turn));
    }
    args.extend(["-c".into(), format!("hooks.state={{{trust}}}")]);
    Some(LaunchFile { path, contents: member.role_brief.to_owned() })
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
            assert_eq!(settings.len(), 3);
            assert!(settings[0].contains("'/app/cf4' session-role '/launch/role.md'"));
            assert!(settings[1].contains("'/app/cf4' session-role --turn"));
            // Observed with a scratch HOME, no credentials or model turn. An unrelated Stop
            // hook remained untrusted and a changed SessionStart command was marked modified.
            assert_eq!(
                settings[2],
                concat!(
                    r#"hooks.state={"/<session-flags>/config.toml:session_start:0:0"={trusted_hash="sha256:863c7ec5e3b159c7d2875575dadfb891570a0116c04a657d7a6567c777dd8a56"},"#,
                    r#""/<session-flags>/config.toml:user_prompt_submit:0:0"={trusted_hash="sha256:79c6c3e2bf1997a891a213a10faa801ee7749bc269f965226c7d45528c60e3bf"}}"#
                )
            );
            assert!(!spec.args.iter().any(|a| a.contains("bypass-hook-trust")));
            if matches!(conversation, Conversation::TakeUp { .. }) {
                assert!(spec.args.ends_with(&["resume".into(), "existing".into()]));
            }
            let changed = Codex.launch(&MemberLaunch { launch_dir: "/another".as_ref(), ..member });
            assert!(!changed.args.contains(settings[2]));
        }
    }

    #[test]
    fn resumed_task_gets_its_role_only_and_batch_shims_keep_the_inbox_fallback() {
        let member = MemberLaunch {
            conversation: Some(Conversation::TakeUp { name: "existing" }),
            role_brief: "worker",
            ..crate::tests::member_launch(&[], false)
        };
        let spec = Codex.launch(&member);
        assert!(spec.args.iter().any(|arg| arg.starts_with("hooks.SessionStart=")));
        assert!(!spec.args.iter().any(|arg| arg.starts_with("hooks.UserPromptSubmit=")));
        let shim = Codex.launch(&MemberLaunch { via_batch_shim: true, pre_turn: true, ..member });
        assert!(!shim.args.iter().any(|arg| arg.starts_with("hooks.")));
        assert!(shim.files.is_empty());
    }
}
