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
    Flag { flag: "--plugin-dir <folder>", why: "the project's hooks for standing or task terminals" },
    Flag { flag: "--permission-mode bypassPermissions", why: "prevent unattended permission prompts" },
    Flag { flag: "--session-id <id>", why: "start on the name the board assigned" },
    Flag { flag: "--resume <id>", why: "take up this member's previous session" },
    Flag { flag: "--rules <brief>", why: "give each new session the role brief and the member's own rules" },
    Flag { flag: "--disallowed-tools AskQuestion", why: "keep questions on the board for tasks" },
    Flag { flag: "--deny MCPTool(<server>__*)", why: "exclude competing browser tools for this launch" },
    Flag { flag: "TERM_PROGRAM=ConsensFlow4", why: "identify the terminal to Grok" },
    Flag { flag: "GROK_DISABLE_AUTOUPDATER=1", why: "disable automatic updates for this run" },
    Flag { flag: "GROK_FOLDER_TRUST=0", why: "enable hooks without saving folder trust" },
    Flag { flag: "GROK_CLAUDE_<feature>_ENABLED=0", why: "leave Claude Code integrations out of Grok" },
    Flag { flag: "GROK_CURSOR_<feature>_ENABLED=0", why: "leave Cursor integrations out of Grok" },
    Flag { flag: "GROK_MEMORY=0", why: "keep one session's memory out of the next" },
    Flag { flag: "GROK_PROMPT_SUGGESTIONS=0", why: "skip the extra model call for prompt suggestions" },
    Flag { flag: "GROK_CONFIG=<json>", why: "set model and effort for this launch without writing config.toml" },
    #[cfg(windows)]
    Flag { flag: "REX_SESSION=cf4", why: "enable program status on Windows" },
    #[cfg(windows)]
    Flag { flag: "REX_BLOCK=cf4", why: "enable program status on Windows" },
];

pub struct Grok;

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
                optional: &["--permission-mode", "-m", "--model", "--effort", "--reasoning-effort"],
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
        let (their_rules, own_args) = pick::take_out(&flags, &flags.merged, &self.drop_fixed(&own.rest));
        let mut env = member.agent_env.to_vec();
        add_environment(
            &mut env,
            own.model.as_deref().or(member.model),
            own.effort.as_deref().or(member.effort),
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
        if member.board_only_ask {
            args.extend(["--disallowed-tools".to_owned(), "AskQuestion".to_owned()]);
        }
        for server in caps.grok.deny_servers.iter().collect::<BTreeSet<_>>() {
            args.extend(["--deny".to_owned(), format!("MCPTool({server}__*)")]);
        }
        let boot = member.role_boot.filter(|_| !resumed && !crate::may_hold_a_prompt(&own_args, &["--plugin-dir"]));
        args.extend(own_args);
        let with_rules = crate::argv_bytes(self.program(), &args) + "--rules".len() + rules.len() + 2;
        // `cmd.exe` cannot carry a text of several lines to a batch file.
        let fits = !member.via_batch_shim && !rules.is_empty() && with_rules <= crate::ARGV_SAFE_BOUND;
        if fits {
            args.splice(rules_at..rules_at, ["--rules".to_owned(), rules]);
        }
        let briefed = fits && !member.role_brief.is_empty() && !resumed;
        if let Some(line) = boot.filter(|_| !briefed) {
            args.push(line.to_owned());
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

fn add_environment(env: &mut Vec<(String, String)>, model: Option<&str>, effort: Option<&str>, windows: bool) {
    for (name, value) in [
        ("TERM_PROGRAM", "ConsensFlow4"),
        ("GROK_DISABLE_AUTOUPDATER", "1"),
        ("GROK_FOLDER_TRUST", "0"),
        ("GROK_MEMORY", "0"),
        ("GROK_PROMPT_SUGGESTIONS", "0"),
    ] {
        env.push((name.to_owned(), value.to_owned()));
    }
    for vendor in ["CLAUDE", "CURSOR"] {
        for feature in ["HOOKS", "MCPS", "SKILLS", "RULES", "AGENTS"] {
            env.push((format!("GROK_{vendor}_{feature}_ENABLED"), "0".to_owned()));
        }
    }
    if windows {
        for name in ["REX_SESSION", "REX_BLOCK"] {
            env.push((name.to_owned(), "cf4".to_owned()));
        }
    }
    let mut models = serde_json::Map::new();
    if let Some(model) = model {
        models.insert("default".to_owned(), model.into());
    }
    if let Some(effort) = effort {
        models.insert("default_reasoning_effort".to_owned(), effort.into());
    }
    if !models.is_empty() {
        env.push(("GROK_CONFIG".to_owned(), serde_json::json!({ "models": models }).to_string()));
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
    fn grok_alone_is_not_told_in_an_error_and_opens_no_screen_for_new() {
        for harness in crate::all() {
            let grok = harness.id() == "grok";
            assert_eq!(harness.may_tell_in_error(), !grok, "{}", harness.id());
            let commands: &[&str] = if grok { &["/new", "/clear"] } else { &[] };
            assert_eq!(harness.no_screen_commands(), commands, "{}", harness.id());
        }
    }

    #[test]
    fn new_and_resumed_sessions_carry_the_plugin_rules_and_launch_only_picks() {
        let args =
            ["--rules", "first", "--rules=second", "--trust", "--permission-mode=plan", "--verbose"].map(str::to_owned);
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        for (conversation, flag) in
            [(Conversation::New { name }, "--session-id"), (Conversation::TakeUp { name }, "--resume")]
        {
            for (pre_turn, folder) in [(true, "standing"), (false, "task")] {
                let member = MemberLaunch {
                    conversation: Some(conversation),
                    model: Some("example"),
                    effort: Some("high"),
                    pre_turn,
                    role_brief: "role",
                    role_boot: Some("Read your role."),
                    ..member_launch(&args, !pre_turn)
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
                ];
                if !pre_turn {
                    expected.extend(["--disallowed-tools", "AskQuestion"]);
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
        add_environment(&mut env, Some("model"), None, false);
        assert_eq!(config(&env), Some(json!({"models":{"default":"model"}})));
        assert!(!env.iter().any(|(key, _)| key.starts_with("REX_")));
        assert_eq!(env.iter().filter(|(k, v)| k.ends_with("_ENABLED") && v == "0").count(), 10);
        env.clear();
        add_environment(&mut env, None, Some("high"), true);
        assert_eq!(config(&env), Some(json!({"models":{"default_reasoning_effort":"high"}})));
        for key in ["REX_SESSION", "REX_BLOCK"] {
            assert!(env.contains(&(key.to_owned(), "cf4".to_owned())));
        }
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
