//! A resumed session reads the plugin where it first started, even after a
//! member rename or a new task taking up the conversation with `--after`.

use std::path::PathBuf;

use serde_json::json;

use crate::hook::{self, Asked, Syntax};
use crate::{LaunchFile, MemberLaunch};

pub(super) fn plugin(member: &MemberLaunch<'_>) -> (PathBuf, LaunchFile) {
    let kind = if member.pre_turn { "standing" } else { "task" };
    let dir = member.launch_dir.with_file_name(".grok").join(kind);
    // Exec always yields a group: Grok takes the executable and arguments
    // separately on every platform, including paths a shell could not quote.
    let hook = |asked| Syntax::Exec.group("", member.cf4, asked);
    let group = |asked| json!([hook(asked)]);
    // Grok hands its model nothing `UserPromptSubmit` prints: the team's news follows a tool call too.
    let turns: Vec<_> = hook::of_turns(member).iter().map(|&(_, asked)| hook(asked)).collect();
    let hooks = json!({
        "SessionStart": group(Asked::Quiet),
        "PostCompact": group(Asked::Quiet),
        "PreToolUse": [Syntax::Exec.group("Shell", member.cf4, Asked::Guard)],
        "PostToolUse": turns,
        // Grok 2.0.31 writes a turn's last answer to its transcript only where a `Stop` hook runs.
        "Stop": group(if member.pre_turn { Asked::Turn } else { Asked::Quiet }),
    });
    let path = dir.join("hooks").join("hooks.json");
    (dir, LaunchFile { path, contents: json!({ "hooks": hooks }).to_string() })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::{tests::member_launch, Conversation, Grok, Harness};

    #[test]
    fn each_turns_end_runs_a_hook_that_asks_for_rules_in_a_standing_terminal_alone() {
        for program in ["/App Folder/cf4", r"C:\Program Files\100%\cf4.exe"] {
            let hook = |switch| {
                json!({"matcher":"","hooks":[{
                    "type":"command","timeout":5,"command":program,"args":["session-role",switch]
                }]})
            };
            let group = |switch| json!([hook(switch)]);
            for pre_turn in [false, true] {
                let spec =
                    Grok.launch(&MemberLaunch { cf4: Path::new(program), pre_turn, ..member_launch(&[], false) });
                let expected = json!({
                    "SessionStart": group("--quiet"),
                    "PostCompact": group("--quiet"),
                    "PreToolUse": [{"matcher":"Shell","hooks":[{
                        "type":"command","timeout":5,"command":program,"args":["session-role","--guard"]
                    }]}],
                    "PostToolUse": if pre_turn { json!([hook("--turn"), hook("--mid-turn")]) } else { group("--mid-turn") },
                    "Stop": group(if pre_turn { "--turn" } else { "--quiet" }),
                });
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
