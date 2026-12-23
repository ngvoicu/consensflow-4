//! What would wait for an approval in a Claude Code terminal, by whose terminal it is and which
//! version the launch starts.

use std::os::unix::fs::PermissionsExt as _;

use super::*;

/// What the launch of `key`'s terminal wrote for Claude Code: its settings, and its role.
fn launched(rt: &Arc<BoardRuntime>, member: &cf_ledger::Member, key: PaneKey) -> (serde_json::Value, String) {
    rt.start_pane(member, key);
    let dir = {
        let slots = rt.slots();
        let slot = &slots[&key];
        slot.live.as_ref().unwrap_or_else(|| panic!("{:?}", slot.start_error)).launch_dir.clone()
    };
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
    (serde_json::from_str(&read("settings.json")).unwrap(), read("role.md"))
}

/// The version is the installed program's own word, as the production adapter and launcher take it
/// from a script that stands in for Claude Code.
#[tokio::test]
async fn only_a_tasks_terminal_on_a_version_that_can_denies_what_would_prompt() {
    for (says, denies) in [
        ("echo '2.1.319 (Claude Code)'", true),
        ("echo '2.1.318 (Claude Code)'", false),
        ("echo 'no version'", false),
        ("exit 1", false),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let program = bin.join("claude");
        std::fs::write(&program, format!("#!/bin/sh\n[ \"$1\" = --version ] && {{ {says}; exit; }}\nread -r line\n"))
            .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let clock = Arc::new(cf_base::time::ManualClock::at(10_000));
        let rt = make_runtime_with(tmp.path(), clock, cf_harness::all());
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "claude", None);
        let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        let task = routed_task_on(&rt, &p, &worker);
        for (member, key, denies) in [(&worker, task, denies), (&chief, PaneKey::own(chief.id), false)] {
            let (settings, role) = launched(&rt, member, key);
            let at = format!("{says} @{}: {settings}", member.name);
            assert_eq!(settings["permissions"]["denyInsteadOfPrompting"] == true, denies, "{at}");
            assert_eq!(settings["hooks"].get("PermissionRequest").is_none(), denies, "{at}");
            assert_eq!(settings["hooks"]["PreToolUse"][0]["matcher"], "^mcp__cf-board__", "{at}");
            assert_eq!(role.contains("## Denied calls"), denies, "{at}");
        }
        rt.closing();
        rt.panes.kill_all();
    }
}
