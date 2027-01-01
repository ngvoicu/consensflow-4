//! Grok Build. Model and effort flags write the person's defaults, even on resume.
//! Keep the picks in the launch environment so a later `/new` uses them too.

mod hooks;
mod models;
mod record;
mod usage;

use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::capabilities::LaunchCapabilities;
use crate::pick::{self, ConversationFlags, Options, PickFlags};
use crate::{
    Conversation, DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchSpec,
    MemberLaunch, Named, StatusSource,
};

const FLAGS: &[Flag] = &[
    Flag { flag: "--no-auto-update", why: "keep the installed version for this launch" },
    Flag { flag: "--no-leader", why: "run this member in its own terminal" },
    Flag { flag: "--no-memory", why: "disable cross-session memory when native memory is off or the task is blind" },
    Flag { flag: "--plugin-dir <folder>", why: "the project's hooks for standing or task terminals" },
    Flag { flag: "--permission-mode bypassPermissions", why: "prevent unattended permission prompts" },
    Flag { flag: "--session-id <id>", why: "start on the name the board assigned" },
    Flag { flag: "--resume <id>", why: "take up this member's previous session" },
    Flag { flag: "--rules <brief>", why: "give each new session the role brief and the member's own rules" },
    Flag { flag: "--no-plan", why: "keep Counsels and task takers out of plan review" },
    Flag {
        flag: "--disallowed-tools AskQuestion,SwitchMode,CreatePlan",
        why: "withhold native questions and plan mode from everyone except the Chief",
    },
    Flag { flag: "--deny MCPTool(<server>__*)", why: "exclude competing browser tools for this launch" },
    Flag { flag: "TERM_PROGRAM=ConsensFlow4", why: "identify the terminal to Grok" },
    Flag { flag: "GROK_DISABLE_AUTOUPDATER=1", why: "disable automatic updates for this run" },
    Flag { flag: "GROK_FOLDER_TRUST=0", why: "enable hooks without saving folder trust" },
    Flag { flag: "GROK_CLAUDE_<feature>_ENABLED=0", why: "leave Claude Code integrations out of Grok" },
    Flag { flag: "GROK_CURSOR_<feature>_ENABLED=0", why: "leave Cursor integrations out of Grok" },
    Flag { flag: "GROK_MEMORY=0", why: "disable memory when native memory is off or the task is blind" },
    Flag { flag: "GROK_PROMPT_SUGGESTIONS=0", why: "skip the extra model call for prompt suggestions" },
    Flag { flag: "GROK_CONFIG=<json>", why: "set model and effort for this launch without writing config.toml" },
    #[cfg(windows)]
    Flag { flag: "REX_SESSION=cf4", why: "enable program status on Windows" },
    #[cfg(windows)]
    Flag { flag: "REX_BLOCK=cf4", why: "enable program status on Windows" },
];

// An option's value is not a startup prompt. Include Grok's compatibility aliases.
const TAKES_A_VALUE: &[&str] = &[
    "--add-dir",
    "--agent",
    "--agents",
    "--allow",
    "--allowedTools",
    "--allowed-tools",
    "--cwd",
    "--debug-file",
    "--deny",
    "--disallowedTools",
    "--disallowed-tools",
    "--fork",
    "--json-schema",
    "--leader-socket",
    "-m",
    "--model",
    "--max-turns",
    "--output-format",
    "--permission-mode",
    "--plugin-dir",
    "--prompt-file",
    "--prompt-json",
    "-r",
    "--resume",
    "--reasoning-effort",
    "--effort",
    "--rules",
    "-s",
    "--session-id",
    "--sandbox",
    "--system-prompt",
    "--system-prompt-file",
    "--system-prompt-override",
    "--tools",
    "-w",
    "--worktree",
    "--worktree-ref",
    "--ref",
];

pub struct Grok;

/// An explicit resume can open Grok's picker even when the board keeps no conversation.
/// Only a UUID gives the host a session to check against SessionStart.
pub fn resume_id(args: &[String]) -> Option<&str> {
    // A fork resumes the source transcript under a new ID of Grok's choosing.
    if crate::any_option(args, &["--fork-session"]) {
        return None;
    }
    let mut options = args.iter().map(String::as_str).take_while(|arg| *arg != "--");
    while let Some(arg) = options.next() {
        let value = match arg {
            "-r" | "--resume" => options.next()?,
            _ if TAKES_A_VALUE.contains(&arg) => {
                options.next();
                continue;
            }
            _ => match arg
                .strip_prefix("--resume=")
                .or_else(|| arg.strip_prefix("-r="))
                .or_else(|| arg.strip_prefix("-r"))
            {
                Some(id) => id,
                None => continue,
            },
        };
        if crate::external_session::hyphenated_uuid(value) {
            return Some(value);
        }
    }
    None
}

pub(crate) fn home(env: &crate::HostEnv<'_>) -> PathBuf {
    env.path("GROK_HOME").unwrap_or_else(|| env.profile_or_home().join(".grok"))
}

impl Harness for Grok {
    fn id(&self) -> &'static str {
        "grok"
    }

    fn meta(&self) -> HarnessMeta {
        HarnessMeta {
            id: self.id(),
            display_name: "Grok Build",
            program: self.program(),
            capabilities: HarnessCapabilities {
                can_generate_images: true,
                can_generate_videos: true,
                supports_mcp: false,
            },
            install: InstallPaths { home_dirs: &[&[".local", "bin"], &[".grok", "bin"]], ..Default::default() },
            asks_folder_trust: false,
            login_args: &["login"],
        }
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    fn hook_answer_most(&self) -> usize {
        // Grok silently truncates hook text around 10,000 characters.
        9_500
    }

    fn keeps_first_role_when_taken_up(&self) -> bool {
        true
    }

    fn keeps_first_model_when_taken_up(&self) -> bool {
        true
    }

    /// A turn refused for usage may leave a card open whose options take typed keys and Enter. One of
    /// them switches the model, which Grok saves in the person's own settings.
    fn may_tell_in_error(&self) -> bool {
        false
    }

    /// Its Welcome page, which 2.0.31 draws for `/new` and its alias `/clear` where the person is signed
    /// in, takes a prompt and says nothing of itself, by a status or a hook, until one is sent.
    fn no_screen_commands(&self) -> &'static [&'static str] {
        &["/new", "/clear"]
    }

    /// Its hooks run either way: only its role brief is left off.
    fn launch_warning(&self, member: &MemberLaunch<'_>) -> Option<String> {
        member.via_batch_shim.then(|| {
            "Grok Build starts here through a batch file, which cannot be given its role and rules. It is asked to read \
             them from its board inbox instead, after `/new` only once it has used a tool or ended a turn. Install \
             Grok Build so that grok.exe is found first, then restart this terminal."
                .to_owned()
        })
    }

    fn model_read(&self, place: &crate::models::ReadPlace<'_>) -> Option<crate::models::ModelRead> {
        Some(models::read(place))
    }

    fn quota_reset_probe(&self) -> Option<crate::QuotaResetProbe> {
        Some(crate::QuotaResetProbe {
            args: &["--no-auto-update", "--no-leader", "usage", "--json"],
            parse: usage::resets_at,
        })
    }

    fn record_at(&self, place: &crate::record::RecordPlace<'_>, name: &str) -> Result<crate::record::RecordAt, String> {
        record::at(place, name)
    }

    fn record_entries(&self, text: &str) -> Vec<crate::record::Entry> {
        record::entries(text)
    }

    fn conversation_flags(&self) -> ConversationFlags {
        ConversationFlags {
            named: &["-r", "--resume", "-s", "--session-id", "--fork"],
            attached: &["-r", "-s"],
            flags: &["-c", "--continue", "--fork-session"],
            ..Default::default()
        }
    }

    fn pick_flags(&self) -> PickFlags {
        PickFlags {
            model: &["-m", "--model"],
            attached_model: Some("-m"),
            effort: &["--effort", "--reasoning-effort"],
            fixed: Options {
                // A pick without a value survives own_pick. Never pass it on, even
                // when a later argument (such as the role prompt) could supply one.
                valued: &["--cwd"],
                optional: &["--permission-mode", "-m", "--model", "--effort", "--reasoning-effort", "-p", "--single"],
                flags: &["--trust", "--always-approve", "--yolo", "--no-leader", "--no-auto-update"],
                ..Default::default()
            },
            merged: Options { valued: &["--rules"], ..Default::default() },
            ..Default::default()
        }
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        self.launch_with_capabilities(member, &LaunchCapabilities::default())
    }

    fn launch_with_capabilities(&self, member: &MemberLaunch<'_>, caps: &LaunchCapabilities) -> LaunchSpec {
        let flags = self.pick_flags();
        let own = self.own_pick(member.args);
        let (their_rules, mut own_args) = pick::take_out(&flags, &flags.merged, &self.drop_fixed(&own.rest));
        // Also remove a dangling --cwd and the attached -pPROMPT spelling.
        // For Counsels and task takers we supply --no-plan once, even if the member included it.
        // Grok rejects --no-memory together with its legacy --experimental-memory.
        let mut options = true;
        own_args.retain(|arg| {
            options &= arg != "--";
            !options
                || !(arg == "--cwd"
                    || arg.starts_with("-p")
                    || (!member.native_memory_enabled
                        && matches!(arg.as_str(), "--experimental-memory" | "--no-memory"))
                    || (member.board_only_ask && crate::is_option(arg, "--no-plan")))
        });
        let mut env = member.agent_env.to_vec();
        add_environment(
            &mut env,
            own.model.as_deref().or(member.model),
            own.effort.as_deref().or(member.effort),
            member.native_memory_enabled,
            cfg!(windows),
        );

        let (plugin, hooks) = hooks::plugin(member);
        let mut args = vec![
            "--no-auto-update".to_owned(),
            "--no-leader".to_owned(),
            "--plugin-dir".to_owned(),
            plugin.to_string_lossy().into_owned(),
            "--permission-mode".to_owned(),
            "bypassPermissions".to_owned(),
        ];
        let resumed = match member.conversation {
            Some(Conversation::New { name }) => {
                args.extend(["--session-id".to_owned(), name.to_owned()]);
                false
            }
            Some(Conversation::TakeUp { name } | Conversation::TakeUpFile { name, .. }) => {
                args.extend(["--resume".to_owned(), name.to_owned()]);
                true
            }
            None => self.names_a_conversation(&own_args),
        };
        // Even a resume needs today's rules for a later `/new`. The resumed session
        // itself keeps its original rules, so it cannot count as briefed by this launch.
        let rules = std::iter::once(member.role_brief)
            .chain(their_rules.iter().filter_map(|rule| rule.value.as_deref()))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let rules_at = args.len();
        if !member.native_memory_enabled {
            args.push("--no-memory".to_owned());
        }
        if member.board_only_ask {
            args.extend(["--no-plan", "--disallowed-tools", "AskQuestion,SwitchMode,CreatePlan"].map(str::to_owned));
        }
        for server in caps.grok.deny_servers.iter().collect::<BTreeSet<_>>() {
            let escaped = server.replace('\\', "\\\\").replace(')', "\\)");
            args.extend(["--deny".to_owned(), format!("MCPTool({escaped}__*)")]);
        }
        let boot = member.role_boot.filter(|_| {
            !resumed
                && !crate::any_option(&own_args, &["--prompt-file", "--prompt-json"])
                && !crate::may_hold_a_prompt(&own_args, TAKES_A_VALUE)
        });
        args.extend(own_args);
        let with_rules = crate::argv_bytes(self.program(), &args) + "--rules".len() + rules.len() + 2;
        // `cmd.exe` cannot carry a text of several lines to a batch file.
        let fits = !member.via_batch_shim && !rules.is_empty() && with_rules <= crate::ARGV_SAFE_BOUND;
        if fits {
            args.splice(rules_at..rules_at, ["--rules".to_owned(), rules]);
        }
        let briefed = fits && !member.role_brief.is_empty() && !resumed;
        if let Some(line) = boot.filter(|_| !briefed) {
            args.extend(["--".to_owned(), line.to_owned()]);
        }
        LaunchSpec {
            program: self.program().to_owned(),
            args,
            env,
            files: vec![hooks],
            conversation: if member.conversation.is_some() { Named::AsAsked } else { Named::NotKept },
            door: DeliveryDoor::TypedLine { enter_after_ms: 300 },
            status: StatusSource { settle_ms: 500, first_turn_within_ms: 0, passive_permission_block: None },
            briefed,
        }
    }
}

fn add_environment(
    env: &mut Vec<(String, String)>,
    model: Option<&str>,
    effort: Option<&str>,
    native_memory_enabled: bool,
    windows: bool,
) {
    let same_key = |a: &str, b: &str| if windows { a.eq_ignore_ascii_case(b) } else { a == b };
    let config = (model.is_some() || effort.is_some()).then(|| {
        let mut config = env
            .iter()
            .rev()
            .find(|(key, _)| same_key(key, "GROK_CONFIG"))
            .and_then(|(_, value)| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(value).ok())
            .unwrap_or_default();
        let models = config.entry("models").or_insert(serde_json::Value::Null);
        if !models.is_object() {
            *models = serde_json::json!({});
        }
        if let Some(model) = model {
            models["default"] = model.into();
        }
        if let Some(effort) = effort {
            models["default_reasoning_effort"] = effort.into();
        }
        serde_json::Value::Object(config).to_string()
    });

    // Keep the first position of a key and the last value, as on launch.
    let inherited = std::mem::take(env);
    let mut set = |key: String, value: String| {
        if let Some(pair) = env.iter_mut().find(|(name, _)| same_key(name, &key)) {
            *pair = (key, value);
        } else {
            env.push((key, value));
        }
    };
    for (key, value) in inherited {
        set(key, value);
    }
    for (name, value) in [
        ("TERM_PROGRAM", "ConsensFlow4"),
        ("GROK_DISABLE_AUTOUPDATER", "1"),
        ("GROK_FOLDER_TRUST", "0"),
        ("GROK_PROMPT_SUGGESTIONS", "0"),
    ] {
        set(name.to_owned(), value.to_owned());
    }
    if !native_memory_enabled {
        set("GROK_MEMORY".to_owned(), "0".to_owned());
    }
    for vendor in ["CLAUDE", "CURSOR"] {
        for feature in ["HOOKS", "MCPS", "SKILLS", "RULES", "AGENTS"] {
            set(format!("GROK_{vendor}_{feature}_ENABLED"), "0".to_owned());
        }
    }
    if windows {
        for name in ["REX_SESSION", "REX_BLOCK"] {
            set(name.to_owned(), "cf4".to_owned());
        }
    }
    if let Some(value) = config {
        set("GROK_CONFIG".to_owned(), value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::member_launch;
    use serde_json::{json, Value};

    fn config(env: &[(String, String)]) -> Option<Value> {
        env.iter().find(|(key, _)| key == "GROK_CONFIG").map(|(_, value)| serde_json::from_str(value).unwrap())
    }

    #[test]
    fn grok_has_its_own_hook_limit_and_keeps_its_session_picks() {
        let grok = crate::by_id("grok").unwrap();
        assert_eq!(grok.meta().display_name, "Grok Build");
        assert_eq!(grok.hook_answer_most(), 9_500);
        assert!(grok.keeps_first_role_when_taken_up());
        assert!(grok.keeps_first_model_when_taken_up());
        for harness in crate::all().into_iter().filter(|h| h.id() != "grok") {
            assert_eq!(harness.hook_answer_most(), crate::session_role::ANSWER_MOST, "{}", harness.id());
            assert!(!harness.keeps_first_model_when_taken_up(), "{}", harness.id());
        }
    }

    #[test]
    fn grok_alone_is_not_told_in_an_error_and_new_clear_open_no_screen() {
        for harness in crate::all() {
            let grok = harness.id() == "grok";
            assert_eq!(harness.may_tell_in_error(), !grok, "{}", harness.id());
            let commands: &[&str] = match harness.id() {
                "grok" | "codex" => &["/new", "/clear"],
                "agy" => &["/clear", "/new"],
                "claude" => &["/clear", "/new", "/reset"],
                _ => &[],
            };
            assert_eq!(harness.no_screen_commands(), commands, "{}", harness.id());
        }
    }

    #[test]
    fn only_a_manual_resume_with_an_explicit_uuid_predicts_a_session() {
        let id = "0d6f4f3e-1111-4222-8333-444455556666";
        let upper = id.to_ascii_uppercase();
        assert_eq!(resume_id(&["--resume", &upper].map(str::to_owned)), Some(upper.as_str()));
        assert_eq!(resume_id(&["--fork-session", "-r", id].map(str::to_owned)), None);
        assert_eq!(resume_id(&["--resume", id, "--fork-session"].map(str::to_owned)), None);
        assert_eq!(resume_id(&["--resume", id, "--", "--fork-session"].map(str::to_owned)), Some(id));
        for flag in ["-r ", "--resume ", "-r", "-r=", "--resume="] {
            let args = format!("--verbose {flag}{id}").split_whitespace().map(str::to_owned).collect::<Vec<_>>();
            assert_eq!(resume_id(&args), Some(id));
        }
        assert_eq!(resume_id(&["--resume".to_owned()]), None);
        for args in ["--resume title", "-rtitle", "--continue", "--fork", "--session-id", "-s", "-- -r", "--rules -r"] {
            let args = format!("{args} {id}").split_whitespace().map(str::to_owned).collect::<Vec<_>>();
            assert_eq!(resume_id(&args), None, "{args:?}");
        }
    }

    #[test]
    fn new_and_resumed_sessions_carry_the_plugin_rules_and_launch_only_picks() {
        use cf_proto::MemberRole::{Chief, Counsel, Worker};

        let args =
            ["--rules", "first", "--rules=second", "--trust", "--permission-mode=plan", "--verbose"].map(str::to_owned);
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        for (conversation, flag) in
            [(Conversation::New { name }, "--session-id"), (Conversation::TakeUp { name }, "--resume")]
        {
            for (role, folder) in [(Chief, "standing"), (Counsel, "standing"), (Worker, "task")] {
                let member = MemberLaunch {
                    conversation: Some(conversation),
                    model: Some("example"),
                    effort: Some("high"),
                    pre_turn: role.outlives_tasks(),
                    role_brief: "role",
                    role_boot: Some("Read your role."),
                    ..member_launch(&args, role.asks_on_board_only())
                };
                let spec = Grok.launch(&member);
                let plugin = std::path::Path::new("/launch").join(".grok").join(folder);
                let mut expected = vec![
                    "--no-auto-update",
                    "--no-leader",
                    "--plugin-dir",
                    plugin.to_str().unwrap(),
                    "--permission-mode",
                    "bypassPermissions",
                    flag,
                    name,
                    "--rules",
                    "role\n\nfirst\n\nsecond",
                    "--no-memory",
                ];
                if role != Chief {
                    expected.extend(["--no-plan", "--disallowed-tools", "AskQuestion,SwitchMode,CreatePlan"]);
                }
                expected.push("--verbose");
                assert_eq!(spec.args, expected);
                assert_eq!(spec.conversation, Named::AsAsked);
                assert_eq!(spec.door, DeliveryDoor::TypedLine { enter_after_ms: 300 });
                assert_eq!(
                    spec.status,
                    StatusSource { settle_ms: 500, first_turn_within_ms: 0, passive_permission_block: None }
                );
                assert_eq!(spec.briefed, flag == "--session-id");
                assert_eq!(
                    config(&spec.env),
                    Some(json!({"models":{"default":"example","default_reasoning_effort":"high"}}))
                );
            }
        }
    }

    #[test]
    fn suppressing_memory_replaces_only_the_members_memory_options() {
        for flag in ["--experimental-memory", "--no-memory"] {
            let args = [flag, "--verbose", "--", "--experimental-memory"].map(str::to_owned);
            let mut member = member_launch(&args, false);
            let off = Grok.launch(&member);
            assert_eq!(off.args[off.args.len() - 4..], ["--no-memory", "--verbose", "--", "--experimental-memory"]);
            assert!(off.env.contains(&("GROK_MEMORY".to_owned(), "0".to_owned())));
            member.native_memory_enabled = true;
            let native = Grok.launch(&member);
            assert!(native.args.ends_with(&args));
            assert!(!native.env.iter().any(|(key, _)| key == "GROK_MEMORY"));
        }
    }

    #[test]
    fn competing_browser_servers_are_denied_once_in_stable_order() {
        let mut caps = LaunchCapabilities::default();
        caps.grok.deny_servers = ["z", "a", "z"].map(str::to_owned).into();
        let own = ["--verbose".to_owned()];
        let spec = Grok.launch_with_capabilities(&member_launch(&own, false), &caps);
        assert_eq!(
            &spec.args[spec.args.len() - 5..],
            ["--deny", "MCPTool(a__*)", "--deny", "MCPTool(z__*)", "--verbose"]
        );
    }

    #[test]
    fn deny_rules_escape_backslashes_and_closing_parentheses() {
        let mut caps = LaunchCapabilities::default();
        caps.grok.deny_servers.push(r"team\web)tool".to_owned());
        let spec = Grok.launch_with_capabilities(&member_launch(&[], false), &caps);
        assert!(spec.args.windows(2).any(|pair| pair == ["--deny", r"MCPTool(team\\web\)tool__*)"]));
    }

    #[test]
    fn custom_options_cannot_move_the_terminal_or_force_single_turn_mode() {
        let plain = Grok.launch(&member_launch(&[], false));
        for line in [
            "--cwd /elsewhere",
            "--cwd=/elsewhere",
            "--cwd",
            "-p",
            "-p hi",
            "-p=hi",
            "-phi",
            "--single",
            "--single hi",
            "--single=hi",
        ] {
            let args = line.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
            assert_eq!(Grok.launch(&member_launch(&args, false)).args, plain.args, "{line}");
        }
        let args = ["--", "--cwd", "folder", "-p", "--single"].map(str::to_owned);
        assert!(Grok.launch(&member_launch(&args, false)).args.ends_with(&args));
        let own = ["--no-plan".to_owned()];
        for task in [true, false] {
            let spec = Grok.launch(&member_launch(&own, task));
            assert_eq!(spec.args.iter().filter(|arg| *arg == "--no-plan").count(), 1);
        }
    }

    #[test]
    fn the_boot_line_follows_valued_options_and_never_joins_an_existing_prompt() {
        let boot = "--read your role";
        let launch = |words: &[&str]| {
            let args = words.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            Grok.launch(&MemberLaunch { role_boot: Some(boot), ..member_launch(&args, false) })
        };
        for args in [
            &["--max-turns", "5", "--add-dir", "/tmp"][..],
            &["--max-turns=5", "--debug-file", "log", "--verbose"],
            &["--agent", "a", "--tools", "Shell", "--ref", "main"],
            &["--cwd", "/tmp", "--single"],
            &[],
        ] {
            let spec = launch(args);
            assert_eq!(&spec.args[spec.args.len() - 2..], ["--", boot], "{args:?}");
        }
        for args in [
            &["--prompt-file", "input.txt"][..],
            &["--prompt-file=input.txt"],
            &["--prompt-json", "[]"],
            &["--prompt-json=[]"],
            &["--max-turns", "5", "hello"],
            &["--", "hello"],
        ] {
            assert!(!launch(args).starts_on(boot), "{args:?}");
        }
    }

    #[test]
    fn own_picks_never_reach_the_command_line() {
        let plain = Grok.launch(&member_launch(&[], false));
        let args = [
            "--model=first",
            "-m",
            "chosen",
            "--effort",
            "low",
            "--reasoning-effort=high",
            "--permission-mode",
            "plan",
            "--trust",
            "--always-approve",
            "--yolo",
            "--no-leader",
            "--no-auto-update",
        ]
        .map(str::to_owned);
        let spec = Grok.launch(&member_launch(&args, false));
        assert_eq!(spec.args, plain.args);
        assert_eq!(config(&spec.env), Some(json!({"models":{"default":"chosen","default_reasoning_effort":"high"}})));
        assert_eq!(config(&plain.env), None);
        for form in ["-mchosen", "-m=chosen", "--model=chosen"] {
            let spec = Grok.launch(&member_launch(&[form.to_owned()], false));
            assert_eq!(spec.args, plain.args);
            assert_eq!(config(&spec.env), Some(json!({"models":{"default":"chosen"}})));
        }
        for missing_value in ["--model", "-m", "--effort", "--reasoning-effort"] {
            assert_eq!(Grok.launch(&member_launch(&[missing_value.to_owned()], false)).args, plain.args);
        }
    }

    #[test]
    fn the_environment_sets_only_chosen_model_keys_and_enables_status_on_windows() {
        let mut env = Vec::new();
        add_environment(&mut env, Some("model"), None, false, false);
        assert_eq!(config(&env), Some(json!({"models":{"default":"model"}})));
        assert!(!env.iter().any(|(key, _)| key.starts_with("REX_")));
        assert_eq!(env.iter().filter(|(k, v)| k.ends_with("_ENABLED") && v == "0").count(), 10);
        env.clear();
        add_environment(&mut env, None, Some("high"), false, true);
        assert_eq!(config(&env), Some(json!({"models":{"default_reasoning_effort":"high"}})));
        for key in ["REX_SESSION", "REX_BLOCK"] {
            assert!(env.contains(&(key.to_owned(), "cf4".to_owned())));
        }
    }

    #[test]
    fn the_launch_environment_keeps_unrelated_config_and_one_value_per_key() {
        let mut env = [
            ("TERM_PROGRAM", "parent"),
            ("GROK_CONFIG", r#"{"models":{"default":"old","other":42},"features":{"extra":true}}"#),
            ("GROK_MEMORY", "1"),
            ("GROK_MEMORY", "1"),
            ("GROK_CURSOR_MCPS_ENABLED", "1"),
            ("EXTRA", "first"),
            ("EXTRA", "last"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .to_vec();
        add_environment(&mut env, Some("new"), Some("high"), false, false);
        assert_eq!(env.iter().map(|(key, _)| key).collect::<BTreeSet<_>>().len(), env.len());
        assert_eq!(env[0], ("TERM_PROGRAM".into(), "ConsensFlow4".into()));
        assert_eq!(env[1].0, "GROK_CONFIG");
        assert_eq!(env[2].1, "0");
        assert_eq!(env[3].1, "0");
        assert_eq!(env[4], ("EXTRA".into(), "last".into()));
        assert_eq!(
            config(&env),
            Some(json!({
                "models":{"default":"new","default_reasoning_effort":"high","other":42},
                "features":{"extra":true}
            }))
        );
        add_environment(&mut env, None, Some("low"), false, false);
        let settings = config(&env).unwrap();
        assert_eq!(settings["models"]["default"], "new");
        assert_eq!(settings["models"]["default_reasoning_effort"], "low");
    }

    #[test]
    fn non_object_config_and_models_are_replaced_without_losing_other_settings() {
        for bad in ["broken", "null", "[]", "false"] {
            let mut env = vec![("GROK_CONFIG".into(), bad.to_owned())];
            add_environment(&mut env, Some("new"), None, false, false);
            assert_eq!(config(&env), Some(json!({"models":{"default":"new"}})));
        }
        let mut env = vec![
            ("grok_config".into(), r#"{"models":false,"tools":["Shell"]}"#.into()),
            ("rex_session".into(), "old".into()),
        ];
        add_environment(&mut env, Some("new"), None, false, true);
        assert_eq!(config(&env), Some(json!({"models":{"default":"new"},"tools":["Shell"]})));
        assert_eq!(env.iter().filter(|(k, _)| k.eq_ignore_ascii_case("GROK_CONFIG")).count(), 1);
        assert_eq!(env.iter().filter(|(k, _)| k.eq_ignore_ascii_case("REX_SESSION")).count(), 1);
    }

    /// On Windows npm starts it through `grok.cmd`: a new session there is asked to read its role.
    #[test]
    fn a_batch_file_is_given_no_rules_and_the_person_is_told() {
        let member = |via_batch_shim| MemberLaunch {
            conversation: Some(Conversation::New { name: "id" }),
            role_brief: "Your role.\nIts rules.",
            role_boot: Some("Read your role."),
            via_batch_shim,
            ..member_launch(&[], false)
        };
        for via_batch_shim in [false, true] {
            let member = member(via_batch_shim);
            let spec = Grok.launch(&member);
            assert_eq!(spec.briefed, !via_batch_shim);
            assert_eq!(spec.args.iter().any(|arg| arg == "--rules"), !via_batch_shim, "{:?}", spec.args);
            assert_eq!(spec.starts_on("Read your role."), via_batch_shim);
            assert_eq!(spec.args.iter().any(|arg| arg.contains('\n')), !via_batch_shim);
            let warned = Grok.launch_warning(&member);
            assert_eq!(warned.is_some_and(|said| said.contains("grok.exe")), via_batch_shim);
        }
    }

    #[test]
    fn the_brief_must_fit_the_whole_command_line_and_only_a_new_session_can_boot() {
        let name = "example";
        let boot = "Read your role.";
        let own = ["--verbose".to_owned()];
        let launch = |conversation, role_brief| {
            Grok.launch(&MemberLaunch {
                conversation: Some(conversation),
                role_brief,
                role_boot: Some(boot),
                ..member_launch(&own, false)
            })
        };
        let new = Conversation::New { name };
        let base = launch(new, "a");
        let room = crate::ARGV_SAFE_BOUND - crate::argv_bytes(&base.program, &base.args) + 1;
        let fits = "a".repeat(room);
        assert!(launch(new, &fits).briefed);
        let past = "a".repeat(room + 1);
        let spec = launch(new, &past);
        assert!(!spec.briefed && spec.starts_on(boot));
        assert!(!spec.args.iter().any(|a| a == "--rules"));
        let oversized = "a".repeat(crate::ARGV_SAFE_BOUND);
        let resumed = launch(Conversation::TakeUp { name }, &oversized);
        assert!(!resumed.briefed && !resumed.starts_on(boot));
        assert!(!resumed.args.iter().any(|a| a == "--rules"));
    }
}
