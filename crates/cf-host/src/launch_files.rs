//! What a launch reads of the person's and writes of its own: the person's own settings that a
//! harness carries along ([`cf_harness::Harness::own_settings`]), and the launch's folder and
//! files, which are its owner's alone, as a copy of those settings may be among them.

use std::io::Read as _;
use std::path::Path;

/// The most of the person's settings file read: past it, the launch carries none of it.
pub(crate) const OWN_SETTINGS_MOST: u64 = 1 << 20;

/// The person's own settings as read at a launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OwnRead {
    /// No file is named, or none is there.
    None,
    Read(String),
    /// It is there and could not be read whole as text.
    Unread,
}

impl OwnRead {
    pub(crate) fn of(file: Option<&Path>) -> Self {
        let Some(file) = file else {
            return Self::None;
        };
        let opened = match std::fs::File::open(file) {
            Ok(opened) => opened,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::None,
            Err(_) => return Self::Unread,
        };
        let mut bytes = Vec::new();
        match opened.take(OWN_SETTINGS_MOST + 1).read_to_end(&mut bytes) {
            Ok(read) if read as u64 <= OWN_SETTINGS_MOST => {}
            _ => return Self::Unread,
        }
        String::from_utf8(bytes).map_or(Self::Unread, Self::Read)
    }

    pub(crate) fn as_own(&self) -> cf_harness::OwnSettings<'_> {
        match self {
            Self::None => cf_harness::OwnSettings::None,
            Self::Read(text) => cf_harness::OwnSettings::Read(text),
            Self::Unread => cf_harness::OwnSettings::Unread,
        }
    }
}

/// A launch's folder, made afresh, and a folder of it for a file, each its owner's alone.
pub(crate) fn make_folder(folder: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)?;
    // A folder that was there already keeps its mode: the launch's is made private all the same.
    #[cfg(unix)]
    std::fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// A launch's file, its owner's alone.
pub(crate) fn write_file(path: &Path, contents: &str) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        make_folder(folder)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    // A file that was there already keeps its mode: it is made private all the same.
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    std::io::Write::write_all(&mut file, contents.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_persons_settings_are_read_whole_as_text_or_not_at_all() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("settings.json");
        assert_eq!(OwnRead::of(None), OwnRead::None);
        assert_eq!(OwnRead::of(Some(&file)), OwnRead::None);
        std::fs::write(&file, r#"{"hooks":{}}"#).unwrap();
        assert_eq!(OwnRead::of(Some(&file)), OwnRead::Read(r#"{"hooks":{}}"#.to_owned()));
        assert_eq!(OwnRead::of(Some(&file)).as_own(), cf_harness::OwnSettings::Read(r#"{"hooks":{}}"#));
        // Not text, past what is read, or a folder: none of it is carried.
        std::fs::write(&file, [0x7b, 0xff, 0x7d]).unwrap();
        assert_eq!(OwnRead::of(Some(&file)), OwnRead::Unread);
        std::fs::write(&file, " ".repeat(OWN_SETTINGS_MOST as usize + 1)).unwrap();
        assert_eq!(OwnRead::of(Some(&file)), OwnRead::Unread);
        assert_eq!(OwnRead::of(Some(tmp.path())), OwnRead::Unread);
        assert_eq!(OwnRead::Unread.as_own(), cf_harness::OwnSettings::Unread);
    }

    /// The most of the role's rule agy reads whole: past 24,000 bytes its body is cut at a line
    /// (agy 1.5.29, `[GR-01]`). The role's rule is written as it is, unescaped.
    const AGY_RULE_MOST: usize = 24_000;

    /// A block of global rules as full as the board keeps one: `pattern` again and again, to
    /// exactly `GLOBAL_RULES_BLOCK_MAX_BYTES`, ending in no space, so nothing of it is trimmed.
    fn full_block(pattern: &str) -> String {
        let most = cf_proto::GLOBAL_RULES_BLOCK_MAX_BYTES;
        let mut block = String::new();
        for c in pattern.chars().cycle() {
            if block.len() + c.len_utf8() >= most {
                break;
            }
            block.push(c);
        }
        while block.len() < most {
            block.push('.');
        }
        assert_eq!(cf_proto::check_rules_block(&block).as_deref(), Ok(block.as_str()));
        block
    }

    /// Rules as a person writes them, in several scripts and with a quote or two; and rules of
    /// nothing but what TOML and JSON escape, which take twice their size there.
    fn rules_kinds() -> [(&'static str, String); 2] {
        [
            (
                "prose",
                full_block(
                    "Prefer small, reviewed changes — keep the café’s naïve résumé “as is”, say \"why\", 日本語 too.\n",
                ),
            ),
            ("escapes", full_block("\"\\\n")),
        ]
    }

    /// Every role's brief at its longest, in both channels: every role held on the team, and
    /// `rules` filling both global-rules blocks.
    fn worst_briefs(rules: &str) -> Vec<(cf_proto::MemberRole, cf_engine::text::Channel, String)> {
        use cf_engine::text::{self, Channel};
        use cf_proto::MemberRole;
        let mut briefs = Vec::new();
        for role in MemberRole::ALL {
            for channel in [Channel::Cli, Channel::Mcp] {
                let brief = text::role_brief(role.word(), role, &MemberRole::ALL, channel);
                briefs.push((role, channel, text::with_global_rules(brief, role, rules, rules)));
            }
        }
        briefs
    }

    /// The board's own server and pane settings, as a launch on a Mac has them.
    fn board_server() -> (cf_harness::McpServer, Vec<(String, String)>) {
        let socket = "/Users/example-user/Library/Application Support/ConsensFlow4/host.sock";
        let pass = "rg-6f1c2a8e-3b4d-4e5f-9a0b-1c2d3e4f5a6b";
        let cf4 = "/Applications/ConsensFlow4.app/Contents/MacOS/cf4";
        let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        let server = cf_harness::McpServer {
            name: "cf-board".to_owned(),
            command: cf4.to_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![
                pair("CF4_SOCKET", socket),
                pair("CF4_MEMBER", pass),
                pair("CF4_ROLE", "architect"),
                pair("CF4_CHANNEL", "mcp"),
            ],
        };
        let env = vec![
            pair("CF4_SOCKET", socket),
            pair("CF4_MEMBER", pass),
            pair("CF4_ROLE", "architect"),
            pair("CF4_CHANNEL", "mcp"),
            pair("CF4_TASK", "12345"),
            pair("PATH", "/Applications/ConsensFlow4.app/Contents/MacOS:/opt/homebrew/bin:/usr/bin:/bin"),
        ];
        (server, env)
    }

    fn member_launch<'a>(
        role: cf_proto::MemberRole,
        brief: &'a str,
        server: &'a cf_harness::McpServer,
        env: &'a [(String, String)],
    ) -> cf_harness::MemberLaunch<'a> {
        cf_harness::MemberLaunch {
            model: Some("gpt-5.4"),
            effort: Some("high"),
            args: &[],
            cwd: Path::new("/Users/example-user/Projects/a-project-with-a-rather-long-name"),
            launch_dir: Path::new("/Users/example-user/.consensflow4/launches/a-project/architect-T-12345"),
            cf4: Path::new("/Applications/ConsensFlow4.app/Contents/MacOS/cf4"),
            agent_env: env,
            mcp: Some(server),
            role_brief: brief,
            board_only_ask: role.asks_on_board_only(),
            own_settings: cf_harness::OwnSettings::None,
            global_settings: cf_harness::OwnSettings::None,
            conversation: Some(cf_harness::Conversation::New { name: "0b9e6c1e-7d2f-4a8b-9c3d-5e6f7a8b9c0d" }),
            via_batch_shim: false,
            pre_turn: false,
        }
    }

    #[test]
    fn every_roles_text_fits_what_a_session_start_hook_may_print() {
        // Muse Code refuses a hook's output past 16,384 bytes. Every role at its longest, in both
        // channels, with both blocks of the user's global rules full (`GR-06`): rules a person
        // writes fit. Rules of only quotes, backslashes and line ends, which JSON doubles, may
        // not: a launch then gives the role with the first inbox (no role hook), and the live
        // hook points to where to read it. Never an answer Muse Code refuses.
        use cf_harness::session_role::{answer, answer_to, ANSWER_MOST};
        use cf_harness::Harness as _;
        let (server, env) = board_server();
        let start = br#"{"hook_event_name":"SessionStart","session_id":"s-1"}"#;
        let mut longest = std::collections::BTreeMap::new();
        let mut past = 0;
        for (kind, rules) in rules_kinds() {
            for (role, channel, brief) in worst_briefs(&rules) {
                let said = answer(&brief).len();
                let at = format!("{kind} {role:?} {channel:?}: {said} bytes");
                let most = longest.entry((kind, format!("{channel:?}"))).or_insert(0);
                *most = (*most).max(said);
                let instead = cf_engine::text::role_brief_too_long_for_a_hook(channel);
                let live = answer_to(start, &brief, instead).unwrap();
                let muse = cf_harness::Muse.launch(&member_launch(role, &brief, &server, &env));
                let role_file = muse.files.iter().any(|file| file.path.ends_with("role.md"));
                assert!(live.len() <= ANSWER_MOST, "{at}");
                if said <= ANSWER_MOST {
                    assert_eq!(live, answer(&brief), "{at}");
                    // On Windows Muse Code runs no role hook (cmd.exe quotes no word of it): it
                    // is briefed with its first inbox there, its role file never written.
                    let hooked = !cfg!(windows);
                    assert_eq!((muse.briefed, role_file), (hooked, hooked), "{at}");
                } else {
                    assert_eq!(kind, "escapes", "rules a person writes fit: {at}");
                    assert_eq!(live, answer(instead), "{at}");
                    assert!(!muse.briefed && !role_file, "{at}");
                    past += 1;
                }
            }
        }
        // Even with worst-case escaped rules, built-in briefs may now fit inside `ANSWER_MOST`.
        // Exercise both overflow fallback paths explicitly with a synthetic oversized brief too.
        for channel in [cf_engine::text::Channel::Cli, cf_engine::text::Channel::Mcp] {
            let oversized = "x".repeat(ANSWER_MOST + 64);
            assert!(answer(&oversized).len() > ANSWER_MOST);
            let instead = cf_engine::text::role_brief_too_long_for_a_hook(channel);
            let live = answer_to(start, &oversized, instead).unwrap();
            let muse = cf_harness::Muse.launch(&member_launch(cf_proto::MemberRole::Chief, &oversized, &server, &env));
            let role_file = muse.files.iter().any(|file| file.path.ends_with("role.md"));
            assert!(live.len() <= ANSWER_MOST);
            assert_eq!(live, answer(instead));
            assert!(!muse.briefed && !role_file);
        }
        eprintln!("the longest role's hook answer by rules and channel (of {ANSWER_MOST}): {longest:?}; {past} past");
    }

    #[test]
    fn codex_and_claude_launch_argv_stay_safely_within_os_bounds() {
        // A launch's whole command line stays within `ARGV_SAFE_BOUND` (`A2-05`, `#40`), every role
        // at its longest with both blocks of the user's global rules full, in both channels
        // (`GR-06`). Rules a person writes leave Codex briefed on its command line; rules of only
        // quotes, backslashes and line ends, which TOML doubles, may leave its brief off, for the
        // first inbox to give. Claude Code is handed a file, briefed either way.
        use cf_harness::{argv_bytes, Claude, Codex, Harness, ARGV_SAFE_BOUND};
        let (server, env) = board_server();
        let mut longest = std::collections::BTreeMap::new();
        let mut past = 0;
        for (kind, rules) in rules_kinds() {
            for (role, channel, brief) in worst_briefs(&rules) {
                let launch = member_launch(role, &brief, &server, &env);
                for harness in [&Codex as &dyn Harness, &Claude as &dyn Harness] {
                    let spec = harness.launch(&launch);
                    let bytes = argv_bytes(&spec.program, &spec.args);
                    let at = format!("{} {kind} {role:?} {channel:?}: {bytes} bytes", harness.id());
                    assert!(bytes <= ARGV_SAFE_BOUND, "{at}");
                    let instructions = spec.args.iter().any(|arg| arg.starts_with("developer_instructions="));
                    assert_eq!(instructions, harness.id() == "codex" && spec.briefed, "{at}");
                    if spec.briefed {
                        let most = longest.entry((harness.id(), kind, format!("{channel:?}"))).or_insert(0);
                        *most = (*most).max(bytes);
                    } else {
                        assert!(harness.id() == "codex" && kind == "escapes", "{at}");
                        past += 1;
                    }
                }
            }
        }
        // The escapes' longest briefs do pass it: the fallback is taken here, not only named.
        assert!(past > 0, "{longest:?}");
        eprintln!(
            "the longest briefed command line by rules and channel (of {ARGV_SAFE_BOUND}): {longest:?}; {past} past"
        );
    }

    #[test]
    fn desktop_launch_budget_with_capability_overrides_and_member_link() {
        use cf_engine::text::{self, Channel};
        use cf_harness::capabilities::{
            plan_harness_capabilities, DesktopSessionKind, EngineReadiness, HarnessConfigScan, MachineFacts,
        };
        use cf_harness::{argv_bytes, Claude, Codex, Harness, ARGV_SAFE_BOUND};
        use cf_proto::{
            CapabilityMode::{ConsensFlow, Native},
            HarnessEffectiveIntegration, HostCapabilitiesSettings, MemberRole,
        };

        let machine = MachineFacts {
            os: "macos".into(),
            arch: "aarch64".into(),
            machine_label: "Local Mac".into(),
            desktop: DesktopSessionKind::Interactive,
            harness_installed: true,
            launch_dir_has_percent: false,
        };
        for harness in [&Codex as &dyn Harness, &Claude as &dyn Harness] {
            for (browser_use, computer_use) in
                [(Native, Native), (ConsensFlow, Native), (Native, ConsensFlow), (ConsensFlow, ConsensFlow)]
            {
                let plan = plan_harness_capabilities(
                    harness.id(),
                    HostCapabilitiesSettings { browser_use, computer_use, revision: 1 },
                    &HarnessConfigScan::empty(harness.id()),
                    &machine,
                    &EngineReadiness::all_verified(),
                    None,
                );
                let mut longest = 0;
                let mut fallbacks = 0;
                for (kind, rules) in rules_kinds() {
                    for role in MemberRole::ALL {
                        for channel in [Channel::Cli, Channel::Mcp] {
                            for (blind, custom) in [(false, false), (true, false), (false, true)] {
                                let browser = !role.is_counsel()
                                    && plan.launch.browser_effective == HarnessEffectiveIntegration::ConsensFlow;
                                let desktop = !role.is_counsel()
                                    && !blind
                                    && plan.launch.computer_effective == HarnessEffectiveIntegration::ConsensFlow;
                                let (mut server, mut env) = board_server();
                                server.args.push("member".into());
                                for (enabled, key) in [(browser, "CF4_BROWSER_USE"), (desktop, "CF4_COMPUTER_USE")] {
                                    if enabled {
                                        env.push((key.into(), "consensflow".into()));
                                        server.env.push((key.into(), "consensflow".into()));
                                    }
                                }
                                let brief = text::role_brief_for_capabilities(
                                    role.word(),
                                    role,
                                    &MemberRole::ALL,
                                    channel,
                                    browser,
                                    desktop,
                                );
                                assert_eq!(brief.contains("Host desktop only."), desktop);
                                let full = text::with_global_rules(brief, role, &rules, &rules);
                                if custom {
                                    server.command = format!(
                                        "/Users/example/Applications/{}/Contents/MacOS/cf4",
                                        "A long path ".repeat(9)
                                    );
                                }
                                let options = if harness.id() == "codex" {
                                    vec!["-c".to_owned(), "model_reasoning_summary=\"detailed\"".to_owned()]
                                } else {
                                    vec!["--verbose".to_owned()]
                                };
                                let mut launch = member_launch(role, &full, &server, &env);
                                if custom {
                                    launch.cf4 = Path::new(&server.command);
                                    launch.args = &options;
                                }
                                let spec = harness.launch_with_capabilities(&launch, &plan.launch);
                                let bytes = argv_bytes(&spec.program, &spec.args);
                                let at = format!("{} {kind} {role:?} {channel:?} {browser_use:?} {computer_use:?} blind={blind} custom={custom}: {bytes}", harness.id());
                                assert!(bytes <= ARGV_SAFE_BOUND, "{at}");
                                longest = longest.max(bytes);
                                if !spec.briefed {
                                    assert_eq!(harness.id(), "codex", "{at}");
                                    // Suppression overrides alone can defer an already long brief.
                                    // Reject a new fallback against the identical pre-v2 launch.
                                    let previous = full.replace("Host desktop only. See status for actions. Use done to release.",
                                        "Control the host's interactive desktop session under the host desktop lease (never redirects remotely).")
                                        .replace("cf4 desktop status", "cf4 desktop <list-apps|list-windows|inspect-window|invoke-control|set-text|scroll|status|done> ...");
                                    launch.role_brief = &previous;
                                    assert!(!harness.launch_with_capabilities(&launch, &plan.launch).briefed, "{at}");
                                    assert!(
                                        !spec.args.iter().any(|arg| arg.starts_with("developer_instructions=")),
                                        "{at}"
                                    );
                                    fallbacks += 1;
                                }
                            }
                        }
                    }
                }
                eprintln!(
                    "{} browser={browser_use:?} desktop={computer_use:?} max={longest} fallbacks={fallbacks}",
                    harness.id()
                );
            }
        }
    }

    #[test]
    fn every_roles_rule_file_stays_within_what_agy_reads_whole() {
        // agy cuts a rule's body past 24,000 bytes (`[GR-01]`); the role's rule is written
        // unescaped, so with both blocks of global rules full every role keeps ~10 KB of room,
        // and agy needs no fallback of its own (`GR-06`).
        use cf_harness::Harness as _;
        let (server, env) = board_server();
        let mut longest = 0;
        for (kind, rules) in rules_kinds() {
            for (role, channel, brief) in worst_briefs(&rules) {
                let spec = cf_harness::Agy.launch(&member_launch(role, &brief, &server, &env));
                let rule = spec.files.iter().find(|file| file.path.ends_with("consensflow-role.md")).unwrap();
                let at = format!("{kind} {role:?} {channel:?}: {} bytes", rule.contents.len());
                assert!(spec.briefed && rule.contents.len() <= AGY_RULE_MOST, "{at}");
                longest = longest.max(rule.contents.len());
            }
        }
        eprintln!("the longest role's agy rule (of {AGY_RULE_MOST}): {longest} bytes");
    }

    #[cfg(unix)]
    #[test]
    fn a_launchs_folders_and_files_are_its_owners_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let launch = tmp.path().join("launches/demo/w1");
        make_folder(&launch).unwrap();
        let file = launch.join("role/.agents/rules/consensflow-role.md");
        write_file(&file, "You are a worker.").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "You are a worker.");
        assert_eq!(mode(&file), 0o600);
        for folder in [&launch, &launch.join("role"), &launch.join("role/.agents/rules")] {
            assert_eq!(mode(folder), 0o700, "{}", folder.display());
        }
        // Written again over one that was open to others: its owner's alone.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_file(&file, "You are a worker.").unwrap();
        assert_eq!(mode(&file), 0o600);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "You are a worker.");
    }
}
