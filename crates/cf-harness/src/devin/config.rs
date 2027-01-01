//! Devin's config for one launch: a copy of the person's `config.json` with the board's hooks and
//! the tools disabled for this member.
//!
//! Devin takes a hook, or a tool switched off, for one run only from a `--config` that stands in
//! place of the person's. The copy may hold what they sign in with: it is the launch's alone, its
//! owner's to read, never on the command line, and deleted as the terminal ends
//! ([`crate::Harness::settings_copy`]). The person's file is read at each launch and never written:
//! what is changed inside that Devin (`/model`, a theme) is that terminal's alone.

use std::path::{Path, PathBuf};

use cf_proto::HarnessEffectiveIntegration;
use serde_json::{Map, Value};

use crate::capabilities::LaunchCapabilities;
use crate::hook::{self, Asked, Syntax};
use crate::{session_role, Devin, Harness as _, HostEnv, LaunchFile, MemberLaunch, OwnSettings};

/// Devin's own tools for pages, which Browser Use stands in for where it is ConsensFlow's.
const BROWSER_TOOLS: [&str; 3] = ["browser_preview", "close_browser_preview", "browser_tab"];

/// Devin's own tool for the desktop, which Computer Use stands in for where it is ConsensFlow's.
const COMPUTER_TOOLS: [&str; 1] = ["computer"];

/// Only the Chief may ask the person a question in the terminal.
const ASK_TOOLS: [&str; 1] = ["ask_user_question"];

/// The events the board has a hook for in some launch.
const HOOKED: [&str; 4] = ["SessionStart", "UserPromptSubmit", "PostToolUse", "PostCompaction"];

/// Where Devin before 3000.3 kept its MCP servers, in `config.json` itself.
const SERVERS: [&str; 2] = ["mcpServers", "mcp_servers"];

/// The folder each tool's config folder is in, as Devin finds its own and those it imports from:
/// `%APPDATA%` on Windows, `~/.config` elsewhere (docs.devin.ai/cli/reference/configuration).
pub(crate) fn config_root(env: &HostEnv<'_>) -> PathBuf {
    if env.windows {
        env.path("APPDATA").unwrap_or_else(|| env.profile_or_home().join("AppData").join("Roaming"))
    } else {
        env.config_home()
    }
}

/// The person's own config, which a launch carries a copy of.
pub(crate) fn persons(env: &HostEnv<'_>) -> PathBuf {
    config_root(env).join("devin").join("config.json")
}

pub(super) fn copy_in(launch_dir: &Path) -> PathBuf {
    launch_dir.join("devin-config.json")
}

/// What a launch on a config of its own writes and passes.
pub(super) struct Own {
    /// The config first, then the role its hook prints where no host answers.
    pub files: Vec<LaunchFile>,
    /// Whether its hooks tell each session of the terminal the member's role.
    pub briefed: bool,
}

/// Devin's own tools switched off for this launch.
pub(super) fn tools_off(caps: &LaunchCapabilities, board_only_ask: bool) -> Vec<&'static str> {
    let mut off = Vec::new();
    if caps.browser_effective == HarnessEffectiveIntegration::ConsensFlow {
        off.extend(BROWSER_TOOLS);
    }
    if caps.computer_effective == HarnessEffectiveIntegration::ConsensFlow {
        off.extend(COMPUTER_TOOLS);
    }
    if board_only_ask {
        off.extend(ASK_TOOLS);
    }
    off
}

/// The launch's config; none where it would add nothing, or where the person's cannot be carried
/// ([`can_be_carried`]).
///
/// Devin runs a hook through bash or PowerShell and never through `cmd.exe`: on `windows` each names
/// PowerShell. No hook is added for a role too long for one, nor there for a path of more than one
/// line.
pub(super) fn of_launch(member: &MemberLaunch<'_>, windows: bool, tools_off: &[&str]) -> Option<Own> {
    let syntax = if windows { Syntax::PowerShell } else { Syntax::Posix };
    let role = LaunchFile::role(member.launch_dir, member.role_brief);
    let role_fits = session_role::start_tells_the_role(member, Devin.hook_answer_most());
    let start = role_fits.then(|| syntax.group("", member.cf4, Asked::Role(&role.path))).flatten();
    let briefed = start.is_some();
    let turns =
        hook::of_turns(member).iter().filter_map(|&(event, asked)| Some((event, syntax.group("", member.cf4, asked)?)));
    // Devin runs no `SessionStart` as it compacts, and gives the model nothing this one prints: the
    // board is told, for the hook of its turns to have it read its role again.
    let compacted = syntax.group("", member.cf4, Asked::Quiet);
    let groups: Vec<_> = start
        .map(|group| ("SessionStart", group))
        .into_iter()
        .chain(turns)
        .chain(compacted.map(|group| ("PostCompaction", group)))
        .collect();
    if groups.is_empty() && tools_off.is_empty() {
        return None;
    }
    let config = carried(member.own_settings, groups, tools_off)?;
    let mut files = vec![LaunchFile { path: copy_in(member.launch_dir), contents: Value::Object(config).to_string() }];
    if briefed {
        files.push(role);
    }
    Some(Own { files, briefed })
}

/// The person's config with the board's hook `groups` after their own and `tools_off` switched off.
/// None where that cannot be done without losing what is theirs: it is not read as Devin reads it, or
/// still holds MCP servers, which Devin moves to its `mcp_config.json` only as it starts on the
/// person's own config.
fn carried(own: OwnSettings<'_>, groups: Vec<(&'static str, Value)>, tools_off: &[&str]) -> Option<Map<String, Value>> {
    let mut config = session_role::own_object(own, true)?;
    for key in SERVERS {
        match config.remove(key) {
            None | Some(Value::Null) => {}
            Some(Value::Object(servers)) if servers.is_empty() => {}
            Some(_) => return None,
        }
    }
    if !groups.is_empty() {
        let hooks = session_role::with_groups(config.remove("hooks"), groups, false)?;
        config.insert("hooks".to_owned(), hooks.into());
    }
    if !tools_off.is_empty() {
        switch_off(&mut config, tools_off)?;
    }
    Some(config)
}

/// Whether a launch can carry the person's config `own`, whatever it adds to it. Where it cannot,
/// Devin starts on the person's own with all its tools on, so neither the board's browser nor its
/// desktop is for that launch.
pub(crate) fn can_be_carried(own: OwnSettings<'_>) -> bool {
    carried(own, HOOKED.map(|event| (event, Value::Null)).into(), &BROWSER_TOOLS).is_some()
}

/// Adds `tools` to those the person has switched off themselves.
fn switch_off(config: &mut Map<String, Value>, tools: &[&str]) -> Option<()> {
    let mut off = match config.remove("disabled_tools") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(off)) => off,
        Some(_) => return None,
    };
    for tool in tools {
        if !off.iter().any(|named| named == tool) {
            off.push((*tool).into());
        }
    }
    config.insert("disabled_tools".to_owned(), off.into());
    Some(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn member<'a>(own_settings: OwnSettings<'a>, role_brief: &'a str, pre_turn: bool) -> MemberLaunch<'a> {
        MemberLaunch {
            conversation: None,
            model: None,
            effort: None,
            args: &[],
            cwd: Path::new("/copies/demo"),
            launch_dir: Path::new("/launch/chief"),
            cf4: Path::new("/a b/cf4"),
            agent_env: &[],
            mcp: None,
            role_brief,
            board_only_ask: false,
            own_settings,
            global_settings: OwnSettings::None,
            via_batch_shim: false,
            pre_turn,
            native_memory_enabled: false,
            role_boot: None,
            waiting: None,
        }
    }

    fn config(own: &Own) -> Value {
        assert_eq!(own.files[0].path, Path::new("/launch/chief/devin-config.json"));
        serde_json::from_str(&own.files[0].contents).unwrap()
    }

    fn hook(words: &str) -> Value {
        json!({ "matcher": "", "hooks": [
            { "type": "command", "command": format!("'/a b/cf4' session-role {words}"), "timeout": 5 }
        ]})
    }

    fn start_hook() -> Value {
        hook(&format!("'{}'", Path::new("/launch/chief").join("role.md").display()))
    }

    #[test]
    fn it_is_the_persons_config_with_the_boards_hooks_after_theirs_and_its_tools_off() {
        let theirs = r#"{
            // mine
            "theme_mode": "dark",
            "mcpServers": {},
            "disabled_tools": ["webfetch", "browser_preview"],
            "hooks": {"SessionStart": [{"matcher": "", "hooks": [{"type": "command", "command": "his"}]}]},
        }"#;
        let own =
            of_launch(&member(OwnSettings::Read(theirs), "You are the Chief.", true), false, &BROWSER_TOOLS).unwrap();
        assert!(own.briefed);
        assert_eq!(
            config(&own),
            json!({
                "theme_mode": "dark",
                "disabled_tools": ["webfetch", "browser_preview", "close_browser_preview", "browser_tab"],
                "hooks": {
                    "SessionStart": [{ "matcher": "", "hooks": [{ "type": "command", "command": "his" }] }, start_hook()],
                    "UserPromptSubmit": [hook("--turn")],
                    "PostToolUse": [hook("--mid-turn")],
                    "PostCompaction": [hook("--quiet")],
                },
            })
        );
        assert_eq!(own.files[1].path, Path::new("/launch/chief/role.md"));
        assert_eq!(own.files[1].contents, "You are the Chief.");
    }

    #[test]
    fn with_no_config_of_the_persons_it_holds_the_boards_alone() {
        let own = of_launch(&member(OwnSettings::None, "You are a worker.", false), false, &[]).unwrap();
        assert!(own.briefed);
        assert_eq!(
            config(&own),
            json!({ "hooks": {
                "SessionStart": [start_hook()],
                "PostToolUse": [hook("--mid-turn")],
                "PostCompaction": [hook("--quiet")],
            }})
        );
    }

    #[test]
    fn a_config_that_cannot_be_carried_as_devin_reads_it_is_not_replaced() {
        for theirs in [OwnSettings::None, OwnSettings::Read(r#"{"mcpServers": {}, "theme_mode": "dark"}"#)] {
            assert!(can_be_carried(theirs), "{theirs:?}");
        }
        for theirs in [
            OwnSettings::Unread,
            OwnSettings::Read("not json"),
            OwnSettings::Read("[1]"),
            OwnSettings::Read(r#"{"hooks": "none"}"#),
            OwnSettings::Read(r#"{"hooks": {"SessionStart": {}, "PostToolUse": {}}}"#),
            OwnSettings::Read(r#"{"disabled_tools": "webfetch"}"#),
            // Servers Devin has yet to move to its `mcp_config.json`.
            OwnSettings::Read(r#"{"mcpServers": {"docs": {"command": "docs-mcp"}}}"#),
            OwnSettings::Read(r#"{"mcp_servers": {"docs": {"command": "docs-mcp"}}}"#),
        ] {
            assert!(
                of_launch(&member(theirs, "You are the Chief.", true), false, &COMPUTER_TOOLS).is_none(),
                "{theirs:?}"
            );
            assert!(!can_be_carried(theirs), "{theirs:?}");
            let warned = Devin.launch_warning(&member(theirs, "You are the Chief.", true)).unwrap();
            assert!(warned.contains("without ConsensFlow's hooks") && warned.contains("config.json"), "{warned}");
        }
        assert_eq!(Devin.launch_warning(&member(OwnSettings::None, "You are the Chief.", true)), None);
    }

    #[test]
    fn a_role_no_hook_can_tell_leaves_the_tools_off_and_the_launch_not_briefed() {
        let long = "x".repeat(session_role::ANSWER_MOST);
        let theirs = OwnSettings::Read(r#"{"theme_mode": "dark"}"#);
        // Past what a hook may print: the hooks of its turns stay.
        let own = of_launch(&member(theirs, &long, true), false, &COMPUTER_TOOLS).unwrap();
        assert!(!own.briefed && own.files.len() == 1);
        assert_eq!(config(&own)["disabled_tools"], json!(COMPUTER_TOOLS));
        assert_eq!(
            config(&own)["hooks"],
            json!({
                "UserPromptSubmit": [hook("--turn")],
                "PostToolUse": [hook("--mid-turn")],
                "PostCompaction": [hook("--quiet")],
            })
        );
        // A path of two lines, on Windows: no hook at all, and no copy where it would add nothing.
        let mut odd = member(theirs, "You are a worker.", false);
        odd.cf4 = Path::new("C:\\two\nlines\\cf4.exe");
        let own = of_launch(&odd, true, &COMPUTER_TOOLS).unwrap();
        assert!(!own.briefed && own.files.len() == 1);
        assert_eq!(config(&own), json!({ "theme_mode": "dark", "disabled_tools": COMPUTER_TOOLS }));
        assert!(of_launch(&odd, true, &[]).is_none());
    }

    /// A conversation taken up is told first that the role replaces an older one, which takes its room.
    #[test]
    fn a_launch_is_briefed_up_to_the_last_byte_its_start_hook_can_give() {
        use crate::Conversation::{New, TakeUp, TakeUpFile};
        let name = "quiet-heron";
        for conversation in [New { name }, TakeUp { name }, TakeUpFile { name, path: "/kept/session.json" }] {
            let most = session_role::longest_role(conversation);
            for (length, briefed) in [(most, true), (most + 1, false)] {
                let role = "x".repeat(length);
                let launch =
                    MemberLaunch { conversation: Some(conversation), ..member(OwnSettings::None, &role, true) };
                let own = of_launch(&launch, false, &[]).unwrap();
                let told = (own.briefed, own.files.len() == 2, config(&own)["hooks"].get("SessionStart").is_some());
                assert_eq!(told, (briefed, briefed, briefed), "{conversation:?}, {length} bytes");
            }
        }
    }

    /// Devin has no `cmd.exe` to run a hook through, and bash would expand a `$` in double quotes.
    #[test]
    fn on_windows_its_hooks_name_powershell_and_hold_each_path_as_a_literal() {
        let mut chief = member(OwnSettings::None, "You are the Chief.", true);
        chief.cf4 = Path::new("C:\\Users\\O'Neil \u{2019}$HOME`%PATH%\\cf4.exe");
        chief.launch_dir = Path::new(r"C:\launch");
        let own = of_launch(&chief, true, &[]).unwrap();
        assert!(own.briefed);
        let config: Value = serde_json::from_str(&own.files[0].contents).unwrap();
        let hook = |words: &str| {
            json!([{ "matcher": "", "hooks": [{
                "type": "command",
                "shell": "powershell",
                "command": format!("& 'C:\\Users\\O''Neil \u{2019}\u{2019}$HOME`%PATH%\\cf4.exe' session-role {words}"),
                "timeout": 5,
            }]}])
        };
        let role = format!("'{}'", chief.launch_dir.join("role.md").display());
        assert_eq!(
            config["hooks"],
            json!({
                "SessionStart": hook(&role),
                "UserPromptSubmit": hook("--turn"),
                "PostToolUse": hook("--mid-turn"),
                "PostCompaction": hook("--quiet"),
            })
        );
    }

    #[test]
    fn devins_config_is_in_the_roaming_folder_on_windows_and_the_config_home_elsewhere() {
        let home = Path::new("/home/me");
        let roaming = |name: &str| (name == "APPDATA").then(|| PathBuf::from("/roaming"));
        assert_eq!(config_root(&HostEnv::empty(home).with_windows(false)), Path::new("/home/me/.config"));
        assert_eq!(config_root(&HostEnv::new(home, &roaming).with_windows(true)), Path::new("/roaming"));
        assert_eq!(config_root(&HostEnv::empty(home).with_windows(true)), Path::new("/home/me/AppData/Roaming"));
    }
}
