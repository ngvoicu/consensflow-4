//! A resumed session reads the plugin where it first started, even after a
//! member rename or a new task taking up the conversation with `--after`.

use std::path::PathBuf;

use serde_json::json;

use crate::hook::{Asked, Syntax};
use crate::{LaunchFile, MemberLaunch};

pub(super) fn plugin(member: &MemberLaunch<'_>) -> (PathBuf, LaunchFile) {
    let kind = if member.pre_turn { "standing" } else { "task" };
    let dir = member.launch_dir.with_file_name(".grok").join(kind);
    // Exec always yields a group: Grok takes the executable and arguments
    // separately on every platform, including paths a shell could not quote.
    let group = |asked| json!([Syntax::Exec.group("", member.cf4, asked)]);
    let mut hooks = json!({
        "SessionStart": group(Asked::Quiet),
        "PostCompact": group(Asked::Quiet),
        "PostToolUse": group(if member.pre_turn { Asked::Turn } else { Asked::MidTurn }),
    });
    if member.pre_turn {
        hooks["Stop"] = group(Asked::Turn);
    }
    let path = dir.join("hooks").join("hooks.json");
    (dir, LaunchFile { path, contents: json!({ "hooks": hooks }).to_string() })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::{tests::member_launch, Conversation, Grok, Harness};

    #[test]
    fn only_standing_terminals_ask_for_rules_at_turn_end() {
        for program in ["/App Folder/cf4", r"C:\Program Files\100%\cf4.exe"] {
            let group = |switch| {
                json!([{"matcher":"","hooks":[{
                    "type":"command","timeout":5,"command":program,"args":["session-role",switch]
                }]}])
            };
            for pre_turn in [false, true] {
                let spec =
                    Grok.launch(&MemberLaunch { cf4: Path::new(program), pre_turn, ..member_launch(&[], false) });
                let mut expected = json!({
                    "SessionStart": group("--quiet"),
                    "PostCompact": group("--quiet"),
                    "PostToolUse": group(if pre_turn { "--turn" } else { "--mid-turn" }),
                });
                if pre_turn {
                    expected["Stop"] = group("--turn");
                }
                let [file] = spec.files.as_slice() else { panic!("expected exactly the hooks file") };
                assert_eq!(
                    serde_json::from_str::<serde_json::Value>(&file.contents).unwrap(),
                    json!({"hooks":expected})
                );
            }
        }
    }

    #[test]
    fn the_plugin_depends_only_on_the_project_and_terminal_kind() {
        let launch = |dir: &str, pre_turn, conversation| {
            let spec = Grok.launch(&MemberLaunch {
                launch_dir: Path::new(dir),
                pre_turn,
                conversation: Some(conversation),
                ..member_launch(&[], false)
            });
            let plugin = spec.args.windows(2).find(|pair| pair[0] == "--plugin-dir").unwrap();
            assert_eq!(spec.files[0].path, Path::new(&plugin[1]).join("hooks/hooks.json"));
            spec.files
        };
        let new = Conversation::New { name: "same" };
        let resume = Conversation::TakeUp { name: "same" };
        let first = launch("/launches/project/w1-T1", false, new);
        assert_eq!(first, launch("/launches/project/renamed-T2", false, resume));
        assert_eq!(first[0].path, Path::new("/launches/project/.grok/task/hooks/hooks.json"));
        assert_ne!(first, launch("/launches/other/w1-T1", false, new));
        let standing = launch("/launches/project/chief", true, new);
        assert_eq!(standing, launch("/launches/project/counsel", true, resume));
        assert_eq!(standing[0].path, Path::new("/launches/project/.grok/standing/hooks/hooks.json"));
    }
}
