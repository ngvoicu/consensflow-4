//! What a launch reads of the person's and writes of its own: the person's own settings that a
//! harness carries along ([`cf_harness::Harness::own_settings`]), and the launch's folder and
//! files, which are its owner's alone, as a copy of those settings may be among them.

use std::path::{Path, PathBuf};

/// The copy of the person's settings a launch writes ([`cf_harness::Harness::settings_copy`]),
/// deleted as this is dropped: with the start that failed, or once nothing of its terminal runs, as
/// its harness may write it again as it ends.
#[derive(Debug)]
pub(crate) struct SettingsCopy(PathBuf);

impl SettingsCopy {
    /// The copy among `files`, those the launch in `launch_dir` is about to write.
    pub(crate) fn among(
        files: &[cf_harness::LaunchFile],
        harness: &dyn cf_harness::Harness,
        launch_dir: &Path,
    ) -> Option<Self> {
        harness.settings_copy(launch_dir).filter(|copy| files.iter().any(|file| file.path == *copy)).map(Self)
    }

    pub(crate) fn is_in(&self, launch_dir: &Path) -> bool {
        self.0.parent() == Some(launch_dir)
    }

    pub(crate) fn delete(&self) {
        delete_copy(&self.0);
    }
}

impl Drop for SettingsCopy {
    fn drop(&mut self) {
        self.delete();
    }
}

fn delete_copy(copy: &Path) {
    if let Err(err) = std::fs::remove_file(copy) {
        if err.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(op = "delete_settings_copy", error = %err, "board side-effect failed");
        }
    }
}

/// Deletes each settings copy left in a launch folder (`<launches_root>/<project>/<terminal>`):
/// by a host that was killed, or by a harness that wrote its settings as it ended. For when no
/// terminal runs.
pub(crate) fn delete_settings_copies<'a>(
    launches_root: &Path,
    harnesses: impl Iterator<Item = &'a dyn cf_harness::Harness> + Clone,
) {
    // Files lie among them too: a launch's Devin conversation is kept beside its folder.
    let folders = |of: &Path| {
        std::fs::read_dir(of).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.is_dir())
    };
    for launch_dir in folders(launches_root).flat_map(|project| folders(&project)) {
        harnesses.clone().filter_map(|harness| harness.settings_copy(&launch_dir)).for_each(|copy| delete_copy(&copy));
    }
}

/// A launch's folder, made afresh, and a folder of it for a file, each its owner's alone.
pub(crate) fn make_folder(folder: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)?;
    // A folder that was there already lets in whom it did: the launch's is made private all the same.
    #[cfg(unix)]
    std::fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    #[cfg(windows)]
    windows_private::make_private(&windows_private::open_folder(folder)?)?;
    Ok(())
}

/// A launch's file, its owner's alone before anything is written in it. It is written beside its place
/// and moved there whole: a harness may read the one it replaces meanwhile.
pub(crate) fn write_file(path: &Path, contents: &str) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        make_folder(folder)?;
    }
    let beside = path.with_file_name(format!(".{}.tmp", uuid::Uuid::new_v4()));
    let written = write_new(&beside, contents).and_then(|()| std::fs::rename(&beside, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    written
}

/// Writes a new file, closed as this returns: Windows moves none that is open.
fn write_new(path: &Path, contents: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    #[cfg(windows)]
    windows_private::to_write(&mut options);
    let mut file = options.open(path)?;
    #[cfg(windows)]
    windows_private::make_private(&file)?;
    std::io::Write::write_all(&mut file, contents.as_bytes())
}

/// What `0o700` and `0o600` are to a launch's folder and files elsewhere.
#[cfg(windows)]
mod windows_private {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
    use std::os::windows::io::AsRawHandle as _;
    use std::path::Path;
    use std::ptr;

    use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS, GENERIC_WRITE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, ACL, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, READ_CONTROL, WRITE_DAC,
    };

    /// `folder` itself, a link not followed, to be [made private](make_private).
    pub(super) fn open_folder(folder: &Path) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(READ_CONTROL | WRITE_DAC)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(folder)
    }

    /// Opens a file to write in and to be [made private](make_private), a link not followed.
    pub(super) fn to_write(options: &mut OpenOptions) {
        options.access_mode(GENERIC_WRITE | READ_CONTROL | WRITE_DAC).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }

    /// Lets in the person, the system and administrators alone, whoever it let in before, and so
    /// whatever is made in it where it is a folder. A link is refused: what it leads to is not the
    /// launch's.
    pub(super) fn make_private(opened: &File) -> io::Result<()> {
        let its = opened.metadata()?;
        if its.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("it is a link to another place"));
        }
        // By name and not as its owner: what an elevated host made is owned by all administrators.
        let person = crate::desktop::session_lock::current_user_sid_string()?;
        let within = if its.is_dir() { "OICI" } else { "" };
        let sddl: Vec<u16> =
            format!("D:P(A;{within};FA;;;{person})(A;{within};FA;;;SY)(A;{within};FA;;;BA)\0").encode_utf16().collect();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `sddl` is NUL-terminated UTF-16 and `sd` an out-pointer valid for this call.
        let read = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        };
        if read == 0 || sd.is_null() {
            return Err(io::Error::last_os_error());
        }
        let made = set_dacl_of(opened, sd);
        // SAFETY: `sd` was allocated by the conversion above and is not used again.
        unsafe {
            let _ = LocalFree(sd);
        }
        made
    }

    /// Gives `opened` the access list of `sd`, a valid descriptor, with none of its folder's.
    fn set_dacl_of(opened: &File, sd: PSECURITY_DESCRIPTOR) -> io::Result<()> {
        let (mut given, mut dacl, mut defaulted) = (0, ptr::null_mut::<ACL>(), 0);
        // SAFETY: `sd` is valid, and the rest are out-pointers valid for this call.
        if unsafe { GetSecurityDescriptorDacl(sd, &mut given, &mut dacl, &mut defaulted) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // An object with no list at all lets everyone in.
        if given == 0 || dacl.is_null() {
            return Err(io::Error::other("no access list was made for it"));
        }
        // SAFETY: the handle is open with `WRITE_DAC`, and `dacl` is inside `sd`, which outlives the call.
        let set = unsafe {
            SetSecurityInfo(
                opened.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                dacl,
                ptr::null(),
            )
        };
        // It answers with the error itself, and sets no last error.
        if set == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(i32::from_ne_bytes(set.to_ne_bytes())))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cf_engine::text::BriefRole;

    /// The most of the role's rule agy reads whole: past 24,000 bytes its body is cut at a line
    /// (agy 1.5.29, `[GR-01]`). The role's rule is written as it is, unescaped.
    const AGY_RULE_MOST: usize = 24_000;

    /// A block of the user's rules as full as the board keeps one: `pattern` again and again, to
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

    /// Everyone a brief is made for: each role, and a Counsel with a place in the Consensus Group.
    fn brief_roles() -> impl Iterator<Item = BriefRole> {
        let of_the_group = [BriefRole::ConsensusCoordinator, BriefRole::ConsensusParticipant];
        cf_proto::MemberRole::ALL.into_iter().map(BriefRole::from).chain(of_the_group)
    }

    /// Every applicable role in both channels, with no rules of the user's.
    fn role_briefs(
        browser: bool,
        desktop: bool,
        blind: bool,
    ) -> impl Iterator<Item = (BriefRole, cf_engine::text::Channel, String)> {
        use cf_engine::text::{task_role_brief, Channel};
        brief_roles().filter(move |role| !blind || role.role().takes_tasks()).flat_map(move |role| {
            [Channel::Cli, Channel::Mcp]
                .map(|channel| (role, channel, task_role_brief(role.word(), role, channel, browser, desktop, blind)))
        })
    }

    /// Every standard brief in both channels: `rules` filling both blocks of the user's rules.
    fn worst_briefs(rules: &str) -> Vec<(BriefRole, cf_engine::text::Channel, String)> {
        role_briefs(false, false, false)
            .map(|(role, channel, brief)| (role, channel, cf_engine::text::with_user_rules(brief, role, rules, rules)))
            .collect()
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
            native_memory_enabled: false,
            role_boot: None,
            waiting: None,
        }
    }

    #[test]
    fn every_roles_text_fits_what_a_session_start_hook_may_print() {
        // Muse Code refuses a hook's output past 16,384 bytes. Every role at its longest, in both
        // channels, with both blocks of the user's rules full (`GR-06`): rules a person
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
                let muse = cf_harness::Muse.launch(&member_launch(role.role(), &brief, &server, &env));
                let role_file = muse.files.iter().any(|file| file.path.ends_with("role.md"));
                assert!(live.len() <= ANSWER_MOST, "{at}");
                if said <= ANSWER_MOST {
                    assert_eq!(live, answer(&brief), "{at}");
                    assert!(muse.briefed && role_file, "{at}");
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
    fn session_role_answers_have_room_for_every_built_in_rule_set() {
        use cf_harness::session_role::{answer, ANSWER_MOST};
        const ROOM: usize = 1_000;
        for set in cf_engine::text::built_in_rule_sets() {
            let mut longest = 0;
            for (browser, desktop) in [(false, false), (false, true), (true, false), (true, true)] {
                for blind in [false, true] {
                    for (role, channel, brief) in role_briefs(browser, desktop, blind) {
                        let (all, own) = role.rules(&set.rules);
                        let said = answer(&cf_engine::text::with_user_rules(brief, role, all, own)).len();
                        assert!(
                            said + ROOM <= ANSWER_MOST,
                            "{} {role:?} {channel:?} browser={browser} desktop={desktop} blind={blind}: {said} bytes",
                            set.id
                        );
                        longest = longest.max(said);
                    }
                }
            }
            eprintln!("{} longest hook answer: {longest} of {ANSWER_MOST} bytes", set.id);
        }
    }

    #[test]
    fn codex_claude_and_grok_launch_argv_stay_safely_within_os_bounds() {
        // A launch's whole command line stays within `ARGV_SAFE_BOUND` (`A2-05`, `#40`), every role
        // at its longest with both blocks of the user's rules full, in both channels
        // (`GR-06`). Rules a person writes leave Codex briefed on its command line; rules of only
        // quotes, backslashes and line ends, which TOML doubles, may leave its brief off, for the
        // first inbox to give. Claude Code is handed a file, and Grok Build the text as it is: both are
        // briefed either way.
        use cf_harness::{argv_bytes, Claude, Codex, Grok, Harness, ARGV_SAFE_BOUND};
        let (server, env) = board_server();
        let mut longest = std::collections::BTreeMap::new();
        let mut past = 0;
        for (kind, rules) in rules_kinds() {
            for (role, channel, brief) in worst_briefs(&rules) {
                let launch = member_launch(role.role(), &brief, &server, &env);
                for harness in [&Codex as &dyn Harness, &Claude, &Grok] {
                    let spec = harness.launch(&launch);
                    let bytes = argv_bytes(&spec.program, &spec.args);
                    let at = format!("{} {kind} {role:?} {channel:?}: {bytes} bytes", harness.id());
                    assert!(bytes <= ARGV_SAFE_BOUND, "{at}");
                    let instructions = spec.args.iter().any(|arg| arg.starts_with("developer_instructions="));
                    assert_eq!(instructions, harness.id() == "codex" && spec.briefed, "{at}");
                    assert_eq!(spec.args.contains(&brief), harness.id() == "grok", "{at}");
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
            HarnessEffectiveIntegration, HostCapabilitiesSettings,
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
                    for role in brief_roles() {
                        for channel in [Channel::Cli, Channel::Mcp] {
                            for custom in [false, true] {
                                let browser = plan.launch.browser_effective == HarnessEffectiveIntegration::ConsensFlow;
                                let desktop =
                                    plan.launch.computer_effective == HarnessEffectiveIntegration::ConsensFlow;
                                let (mut server, mut env) = board_server();
                                server.args.push("member".into());
                                for (enabled, key) in [(browser, "CF4_BROWSER_USE"), (desktop, "CF4_COMPUTER_USE")] {
                                    if enabled {
                                        env.push((key.into(), "consensflow".into()));
                                        server.env.push((key.into(), "consensflow".into()));
                                    }
                                }
                                let brief = text::task_role_brief(role.word(), role, channel, browser, desktop, false);
                                assert_eq!(brief.contains("Host desktop only."), desktop);
                                let full = text::with_user_rules(brief, role, &rules, &rules);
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
                                let mut launch = member_launch(role.role(), &full, &server, &env);
                                if custom {
                                    launch.cf4 = Path::new(&server.command);
                                    launch.args = &options;
                                }
                                let spec = harness.launch_with_capabilities(&launch, &plan.launch);
                                let bytes = argv_bytes(&spec.program, &spec.args);
                                let at = format!("{} {kind} {role:?} {channel:?} {browser_use:?} {computer_use:?} custom={custom}: {bytes}", harness.id());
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
        // unescaped, so with both blocks of the user's rules full every role keeps ~10 KB of room,
        // and agy needs no fallback of its own (`GR-06`).
        use cf_harness::Harness as _;
        let (server, env) = board_server();
        let mut longest = 0;
        for (kind, rules) in rules_kinds() {
            for (role, channel, brief) in worst_briefs(&rules) {
                let spec = cf_harness::Agy.launch(&member_launch(role.role(), &brief, &server, &env));
                let rule = spec.files.iter().find(|file| file.path.ends_with("consensflow-role.md")).unwrap();
                let at = format!("{kind} {role:?} {channel:?}: {} bytes", rule.contents.len());
                assert!(spec.briefed && rule.contents.len() <= AGY_RULE_MOST, "{at}");
                longest = longest.max(rule.contents.len());
            }
        }
        eprintln!("the longest role's agy rule (of {AGY_RULE_MOST}): {longest} bytes");
    }

    #[test]
    fn a_file_among_the_launch_folders_is_passed_over_and_each_settings_copy_is_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("demo");
        let copies = ["w1", "w2"].map(|launch| project.join(launch).join("devin-config.json"));
        for copy in &copies {
            write_file(copy, "{}").unwrap();
        }
        let strays = [tmp.path().join("stray"), project.join("w1.devin-conversation.json")];
        for stray in &strays {
            std::fs::write(stray, "kept").unwrap();
        }
        let harnesses: [&dyn cf_harness::Harness; 2] = [&cf_harness::Devin, &cf_harness::Claude];
        let logged = crate::log::logged(|| delete_settings_copies(tmp.path(), harnesses.into_iter()));
        assert_eq!(logged, Vec::<String>::new());
        assert!(copies.iter().all(|copy| !copy.exists()));
        assert!(strays.iter().all(|stray| stray.exists()));
    }

    /// Whoever has the one before open reads it to its end, and never one cut short.
    #[test]
    fn a_launchs_file_is_replaced_whole_and_leaves_nothing_beside_it() {
        use std::io::Read as _;
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("launch");
        let file = folder.join("role.md");
        write_file(&file, "You are a worker.").unwrap();
        let mut reader = std::fs::File::open(&file).unwrap();
        write_file(&file, "A chief.").unwrap();
        let mut before = String::new();
        reader.read_to_string(&mut before).unwrap();
        assert_eq!(before, "You are a worker.");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "A chief.");

        // A folder in its place cannot be replaced: the write fails, and what it wrote is gone.
        let taken = folder.join("taken");
        std::fs::create_dir_all(taken.join("inside")).unwrap();
        assert!(write_file(&taken, "x").is_err());
        let mut left: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["role.md", "taken"]);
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
        // Written again over one that was open to others, in a folder that was: its owner's alone,
        // with nothing left of what it held.
        let folder = file.parent().unwrap();
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_file(&file, "A chief.").unwrap();
        assert_eq!((mode(folder), mode(&file)), (0o700, 0o600));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "A chief.");
    }

    /// The same on Windows, over a folder and a file everyone was let in: the person, the system and
    /// administrators alone, and nothing from the folder above. Nothing is written through a link.
    #[cfg(windows)]
    #[test]
    #[allow(clippy::disallowed_methods, reason = "Windows' own programs read and set the access lists")]
    fn a_launchs_folders_and_files_are_its_owners_alone_on_windows() {
        let tmp = tempfile::tempdir().unwrap();
        let run = |program: &str, args: &[&str]| {
            let output = std::process::Command::new(program).args(args).output().unwrap();
            let said = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            assert!(output.status.success(), "{program}: {said} {}", String::from_utf8_lossy(&output.stderr));
            said
        };
        let launch = tmp.path().join("launches");
        let file = launch.join("devin-config.json");
        std::fs::create_dir_all(&launch).unwrap();
        run("icacls", &[launch.to_str().unwrap(), "/grant", "*S-1-1-0:(OI)(CI)F"]);
        std::fs::write(&file, "what was there, longer than what is written").unwrap();
        write_file(&file, "{}").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}");
        for (path, within) in [(&launch, "OICI"), (&file, "")] {
            let read = format!("(Get-Acl -LiteralPath '{}').Sddl", path.display());
            let sddl = run("powershell", &["-NoProfile", "-NonInteractive", "-Command", &read]);
            let list = sddl.split_once("D:").unwrap().1;
            assert!(list.starts_with('P') && list.matches("(A;").count() == 3, "{sddl}");
            for let_in in [";;;SY)", ";;;BA)"] {
                assert!(list.contains(&format!("(A;{within};FA{let_in}")), "{sddl}");
            }
            assert!(!list.contains(";;;WD)"), "{sddl}");
        }

        let (elsewhere, link) = (tmp.path().join("elsewhere"), tmp.path().join("link"));
        std::fs::create_dir(&elsewhere).unwrap();
        run("cmd", &["/c", "mklink", "/J", link.to_str().unwrap(), elsewhere.to_str().unwrap()]);
        assert!(write_file(&link.join("devin-config.json"), "{}").is_err());
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }
}
