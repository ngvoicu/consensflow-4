//! `agy`, the Antigravity command line.
//!
//! `agy` reports its status when the terminal answers its question, which the host does, and
//! hands its own environment to the commands the agent runs. It has no door of its own, so
//! the board's one line is typed. The member's role text is an always-on rule of a folder of
//! the launch's own, which agy is handed as one more workspace folder (`--add-dir`), so it is
//! in agy's own instructions for this terminal alone; the agent reaches the board by the `cf4`
//! command. It names its own conversation and hands the
//! agent's commands its id, so the board hears the name with the agent's first call, as it
//! does Codex's, and takes the conversation up with `--conversation`.

mod record;
mod stop;
pub mod usage;

pub use stop::{leaves_work_running, stop_answer};

use crate::hook::{self, Asked, Syntax};
use crate::{
    DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchSpec, MemberLaunch,
    ProbeOutcome, StatusSource,
};

const FLAGS: &[Flag] = &[
    Flag { flag: "--disable-memory", why: "when native memory is off, on supported local launches only" },
    Flag { flag: "--model <model>", why: "only when the team member names a model" },
    Flag {
        flag: "--effort <effort>",
        why: "only when the team member's model was picked at an effort: agy's own, for this \
              session (its models carry their effort in their names, so it is rarely given)",
    },
    Flag {
        flag: "--conversation <id>",
        why: "agy's own way to come back to a conversation, when the team member comes back to \
              its own: by the id agy gave it, which the board heard from the agent's first call",
    },
    Flag {
        flag: "--add-dir <launch folder>/role",
        why: "the member's role text, as an always-on rule (`.agents/rules/consensflow-role.md`) \
              that first tells the agent the project's folder it works in, and hooks \
              (`.agents/hooks.json`), in a folder of the launch's own that agy reads as one more \
              workspace folder: in agy's own instructions for this terminal, and nothing written \
              in the project or in agy's own folder. As a turn ends (`Stop`), a hook runs `cf4 \
              session-role --stop`, which has agy go on with it, once, where the model service \
              answered the terminal's own agent with an HTTP 404 (agy tries none again by itself) \
              and no sub-agent or command of the turn's is still at work: nothing is typed or run \
              again, and any other error ends the turn as it did. When the main turn ends without \
              an error but leaves a command, timer, cron job or sub-agent running, the hook tells \
              the board the prompt is open. Messages can reach it while that work runs, and a \
              Switch still waits for the work to finish. When keeping a conversation or \
              for the Chief or Counsel, the hooks also tell the board agy's conversation \
              as a session starts (`SessionStart`) and at each turn's first model call \
              (`PreInvocation`). For the Chief or Counsel, that `PreInvocation` hook runs \
              `cf4 session-role --turn`, which hands the turn what changed of the team since its \
              conversation was last told (the whole team, the first time), and a word to read its \
              role brief first where its session was not given it as it is now, whether the person \
              typed or the board did, as a step injected the way agy 1.5.30's own hooks guide says. \
              For everyone, a `PreInvocation` hook runs `cf4 session-role --mid-turn`, \
              which marks the turn's start without naming a session and says at later model \
              calls how many messages wait. agy 1.6.3 was \
              seen to hand its model the role's rule, the team's news and that notice \
              (`scripts/live/check-agy-hooks.py`, 2026-12-23). Neither hook asks the board \
              anything between turns, so an idle member stays idle. News past what a hook may \
              print (16,000 bytes) is not \
              printed, and on Windows hooks that run cf4 are omitted where its path holds `\"` \
              or `%`: the team is then told with the next inbox read, and a 404 ends the turn. \
              For everyone except the Chief, a separate PreToolUse hook denies ask_question",
    },
    Flag {
        flag: "--dangerously-skip-permissions",
        why: "agy's own mode that approves every tool request, as ConsensFlow 3 starts every team \
              member, so that none waits on a question nobody watches. Always: a --mode among the \
              team member's own arguments is dropped",
    },
    Flag {
        flag: "--settings <launch folder>/settings.json",
        why: "trusts the project's folder and the role's for this launch, named as agy resolves them: agy asks \
              about a folder not in its trustedWorkspaces whatever its permission flag says. \
              Settings given here add to the person's own for the launch, and nothing is saved. \
              agy takes one --settings, the last: the team member's own (inline, or the file it \
              names, read at each launch and never written) is these settings, with the board's \
              folders among their trustedWorkspaces. Where neither they nor the person's own \
              settings.json (read, never written) set artifactReviewPolicy, it is always-proceed, \
              so that no artifact the agent writes waits on a review nobody watches; one they set \
              is left as it is. A file of the launch's own, so that what a settings file of theirs \
              holds is not put on the command line",
    },
    Flag {
        flag: "AGY_CLI_OSC7501=on",
        why: "in the pane's environment: agy reports its status (OSC 7501) from its start, \
              without waiting for the terminal to be asked",
    },
    Flag {
        flag: "AGY_CLI_OSC7501_MESSAGES=",
        why: "in the pane's environment, set empty: the person's own `brief` would leave the \
              question agy waits on out of the status it reports",
    },
    Flag {
        flag: "CF4_SESSION_FROM=ANTIGRAVITY_CONVERSATION_ID",
        why: "in the pane's environment, which agy hands to the agent's commands: tells the \
              cf4 command which variable names agy's conversation, so the board hears it",
    },
    Flag {
        flag: "CF4_ROOT_SESSION_FROM=ANTIGRAVITY_ROOT_CONVERSATION_ID",
        why: "in the pane's environment, as above: tells the cf4 command which variable names the \
              conversation of the terminal's own agent, so that it refuses a sub-agent's (the two \
              differ in one) and the sub-agent does not use the board as the team member",
    },
];

/// The variable `agy` names the agent's conversation in, for the commands the agent runs.
const CONVERSATION_IN_ENV: &str = "ANTIGRAVITY_CONVERSATION_ID";

/// The variable `agy` names the conversation of the terminal's own agent in, for the commands of
/// that agent and of its sub-agents.
const ROOT_CONVERSATION_IN_ENV: &str = "ANTIGRAVITY_ROOT_CONVERSATION_ID";

/// How agy's models are read, as the person could run it.
const MODELS_HOW: &str = "agy models";

/// agy's setting for whether an artifact the agent writes waits for the person's review.
const ARTIFACT_REVIEW: &str = "artifactReviewPolicy";

/// The artifact review under which agy goes on without waiting for the person.
const ALWAYS_PROCEED: &str = "always-proceed";

/// What agy reports once a turn wrote an artifact, whatever its review setting (1.5.32: it reads
/// none to decide it): a permission block at its open prompt, which the next line typed there
/// goes past, the artifact kept.
const APPROVE_PLAN: &str = "Approve plan";

/// The models `text`, what `agy models` printed, lists: one line each, the slug `--model` takes,
/// then a tab (what agy prints) or two spaces (what its docs show), then the label. The effort is
/// part of each slug, so no model here has a choice of effort, and agy marks no default. Fails
/// where it lists none (ConsensFlow 3's reader).
pub(crate) fn models_listed(text: &str, at: i64) -> Result<cf_proto::ModelListing, String> {
    let mut models: Vec<cf_proto::ModelChoice> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some((slug, label)) = line.split_once('\t').or_else(|| line.split_once("  ")) else {
            continue;
        };
        let (slug, label) = (slug.trim(), label.trim());
        if slug.is_empty()
            || label.is_empty()
            || slug.contains(char::is_whitespace)
            || !slug.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '/' | ':'))
            || models.iter().any(|model| model.id == slug)
        {
            continue;
        }
        models.push(cf_proto::ModelChoice::new(slug, label));
    }
    if models.is_empty() {
        return Err("agy lists no model".to_owned());
    }
    Ok(cf_proto::ModelListing::read(models, at, MODELS_HOW))
}

/// Go accepts one or two dashes. A bare boolean flag means true.
fn bool_flag(arg: &str, name: &str) -> Option<bool> {
    let arg = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-'))?;
    let (flag, value) = arg.split_once('=').unwrap_or((arg, "true"));
    (flag == name).then(|| !matches!(value.to_ascii_lowercase().as_str(), "false" | "0" | "f"))
}

/// Go's last boolean flag wins.
fn remote_agent(args: &[String]) -> bool {
    args.iter()
        .take_while(|arg| arg.as_str() != "--")
        .filter_map(|arg| bool_flag(arg, "remote-agent"))
        .last()
        .unwrap_or(false)
}

pub struct Agy;

impl Harness for Agy {
    fn id(&self) -> &'static str {
        "agy"
    }

    fn meta(&self) -> HarnessMeta {
        HarnessMeta {
            id: "agy",
            display_name: "Antigravity",
            program: "agy",
            capabilities: HarnessCapabilities {
                can_generate_images: true,
                can_generate_videos: false,
                supports_mcp: false,
            },
            install: InstallPaths {
                home_dirs: &[&[".local", "bin"]],
                windows_local_dir: Some(&["agy", "bin"]),
                managed_bin_env: None,
            },
            asks_folder_trust: false,
            login_args: &[],
        }
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    /// By `agy --help`: `--conversation`, its aliases `-r` and `--resume`, and `--continue`
    /// (`-c`) say which conversation it is to be in.
    fn conversation_flags(&self) -> crate::pick::ConversationFlags {
        crate::pick::ConversationFlags {
            named: &["--conversation", "-r", "--resume"],
            flags: &["-c", "--continue"],
            ..Default::default()
        }
    }

    /// Clearing or starting a fresh conversation leaves agy at an open prompt in `Idle` without
    /// emitting a status transition or `SessionStart` hook.
    fn no_screen_commands(&self) -> &'static [&'static str] {
        &["/clear", "/new"]
    }

    /// `--model`, `--effort` (`agy --help`).
    /// agy 1.5.28 and later give the conversation's title, which stays as it is, as the line of
    /// their OSC 7501 `working` status (`BUC-04`): it says nothing of what agy is doing.
    fn working_line_is_title(&self) -> bool {
        true
    }

    /// The file a member's own `--settings` names, merged with the launch's (`settings_with`).
    fn own_settings(&self, _env: &crate::HostEnv<'_>, own_args: &[String]) -> Option<std::path::PathBuf> {
        crate::own_settings_file(&self.pick_flags(), own_args)
    }

    fn launch_warning(&self, member: &MemberLaunch<'_>) -> Option<String> {
        unwritable_hooks(member.cf4, cfg!(windows))
    }

    /// Its `settings.json`, under the profile folder on Windows and the home elsewhere: where
    /// agy 1.5.32 reads it, `ANTIGRAVITY_APP_DATA_DIR` or not (its log, 2026-12-16). What it says
    /// of the artifact review is not said over ([`review_policy`]).
    fn global_settings(&self, env: &crate::HostEnv<'_>) -> Option<std::path::PathBuf> {
        Some(env.profile_or_home().join(".gemini").join("antigravity-cli").join("settings.json"))
    }

    /// The role's rule, in the folder of the launch's own handed as an extra workspace folder.
    fn role_file(&self, launch_dir: &std::path::Path, cwd: &std::path::Path, role_brief: &str) -> crate::LaunchFile {
        crate::LaunchFile {
            path: role_folder(launch_dir).join(".agents").join("rules").join("consensflow-role.md"),
            contents: rule_text(cwd, role_brief),
        }
    }

    fn pick_flags(&self) -> crate::pick::PickFlags {
        crate::pick::PickFlags {
            model: &["--model"],
            effort: &["--effort"],
            fixed: crate::pick::Options {
                valued: &["--mode"],
                flags: &["--dangerously-skip-permissions"],
                ..Default::default()
            },
            // agy reads one `--settings` of a launch, the last: theirs is merged with the
            // board's (`settings_with`).
            merged: crate::pick::Options { valued: &["--settings"], ..Default::default() },
            ..Default::default()
        }
    }
    /// `agy models`: signed out, it fails ("Please sign in to view available models").
    fn model_read(&self, _place: &crate::models::ReadPlace<'_>) -> Option<crate::models::ModelRead> {
        Some(crate::models::ModelRead {
            program: "agy".to_owned(),
            args: vec!["models".to_owned()],
            env: Vec::new(),
            cwd: None,
            pre_dirs: Vec::new(),
            pre_steps: Vec::new(),
            post_read_files: Vec::new(),
            bound_ms: cf_proto::models::LISTING_TIMEOUT_MS,
            how: MODELS_HOW,
            exchange: Box::new(crate::models::Whole::new(1 << 20, MODELS_HOW, models_listed)),
        })
    }

    /// Its transcript, as ConsensFlow 3 finds and reads it ([`record`]).
    fn record_at(&self, place: &crate::record::RecordPlace<'_>, name: &str) -> Result<crate::record::RecordAt, String> {
        record::at(place, name)
    }

    fn record_entries(&self, text: &str) -> Vec<crate::record::Entry> {
        record::entries(text)
    }

    fn record_last_used(&self, text: &str) -> Option<crate::record::LastUsed> {
        record::last_used(text)
    }

    fn record_refusal(&self, text: &str) -> Option<crate::record::Refusal> {
        record::refusal(text)
    }
    fn record_turn_error(&self, text: &str) -> Option<crate::record::TurnError> {
        record::turn_error(text)
    }
    /// `agy usage --json`, its buckets read for the model's family ([`usage`]).
    fn quota_reset_probe(&self) -> Option<crate::QuotaResetProbe> {
        Some(crate::QuotaResetProbe { args: &["usage", "--json"], parse: usage::quota_resets_at })
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        self.launch_with_capabilities(member, &crate::capabilities::LaunchCapabilities::default())
    }

    fn launch_with_capabilities(
        &self,
        member: &MemberLaunch<'_>,
        caps: &crate::capabilities::LaunchCapabilities,
    ) -> LaunchSpec {
        self.launch_on_installed(member, caps, &|| None, &|_| ProbeOutcome::Unknown)
    }

    fn launch_on_installed(
        &self,
        member: &MemberLaunch<'_>,
        caps: &crate::capabilities::LaunchCapabilities,
        _version: &dyn Fn() -> Option<String>,
        accepts: &dyn Fn(&[&str]) -> ProbeOutcome,
    ) -> LaunchSpec {
        let mut args = Vec::new();
        if let Some(model) = member.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        // agy's effort "for the current CLI session".
        if let Some(effort) = member.effort {
            args.extend(["--effort".to_owned(), effort.to_owned()]);
        }
        let mut env = member.agent_env.to_vec();
        // Its status from the start, each of its messages whole.
        env.push(("AGY_CLI_OSC7501".to_owned(), "on".to_owned()));
        env.push(("AGY_CLI_OSC7501_MESSAGES".to_owned(), String::new()));
        // Whose command a `cf4` of this terminal is, whether its conversation is kept or not.
        env.push(("CF4_SESSION_FROM".to_owned(), CONVERSATION_IN_ENV.to_owned()));
        env.push(("CF4_ROOT_SESSION_FROM".to_owned(), ROOT_CONVERSATION_IN_ENV.to_owned()));
        // Kept where the board asks for it: a new one is named by agy, and heard from the
        // agent; one to come back to is taken up by the id it was heard by.
        let conversation = match member.conversation {
            None => crate::Named::NotKept,
            Some(conversation) => {
                if let crate::Conversation::TakeUp { name } | crate::Conversation::TakeUpFile { name, .. } =
                    conversation
                {
                    args.push("--conversation".to_owned());
                    args.push(name.to_owned());
                }
                crate::Named::FromTheAgent
            }
        };
        // The role's rule, in a folder of the launch's own handed as an extra workspace folder.
        // agy then lists that folder among its workspaces before the one it was started in, and
        // may start a command in it (seen live, agy 1.5.26): the rule names the project's folder
        // first. `cwd` itself is not handed again.
        let role = role_folder(member.launch_dir);
        args.extend(["--add-dir".to_owned(), role.to_string_lossy().into_owned()]);
        let trusted_dirs = vec![member.cwd.to_string_lossy().into_owned(), role.to_string_lossy().into_owned()];
        // Without asking first, in the project's folder trusted for this launch, always: a
        // member's own mode is dropped before the launch (`pick_flags`), and its own settings
        // are merged with the launch's (`settings_with`), in a file of the launch's own: what a
        // settings file of theirs holds is not put on the command line.
        args.push("--dangerously-skip-permissions".to_owned());
        let (theirs, mut own_args) = crate::own_settings_arg(&self.pick_flags(), member.args);
        // Theirs as the object they are: an empty one where they gave none. Given and not
        // readable as one, they are not passed on, and what review they set is not known.
        let theirs = match theirs {
            None => Some(serde_json::Map::new()),
            Some(value) => crate::own_settings_object(&value, member.own_settings),
        };
        let (theirs, policy) = match theirs {
            Some(mut theirs) => {
                let policy = review_policy(&mut theirs, member.global_settings);
                (theirs, policy)
            }
            None => (serde_json::Map::new(), None),
        };
        let settings = member.launch_dir.join("settings.json");
        args.extend(["--settings".to_owned(), settings.to_string_lossy().into_owned()]);
        if !member.native_memory_enabled {
            // Drop conflicting values, keeping the member's own suppression unless
            // this launch supplies it. A timeout must not remove their flag.
            let add = !remote_agent(&own_args) && accepts(&["--disable-memory", "help"]) == ProbeOutcome::Supported;
            let mut options = true;
            own_args.retain(|arg| {
                options &= arg != "--";
                !options || bool_flag(arg, "disable-memory").is_none_or(|disabled| disabled && !add)
            });
            if add {
                args.push("--disable-memory".to_owned());
            }
        }
        args.extend(own_args);

        let mut files = vec![
            self.role_file(member.launch_dir, member.cwd, member.role_brief),
            crate::LaunchFile { path: settings, contents: settings_with(theirs, trusted_dirs) },
        ];
        let deny_browser_cmd = if caps.agy.deny_browser_subagent {
            let script_path = member.launch_dir.join(deny_browser_hook_filename(cfg!(windows)));
            if let Some(cmd) = deny_browser_hook_command(&script_path, cfg!(windows)) {
                files.push(crate::LaunchFile {
                    path: script_path,
                    contents: deny_browser_hook_script(cfg!(windows)).to_owned(),
                });
                Some(cmd)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(contents) = hooks_json(member, cfg!(windows), deny_browser_cmd.as_deref()) {
            files.push(crate::LaunchFile { path: role.join(".agents").join("hooks.json"), contents });
        }

        LaunchSpec {
            conversation,
            program: "agy".to_owned(),
            args,
            env,
            files,
            door: DeliveryDoor::TypedLine { enter_after_ms: 300 },
            // Starting, `agy` completes OAuth/model-config init asynchronously right after the
            // banner appears; a 1.5s settle window avoids typing inbox lines into an unready backend.
            // Under `always-proceed` the block it reports once a turn wrote an artifact waits on
            // nobody: the next line typed goes past it (agy 1.5.32, probed 2026-12-16).
            status: StatusSource {
                settle_ms: 1_500,
                first_turn_within_ms: 0,
                passive_permission_block: (policy.as_deref() == Some(ALWAYS_PROCEED)).then_some(APPROVE_PLAN),
            },
            briefed: true,
            // Unified last reply from agy's transcript, falling back to the OSC 7501 status line
            // when the conversation id is not yet known on turn 1 (`ARCH-14`, `ARCH-16`).
        }
    }
}

/// The artifact review a launch's session runs under, as agy reads it: the member's own
/// `--settings` (`settings`, the launch's to be) over the person's `settings.json` (`person`).
/// Where neither sets it, the launch's settings set `always-proceed`. None where it is not known:
/// the person's file could not be read as settings (agy then runs on its defaults, which wait),
/// and the launch sets none; or it is set to no string agy takes. (Where the member's own could
/// not be read, it is not known either: the launch does not ask this.)
fn review_policy(
    settings: &mut serde_json::Map<String, serde_json::Value>,
    person: crate::OwnSettings<'_>,
) -> Option<String> {
    let set = |policy: &serde_json::Value| policy.as_str().map(str::to_owned);
    if let Some(policy) = settings.get(ARTIFACT_REVIEW) {
        return set(policy);
    }
    if let Some(policy) = crate::session_role::own_object(person, false)?.get(ARTIFACT_REVIEW) {
        return set(policy);
    }
    settings.insert(ARTIFACT_REVIEW.to_owned(), ALWAYS_PROCEED.into());
    Some(ALWAYS_PROCEED.to_owned())
}

/// The settings of a launch: a member's own (`theirs`; agy reads one `--settings` of a launch,
/// the last, 1.5.30), with the launch's folders among their trusted workspaces.
fn settings_with(theirs: serde_json::Map<String, serde_json::Value>, trusted_dirs: Vec<String>) -> String {
    let mut settings = theirs;
    let mut trusted: Vec<serde_json::Value> = trusted_dirs.into_iter().map(serde_json::Value::from).collect();
    if let Some(serde_json::Value::Array(their_trusted)) = settings.remove("trustedWorkspaces") {
        for dir in their_trusted {
            if !trusted.contains(&dir) {
                trusted.push(dir);
            }
        }
    }
    settings.insert("trustedWorkspaces".to_owned(), trusted.into());
    serde_json::Value::Object(settings).to_string()
}

/// The folder of the launch's own that agy is handed beside the project's.
fn role_folder(launch_dir: &std::path::Path) -> std::path::PathBuf {
    launch_dir.join("role")
}

/// The role's rule: always on, as agy reads a rule's front matter. It says first where the agent
/// works: agy may start a command in the role's own folder, which it lists before the project's.
fn rule_text(cwd: &std::path::Path, role_brief: &str) -> String {
    format!(
        "---\ntrigger: always_on\ndescription: \"This team member's role on the ConsensFlow board\"\n---\n\n\
         You work in `{}`: run every command there (`cd` into it first, or give whole paths), because agy may \
         start a command in another folder.\n\nPrefer not to use `schedule` to monitor or poll the board unless explicitly \
         asked or investigating a problem; whenever you set a standing recurring `schedule` cron, pass `IsDaemon: true` \
         so agy still returns to idle between ticks instead of blocking inbox wake-ups.\n\n{role_brief}\n",
        cwd.display()
    )
}

/// How long agy lets each of the board's hooks run, in seconds (matches ConsensFlow 3).
const HOOK_SECONDS: u32 = 10;

/// The matcher identifies the tool, so the hook needs neither the event nor a script file.
fn deny_ask_hook_command(windows: bool) -> String {
    let reason = "Do not use ask_question in this terminal; use the board or reply in plain text.";
    if windows {
        // Avoid nested double quotes when the whole command is passed as one argument to cmd.exe /c.
        format!(
            "powershell.exe -NoProfile -NonInteractive -Command \
             $reply=[ordered]@{{decision='deny';reason='{reason}'}}; ConvertTo-Json -Compress -InputObject $reply"
        )
    } else {
        format!(r#"printf '%s\n' '{{"decision":"deny","reason":"{reason}"}}'"#)
    }
}

/// Reason returned by Antigravity's launch-scoped `PreToolUse` deny hook when Browser Use is
/// managed by ConsensFlow (`eval-bcu-06.md` §2.3).
pub const DENY_BROWSER_HOOK_REASON: &str = "Browser Use is managed by ConsensFlow on this host.";

/// Reason returned by Antigravity's launch-scoped `PreToolUse` deny hook when verification fails
/// closed (missing/failing interpreter, empty stdin, or unparseable/ambiguous JSON payload).
pub const DENY_BROWSER_HOOK_FAIL_CLOSED_REASON: &str =
    "Browser Use is managed by ConsensFlow on this host (hook verification failed closed).";

/// Whether `dir` cannot host Antigravity's `PreToolUse` deny hook command safely on `windows`
/// (`cmd.exe` expands `%VAR%` and double quotes break `-File "<path>"`).
pub fn hook_path_unsupported(dir: &std::path::Path, windows: bool) -> bool {
    windows && dir.to_string_lossy().contains(['"', '%'])
}

/// Why no hook of a launch can run the `cf4` at `cf4` ([`hook_path_unsupported`]).
fn unwritable_hooks(cf4: &std::path::Path, windows: bool) -> Option<String> {
    hook_path_unsupported(cf4, windows).then(|| {
        crate::without_hooks(
            "ConsensFlow is installed in a folder with a % or a \" in its name, which Windows does not let a hook \
             name. Install it in another folder.",
        )
    })
}

/// Filename of the launch-scoped Antigravity browser-subagent deny hook script inside `launch_dir`.
pub fn deny_browser_hook_filename(windows: bool) -> &'static str {
    if windows {
        "cf4-deny-browser.ps1"
    } else {
        "cf4-deny-browser.sh"
    }
}

/// Cross-platform script content for Antigravity's `PreToolUse` deny hook matching `invoke_subagent`.
/// Fails closed on any interpreter error, missing runtime, or unparseable/ambiguous payload, and
/// only exits 0 with empty stdout (allow) when stdin positively parses as valid JSON whose target
/// subagent/tool is confirmed NOT `browser`.
pub fn deny_browser_hook_script(windows: bool) -> &'static str {
    if windows {
        DENY_BROWSER_HOOK_PS1
    } else {
        DENY_BROWSER_HOOK_SH
    }
}

/// Shell command invoking `script_path` via its platform interpreter (requiring only `0o600` read
/// permissions on Unix so `launch_files::write_file` needs no `+x` bit).
pub fn deny_browser_hook_command(script_path: &std::path::Path, windows: bool) -> Option<String> {
    let raw = script_path.to_string_lossy();
    if windows {
        if hook_path_unsupported(script_path, true) {
            return None;
        }
        Some(format!("powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{raw}\""))
    } else {
        Some(format!("/bin/sh {}", crate::sh_quoted(&raw)))
    }
}

const DENY_BROWSER_HOOK_SH: &str = r#"#!/bin/sh
# Read stdin directly in the interpreter. Shell variables cannot preserve NUL bytes.
unset NODE_OPTIONS NODE_PATH
if command -v node >/dev/null 2>&1; then
  OUT=$(node -e '
const fs = require("fs");
const { TextDecoder } = require("util");
function invalid() { throw new Error("Invalid hook event"); }

// Decode each key before inserting it. JSON.parse on an entire object drops duplicates.
// Only objects and strings affect routing. Validate every other value and retain it as null.
function parse(raw) {
  const lexer = /[ \t\r\n]*("(?:[^"\\\x00-\x1f]|\\(?:["\\/bfnrt]|u[0-9a-fA-F]{4}))*"|true|false|null|-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?|[{}\[\],:]|$)/y;
  let token;
  function next() {
    const match = lexer.exec(raw);
    if (!match) invalid();
    token = match[1];
  }
  function take(expected) {
    if (token !== expected) return false;
    next();
    return true;
  }
  function string() {
    if (token[0] !== "\"") invalid();
    const text = JSON.parse(token);
    next();
    return text;
  }
  function value(depth) {
    if (depth > 128 && (token === "{" || token === "[")) invalid();
    if (take("{")) {
      const obj = Object.create(null);
      if (take("}")) return obj;
      do {
        const key = string();
        if (key in obj || !take(":")) invalid();
        obj[key] = value(depth + 1);
      } while (take(","));
      if (!take("}")) invalid();
      return obj;
    }
    if (take("[")) {
      if (take("]")) return null;
      do { value(depth + 1); } while (take(","));
      if (!take("]")) invalid();
      return null;
    }
    if (token[0] === "\"") return string();
    if (!token || [",", ":", "}", "]"].includes(token)) invalid();
    next();
    return null;
  }
  next();
  const ev = value(1);
  if (token !== "") invalid();
  return ev;
}

const names = ["name", "tool_name", "toolName", "tool"];
const inputs = ["args", "tool_input", "toolInput", "input"];
const kinds = ["TypeName", "typeName", "type_name", "subagent_type", "subagentType", "agent_type", "agentType", "type"];
const isObject = x => x !== null && typeof x === "object";
const present = (obj, keys) => keys.filter(k => k in obj);
const normalize = x => typeof x === "string" ? x.replace(/^[ \t\r\n]+|[ \t\r\n]+$/g, "").toLowerCase() : "";
function decision(ev) {
  if (!isObject(ev)) invalid();
  const calls = present(ev, ["toolCall", "tool_call"]);
  if (calls.length > 1 || (calls.length && present(ev, [...names, ...inputs, ...kinds]).length)) invalid();
  const tc = calls.length ? ev[calls[0]] : ev;
  if (!isObject(tc)) invalid();
  const nameKeys = present(tc, names);
  const inputKeys = present(tc, inputs);
  if (nameKeys.length > 1 || inputKeys.length > 1) invalid();
  if ((calls.length || inputKeys.length) && present(tc, kinds).length) invalid();
  const tool = nameKeys.length ? normalize(tc[nameKeys[0]]) : "";
  if (!tool && (calls.length || nameKeys.length)) invalid();

  const args = inputKeys.length ? tc[inputKeys[0]] : tc;
  const targets = isObject(args) ? present(args, kinds).map(k => normalize(args[k])) : [];
  if (targets.includes("browser")) return "DENY";
  if (targets.length > 1) invalid();
  if (tool && tool !== "invoke_subagent") return "ALLOW";
  if (!targets[0]) invalid();
  return "ALLOW";
}
const raw = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(fs.readFileSync(0));
console.log(decision(parse(raw)));
' 2>/dev/null) || OUT=
elif command -v python3 >/dev/null 2>&1; then
  OUT=$(python3 -I -c '
import json, sys

def invalid(*_):
    raise ValueError("Invalid hook event")

def unique_object(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        invalid()
    return obj

def check_depth(value, depth=1):
    if not isinstance(value, (list, dict)):
        return
    if depth > 128:
        invalid()
    for item in value.values() if isinstance(value, dict) else value:
        check_depth(item, depth + 1)

names = ("name", "tool_name", "toolName", "tool")
inputs = ("args", "tool_input", "toolInput", "input")
kinds = ("TypeName", "typeName", "type_name", "subagent_type", "subagentType", "agent_type", "agentType", "type")

def present(obj, keys):
    return [k for k in keys if k in obj]

def normalize(x):
    return x.strip(" \t\r\n").lower() if isinstance(x, str) else ""

def decision(ev):
    if not isinstance(ev, dict):
        invalid()
    calls = present(ev, ("toolCall", "tool_call"))
    if len(calls) > 1 or (calls and present(ev, names + inputs + kinds)):
        invalid()
    tc = ev[calls[0]] if calls else ev
    if not isinstance(tc, dict):
        invalid()
    name_keys = present(tc, names)
    input_keys = present(tc, inputs)
    if len(name_keys) > 1 or len(input_keys) > 1:
        invalid()
    if (calls or input_keys) and present(tc, kinds):
        invalid()
    tool = normalize(tc[name_keys[0]]) if name_keys else ""
    if not tool and (calls or name_keys):
        invalid()

    args = tc[input_keys[0]] if input_keys else tc
    targets = [normalize(args[k]) for k in present(args, kinds)] if isinstance(args, dict) else []
    if "browser" in targets:
        return "DENY"
    if len(targets) > 1:
        invalid()
    if tool and tool != "invoke_subagent":
        return "ALLOW"
    if not targets or not targets[0]:
        invalid()
    return "ALLOW"

raw = sys.stdin.buffer.read().decode("utf-8")
event = json.loads(raw, object_pairs_hook=unique_object, parse_constant=invalid,
                   parse_int=lambda _: None, parse_float=lambda _: None)
check_depth(event)
print(decision(event))
' 2>/dev/null) || OUT=
else
  OUT=
fi
case "$OUT" in
  ALLOW) ;;
  DENY) printf '%s\n' '{"decision":"deny","reason":"Browser Use is managed by ConsensFlow on this host."}' ;;
  *) printf '%s\n' '{"decision":"deny","reason":"Browser Use is managed by ConsensFlow on this host (hook verification failed closed)."}' ;;
esac
exit 0
"#;

const DENY_BROWSER_HOOK_PS1: &str = r#"$ErrorActionPreference = 'Stop'
$deny = '{"decision":"deny","reason":"Browser Use is managed by ConsensFlow on this host."}'
$failClosed = '{"decision":"deny","reason":"Browser Use is managed by ConsensFlow on this host (hook verification failed closed)."}'

# Windows PowerShell 5.1 and pwsh must accept the same JSON. Match only at the
# cursor, and validate escape sequences before unescaping a string.
$lexer = [regex]::new('\G[ \t\r\n]*("(?:[^"\\\x00-\x1f]|\\(?:["\\/bfnrt]|u[0-9a-fA-F]{4}))*"|true|false|null|-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?|[{}\[\],:]|\z)')
function Move-JsonToken {
    $match = $lexer.Match($raw, $script:offset)
    if (-not $match.Success) { throw 'Invalid JSON token' }
    $script:token = $match.Groups[1].Value
    $script:offset += $match.Length
}
function Take-JsonToken($expected) {
    if (-not $token.Equals($expected)) { return $false }
    Move-JsonToken
    return $true
}
function Read-JsonString {
    if ($token[0] -ne '"') { throw 'Expected JSON string' }
    $text = [regex]::Unescape($token.Substring(1, $token.Length - 2))
    Move-JsonToken
    return $text
}
function Read-JsonValue([int]$depth) {
    if ($depth -gt 128 -and $token -in @('{', '[')) { throw 'JSON too deep' }
    if (Take-JsonToken '{') {
        # Add rejects duplicate decoded keys, including inside arrays.
        $obj = [hashtable]::new([StringComparer]::Ordinal)
        if (Take-JsonToken '}') { return $obj }
        do {
            $key = Read-JsonString
            if (-not (Take-JsonToken ':')) { throw 'Expected colon' }
            $value = Read-JsonValue ($depth + 1)
            $obj.Add($key, $value)
        } while (Take-JsonToken ',')
        if (-not (Take-JsonToken '}')) { throw 'Expected end of object' }
        return $obj
    }
    # Only objects and strings affect routing. Validate everything else as well.
    if (Take-JsonToken '[') {
        if (Take-JsonToken ']') { return $null }
        do {
            $null = Read-JsonValue ($depth + 1)
        } while (Take-JsonToken ',')
        if (-not (Take-JsonToken ']')) { throw 'Expected end of array' }
        return $null
    }
    if ($token[0] -eq '"') { return Read-JsonString }
    if (-not $token.Length -or $token -in @(',', ':', '}', ']')) { throw 'Expected JSON value' }
    Move-JsonToken
    return $null
}

function Get-Fields($obj, $keys) {
    foreach ($key in $keys) {
        if ($obj.ContainsKey($key)) { $key }
    }
}
function Normalize-Field($value) {
    if ($value -isnot [string]) { return '' }
    return $value.Trim([char[]]@(32, 9, 13, 10)).ToLowerInvariant()
}
function Get-Decision($ev) {
    $names = @('name', 'tool_name', 'toolName', 'tool')
    $inputs = @('args', 'tool_input', 'toolInput', 'input')
    $kinds = @('TypeName', 'typeName', 'type_name', 'subagent_type', 'subagentType', 'agent_type', 'agentType', 'type')
    if ($ev -isnot [hashtable]) { return $failClosed }
    $calls = @(Get-Fields $ev @('toolCall', 'tool_call'))
    $tc = $ev
    if ($calls.Count) {
        if ($calls.Count -gt 1 -or (Get-Fields $ev ($names + $inputs + $kinds))) { return $failClosed }
        $tc = $ev[$calls[0]]
    }
    if ($tc -isnot [hashtable]) { return $failClosed }
    $nameKeys = @(Get-Fields $tc $names)
    $inputKeys = @(Get-Fields $tc $inputs)
    if ($nameKeys.Count -gt 1 -or $inputKeys.Count -gt 1) { return $failClosed }
    if (($calls.Count -or $inputKeys.Count) -and (Get-Fields $tc $kinds)) { return $failClosed }
    $tool = ''
    if ($nameKeys.Count) { $tool = Normalize-Field $tc[$nameKeys[0]] }
    if (-not $tool.Length -and ($calls.Count -or $nameKeys.Count)) { return $failClosed }
    $payload = $tc
    if ($inputKeys.Count) { $payload = $tc[$inputKeys[0]] }
    $kindKeys = @()
    if ($payload -is [hashtable]) { $kindKeys = @(Get-Fields $payload $kinds) }
    foreach ($key in $kindKeys) {
        $kind = Normalize-Field $payload[$key]
        if ($kind.Equals('browser')) { return $deny }
    }
    if ($kindKeys.Count -gt 1) { return $failClosed }
    if ($tool.Length -and -not $tool.Equals('invoke_subagent')) { return }
    if ($kindKeys.Count -ne 1 -or -not $kind.Length) { return $failClosed }
}

try {
    $utf8 = [System.Text.UTF8Encoding]::new($false, $true)
    # Decode the entire buffer so .NET Framework rejects a truncated final sequence.
    $ms = [System.IO.MemoryStream]::new()
    [Console]::OpenStandardInput().CopyTo($ms)
    $raw = $utf8.GetString($ms.ToArray())
    $offset = 0
    Move-JsonToken
    $ev = Read-JsonValue 1
    if ($token.Length) { throw 'Unexpected trailing JSON' }
    Get-Decision $ev
} catch {
    Write-Output $failClosed
}
exit 0
"#;

/// Per-launch `.agents/hooks.json` in `<launch>/role`. Every launch runs `cf4 session-role --stop`
/// on `Stop` to retry a model service 404 once ([`stop_answer`], `ITR-04`) or report an open
/// prompt with background work ([`leaves_work_running`]). For a standing seat or kept conversation,
/// `--quiet` on `SessionStart` tells the board agy's `conversation_id` at launch and again on `/new`.
/// The first `PreInvocation` of each turn repeats it with `--turn` for standing seats or `--quiet`
/// for kept task conversations. `--mid-turn` marks the first call even without `--quiet` and asks
/// what waits on later calls ([`hook::of_turns`]). Separate `PreToolUse` groups guard
/// `invoke_subagent` for managed browsing and `ask_question` for everyone except the Chief.
/// Never writes to `~/.gemini` or the project's own `.agents`.
fn hooks_json(member: &MemberLaunch<'_>, windows: bool, deny_browser_cmd: Option<&str>) -> Option<String> {
    let syntax = if windows { Syntax::Cmd } else { Syntax::Posix };
    let quiet = (member.conversation.is_some() || member.pre_turn).then_some(Asked::Quiet);
    let turns = hook::of_turns(member).iter().map(|&(_, asked)| asked);
    let before_a_model_call = quiet.filter(|_| !member.pre_turn).into_iter().chain(turns);
    let mut hooks = serde_json::Map::new();
    let handler = |command: &str| serde_json::json!({ "type": "command", "command": command, "timeout": HOOK_SECONDS });
    // agy's own hooks guide: each of these events takes its handlers in a flat list.
    for (event, asked) in [
        ("Stop", vec![Asked::Stop]),
        ("SessionStart", quiet.into_iter().collect()),
        ("PreInvocation", before_a_model_call.collect()),
    ] {
        let handlers: Vec<_> = asked
            .into_iter()
            .filter_map(|asked| syntax.command(member.cf4, asked))
            .map(|command| handler(&command))
            .collect();
        if !handlers.is_empty() {
            hooks.insert(event.to_owned(), handlers.into());
        }
    }
    let group = |matcher: &str, command: &str| serde_json::json!({ "matcher": matcher, "hooks": [handler(command)] });
    let mut groups = Vec::new();
    if let Some(command) = deny_browser_cmd {
        groups.push(group("invoke_subagent", command));
    }
    if member.board_only_ask {
        groups.push(group("^ask_question$", &deny_ask_hook_command(windows)));
    }
    if !groups.is_empty() {
        hooks.insert("PreToolUse".to_owned(), groups.into());
    }
    if hooks.is_empty() {
        return None;
    }
    serde_json::to_string_pretty(&serde_json::json!({ "consensflow": hooks })).ok()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    /// `transcript_full.jsonl` in the conversation's brain folder: under the home, and on
    /// Windows under the profile folder, which agy keeps its folders in there.
    #[test]
    fn its_record_is_the_transcript_in_the_conversations_brain_folder() {
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        let file = |home: &str| {
            crate::record::RecordAt::File(
                Path::new(home)
                    .join(".gemini/antigravity-cli/brain")
                    .join(name)
                    .join(".system_generated/logs/transcript_full.jsonl"),
            )
        };
        let home = Path::new("/made/up/home");
        let default_place = crate::record::RecordPlace {
            env: crate::HostEnv::empty(home).with_windows(false),
            cwd: Path::new("/made/up/project"),
            launch_dir: None,
        };
        assert_eq!(Agy.record_at(&default_place, name), Ok(file("/made/up/home")));
        let profile = Path::new("/made/up/profile");
        let lookup = |k: &str| (k == "USERPROFILE").then(|| profile.to_path_buf());
        let win_place = crate::record::RecordPlace {
            env: crate::HostEnv::new(home, &lookup).with_windows(true),
            cwd: Path::new("/made/up/project"),
            launch_dir: None,
        };
        assert_eq!(Agy.record_at(&win_place, name), Ok(file("/made/up/profile")));
        assert!(Agy.record_at(&default_place, "../x").is_err());
        // Its data folder where `ANTIGRAVITY_APP_DATA_DIR` names one, on every system.
        let data = Path::new("/made/up/agy-data");
        let lookup = |k: &str| (k == "ANTIGRAVITY_APP_DATA_DIR").then(|| data.to_path_buf());
        for windows in [false, true] {
            let place = crate::record::RecordPlace {
                env: crate::HostEnv::new(home, &lookup).with_windows(windows),
                cwd: Path::new("/made/up/project"),
                launch_dir: None,
            };
            assert_eq!(
                Agy.record_at(&place, name),
                Ok(crate::record::RecordAt::File(
                    data.join("brain").join(name).join(".system_generated/logs/transcript_full.jsonl")
                ))
            );
        }
    }

    /// What agy wrote (`agy.jsonl`): person's `<USER_REQUEST>`, model's reasoning (`Who::Reasoning`),
    /// model's reply (`Who::Agent`), last used model, and no false refusal for stream interruptions.
    #[test]
    fn its_record_tells_the_persons_words_and_the_models() {
        use crate::record::Who;
        let text = include_str!("../../tests/fixtures/records/agy.jsonl");
        let all = Agy.record_entries(text);
        let words: Vec<(Who, String)> = all
            .iter()
            .filter(|e| matches!(e.who, Who::Person | Who::Agent))
            .map(|entry| (entry.who, entry.text.clone()))
            .collect();
        assert_eq!(words.len(), 3, "{words:?}");
        assert_eq!(words[0].0, Who::Person);
        assert!(words[0].1.starts_with("Write the numbers from 1 to 300"), "{words:?}");
        assert!(!words[0].1.contains("USER_REQUEST") && !words[0].1.contains("METADATA"), "{words:?}");
        assert_eq!(
            words[1..],
            [(Who::Person, "Reply with exactly the word: after".to_owned()), (Who::Agent, "after".to_owned())]
        );
        assert_eq!(all.iter().filter(|e| e.who == Who::Reasoning).count(), 2);
        assert!(all.iter().all(|entry| entry.at_ms.is_some()));
        let used = Agy.record_last_used(text).expect("last model read from agy transcript");
        assert_eq!(used.model, "gpt-oss-120b-medium");
        assert!(!used.by_harness);
        // "The stream was interrupted" is not a quota/credit refusal.
        assert_eq!(Agy.record_refusal(text), None);
    }

    /// A step said again as it goes on is replaced cleanly; reasoning, text, and tool calls are
    /// each emitted with their `Who` kind; quota/credit `ERROR_MESSAGE` lines are detected as refusals.
    #[test]
    fn a_step_said_again_is_one_and_emits_reasoning_words_tools_and_refusals() {
        use crate::record::{Refused, Who};
        let line = |step: u64, status: &str, content: &str, calls: bool| {
            let mut value = serde_json::json!({
                "step_index": step, "source": "MODEL", "type": "PLANNER_RESPONSE", "status": status,
                "created_at": "2026-12-03T10:00:00Z", "content": content, "thinking": "checking directory",
            });
            if calls {
                value["tool_calls"] = serde_json::json!([{ "name": "run_command", "args": { "CommandLine": "ls" } }]);
            }
            value.to_string()
        };
        let text = [
            line(1, "RUNNING", "Looking", true),
            line(1, "DONE", "Looking at the folder.", true),
            line(2, "DONE", "Done.", false),
        ]
        .join("\n");
        let entries = Agy.record_entries(&text);
        let agent_words: Vec<&str> = entries.iter().filter(|e| e.who == Who::Agent).map(|e| e.text.as_str()).collect();
        assert_eq!(agent_words, ["Looking at the folder.", "Done."]);
        let tools: Vec<&str> = entries.iter().filter(|e| e.who == Who::Tool).map(|e| e.text.as_str()).collect();
        assert_eq!(tools, ["run_command CommandLine: ls"]);
        let reasoning: Vec<&str> =
            entries.iter().filter(|e| e.who == Who::Reasoning).map(|e| e.text.as_str()).collect();
        assert_eq!(reasoning, ["checking directory", "checking directory"]);

        let quota = serde_json::json!({
            "step_index": 3, "source": "SYSTEM", "type": "ERROR_MESSAGE", "status": "DONE",
            "created_at": "2026-12-03T10:00:05Z",
            "error": "Resource exhausted: 429 rate limit exceeded for quota",
        })
        .to_string();
        let refusal = Agy.record_refusal(&format!("{text}\n{quota}")).expect("quota refusal");
        assert_eq!(refusal.refused, Refused::Rate);
        assert!(refusal.said.contains("429"));
    }

    /// An `ERROR_MESSAGE` that is no refusal is the error the turn ended in, as it was said;
    /// a refusal stands over a later one of the same turn's that is none; the person's next
    /// message or a step of the model's that says something clears it.
    #[test]
    fn an_error_message_is_the_turn_error_until_the_person_or_the_model_goes_on() {
        use crate::record::Refused;
        let step = |index: u64, kind: &str, fields: serde_json::Value| {
            let mut value =
                serde_json::json!({"step_index": index, "type": kind, "created_at": "2026-12-03T10:00:05Z"});
            value.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
            value.to_string()
        };
        let user = step(1, "USER_INPUT", serde_json::json!({"content": "<USER_REQUEST>go on</USER_REQUEST>"}));
        let broke = step(
            2,
            "ERROR_MESSAGE",
            serde_json::json!({"error": "Internal error: 500 backend\n api_key = sk-live-51HfFzKQ2vX9wT8pL3mN"}),
        );
        let quota = step(3, "ERROR_MESSAGE", serde_json::json!({"error": "429 rate limit exceeded for quota"}));
        let answered = step(4, "PLANNER_RESPONSE", serde_json::json!({"content": "Done."}));
        let read = Agy.record_turn_error(&[user.as_str(), &broke].join("\n")).unwrap();
        assert_eq!(read.said, "Internal error: 500 backend api_key = sk-live-51HfFzKQ2vX9wT8pL3mN");
        assert_eq!(read.at_ms, crate::record::iso_ms("2026-12-03T10:00:05Z"));
        assert_eq!(Agy.record_refusal(&[user.as_str(), &broke].join("\n")), None);
        let both = [user.as_str(), &quota, &broke].join("\n");
        assert_eq!(Agy.record_refusal(&both).map(|r| r.refused), Some(Refused::Rate));
        assert!(Agy.record_turn_error(&both).is_some_and(|e| e.said.starts_with("Internal error")));
        assert_eq!(Agy.record_turn_error(&[broke.as_str(), &answered].join("\n")), None);
        assert_eq!(Agy.record_turn_error(&[broke.as_str(), &user].join("\n")), None);
        // The live transcript's interruption was followed by the person's next message.
        assert_eq!(Agy.record_turn_error(include_str!("../../tests/fixtures/records/agy.jsonl")), None);
    }

    /// agy's own spent quota ("Individual quota reached. … Resets in 28h25m2s.") is a quota
    /// refusal, its reset counted from when its step was written: no `agy usage` is asked.
    #[test]
    fn an_individual_quota_reached_is_a_quota_refusal_that_says_when_it_resets() {
        use crate::record::Refused;
        let words =
            "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 28h25m2s.";
        let user = serde_json::json!({
            "step_index": 1, "type": "USER_INPUT", "created_at": "2026-12-03T10:00:00Z",
            "content": "<USER_REQUEST>go on</USER_REQUEST>",
        })
        .to_string();
        let refused = serde_json::json!({
            "step_index": 2, "source": "SYSTEM", "type": "ERROR_MESSAGE", "status": "DONE",
            "created_at": "2026-12-03T10:00:05Z", "error": words,
        })
        .to_string();
        let text = [user, refused].join("\n");
        let written = crate::record::iso_ms("2026-12-03T10:00:05Z").unwrap();
        let refusal = Agy.record_refusal(&text).expect("a quota refusal");
        assert_eq!(refusal.refused, Refused::Usage);
        assert_eq!(refusal.said, words);
        assert_eq!(refusal.at_ms, Some(written));
        assert_eq!(refusal.resets_at_ms, Some(written + (28 * 3600 + 25 * 60 + 2) * 1000));
        assert_eq!(Agy.record_turn_error(&text).map(|error| error.said), Some(words.to_owned()));
    }

    /// A fresh trajectory that resets `step_index` to `0` appends after the prior one instead
    /// of overwriting its front: the in-place `0` update before the reset still replaces, a
    /// reset on a skipped step type still counts, and a non-zero out-of-order update still
    /// replaces in place.
    #[test]
    fn a_reset_step_index_appends_a_fresh_trajectory_instead_of_overwriting_the_prior_one() {
        use crate::record::Who;
        let planner = |step: u64, status: &str, content: &str| {
            serde_json::json!({
                "step_index": step, "type": "PLANNER_RESPONSE", "status": status,
                "created_at": "2026-12-03T10:00:00Z", "content": content,
            })
            .to_string()
        };
        let agent_words = |text: &str| {
            Agy.record_entries(text)
                .iter()
                .filter(|entry| entry.who == Who::Agent)
                .map(|entry| entry.text.clone())
                .collect::<Vec<_>>()
        };

        // First run `0, 1, 2` (with `0 RUNNING` -> `0 DONE` replaced in place), then a reset
        // to `0, 1`: both runs stay in chronological order, the new run appended at the end.
        let reset = [
            planner(0, "RUNNING", "first-zero-running"),
            planner(0, "DONE", "first-zero"),
            planner(1, "DONE", "first-one"),
            planner(2, "DONE", "first-two"),
            planner(0, "DONE", "second-zero"),
            planner(1, "DONE", "second-one"),
        ]
        .join("\n");
        assert_eq!(agent_words(&reset), ["first-zero", "first-one", "first-two", "second-zero", "second-one"]);

        // A reset whose `step_index: 0` line is a skipped `SYSTEM_MESSAGE`, followed by
        // `step_index: 1`: the new step `1` appends after the prior trajectory.
        let skipped_reset = [
            planner(0, "DONE", "old-zero"),
            planner(1, "DONE", "old-one"),
            serde_json::json!({
                "step_index": 0, "type": "SYSTEM_MESSAGE",
                "created_at": "2026-12-03T10:00:00Z", "content": "system",
            })
            .to_string(),
            planner(1, "DONE", "new-one"),
        ]
        .join("\n");
        assert_eq!(agent_words(&skipped_reset), ["old-zero", "old-one", "new-one"]);

        // A non-zero out-of-order snapshot update still replaces in place.
        let out_of_order = [
            planner(0, "DONE", "zero"),
            planner(1, "DONE", "one"),
            planner(2, "DONE", "two"),
            planner(1, "DONE", "one-updated"),
        ]
        .join("\n");
        assert_eq!(agent_words(&out_of_order), ["zero", "one-updated", "two"]);
    }

    fn launch(model: Option<&str>, own: &[String]) -> LaunchSpec {
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        Agy.launch(&MemberLaunch {
            conversation: None,
            model,
            effort: None,
            args: own,
            cwd: Path::new("/copies/demo/T-1"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &agent_env,
            mcp: None,
            role_brief: "You are a worker.",
            board_only_ask: true,
            own_settings: crate::OwnSettings::None,
            global_settings: crate::OwnSettings::None,
            via_batch_shim: false,
            pre_turn: false,
            native_memory_enabled: false,
            role_boot: None,
            waiting: None,
        })
    }

    #[test]
    fn what_the_agent_said_is_taken_from_agys_own_report_and_nothing_is_added_for_it() {
        // No file and no flag for it: the reply is in the report that the turn ended.
        let spec = launch(None, &[]);
        // Its files are the role's rule, the launch's settings and the hooks.
        let files: Vec<&Path> = spec.files.iter().map(|file| file.path.as_path()).collect();
        let role = Path::new("/launch/w1/role/.agents");
        assert_eq!(
            files,
            [&role.join("rules/consensflow-role.md"), Path::new("/launch/w1/settings.json"), &role.join("hooks.json")]
        );
        assert!(!spec.args.iter().any(|arg| arg.contains("hook")), "{:?}", spec.args);
    }

    fn launch_in(cwd: &str, own: &[String]) -> LaunchSpec {
        Agy.launch(&MemberLaunch {
            conversation: None,
            model: None,
            effort: None,
            args: own,
            cwd: Path::new(cwd),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &[],
            mcp: None,
            role_brief: "You are a worker.",
            board_only_ask: true,
            own_settings: crate::OwnSettings::None,
            global_settings: crate::OwnSettings::None,
            via_batch_shim: false,
            pre_turn: false,
            native_memory_enabled: false,
            role_boot: None,
            waiting: None,
        })
    }

    #[test]
    fn the_projects_folder_is_trusted_for_this_launch_only_and_their_arguments_come_last() {
        // agy asks to trust a folder not in its trustedWorkspaces "whatever the permission flag
        // says"; settings given on its command line add to the person's for the launch, and
        // nothing is saved (the six-harness probes, 2026-11-26). It compares the folder as it
        // resolves it.
        // And no question before acting: `--dangerously-skip-permissions`, as ConsensFlow 3
        // starts every agy window.
        // The folder of the launch's own that holds the role's rule is added via `--add-dir`, and
        // `cwd` is not handed again; both remain in trustedWorkspaces. agy has been seen listing
        // `cwd` first (`--print`, agy 1.5.29, probed 2026-12-11) and after the added folders (a
        // live window, agy 1.5.26 and 1.5.28); why is not known, hence the rule's first line.
        let role = Path::new("/launch/w1").join("role");
        let role = role.to_string_lossy();
        let settings = Path::new("/launch/w1").join("settings.json");
        let settings = settings.to_string_lossy();
        let trusted = |cwd: &str| serde_json::json!({ "trustedWorkspaces": [cwd, role.as_ref()], "artifactReviewPolicy": "always-proceed" });
        let plain = launch(None, &[]);
        assert_eq!(plain.program, "agy");
        assert_eq!(plain.args, ["--add-dir", role.as_ref(), "--dangerously-skip-permissions", "--settings", &settings]);
        assert_eq!(settings_of(&plain), trusted("/copies/demo/T-1"));
        // A member's own mode is kept as it was given (`m-3434`), and dropped from its launch:
        // it never asks.
        let own: Vec<String> =
            ["--mode", "plan", "--dangerously-skip-permissions", "--verbose"].map(str::to_owned).to_vec();
        assert_eq!(Agy.own_pick(&own).rest, own);
        assert_eq!(Agy.drop_fixed(&own), ["--verbose"]);
        let with_its_own = launch(Some("gemini-4-hydrogen-low"), &["--verbose".to_owned()]);
        assert_eq!(
            with_its_own.args,
            [
                "--model",
                "gemini-4-hydrogen-low",
                "--add-dir",
                role.as_ref(),
                "--dangerously-skip-permissions",
                "--settings",
                &settings,
                "--verbose"
            ]
        );
        // A folder on Windows, as JSON reads it.
        assert_eq!(settings_of(&launch_in(r"C:\Users\Me\demo", &[])), trusted(r"C:\Users\Me\demo"));
    }

    /// The launch's settings file, as written.
    fn settings_of(spec: &LaunchSpec) -> serde_json::Value {
        let file = spec.files.iter().find(|file| file.path == Path::new("/launch/w1/settings.json")).expect("settings");
        serde_json::from_str(&file.contents).unwrap()
    }

    /// `m-3430` L3: agy reads one `--settings` of a launch, the last. A member's own (inline, or
    /// the file it names, as the host read it) are the launch's, with the board's folders among
    /// their trusted workspaces, fresh or taken up; they are never put on the command line. The
    /// hooks of a kept conversation and of a standing seat (`BCC-05`, `m-3461`) are agy's
    /// `hooks.json`, written beside them as without them.
    #[test]
    fn its_own_settings_are_the_launchs_with_the_projects_folder_trusted_in_them() {
        let role = Path::new("/launch/w1").join("role").to_string_lossy().into_owned();
        let theirs = serde_json::json!({
            "model": "gemini-3",
            "useTerminalCursor": true,
            "trustedWorkspaces": ["/their/dir", "/demo"],
        })
        .to_string();
        let words = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
        let inline = words(&["--settings", "{\"model\":\"x\"}", "--settings", &theirs, "--verbose"]);
        let in_file = words(&["--settings", "their.json", "--verbose"]);
        let env = crate::HostEnv::empty(Path::new("/home/me"));
        assert_eq!(Agy.own_settings(&env, &inline), None);
        assert_eq!(Agy.own_settings(&env, &in_file), Some(Path::new("their.json").to_path_buf()));
        let launched = |own: &[String], file, conversation| {
            let mut member = crate::tests::member_launch(own, true);
            member.cwd = Path::new("/demo");
            member.own_settings = file;
            member.conversation = conversation;
            member.pre_turn = true;
            Agy.launch(&member)
        };
        for conversation in
            [Some(crate::Conversation::New { name: "n" }), Some(crate::Conversation::TakeUp { name: "c-1" })]
        {
            for (own, file) in [(&inline, crate::OwnSettings::None), (&in_file, crate::OwnSettings::Read(&theirs))] {
                let spec = launched(own, file, conversation);
                assert_eq!(spec.args.iter().filter(|arg| *arg == "--settings").count(), 1, "{:?}", spec.args);
                assert_eq!(spec.args.last().map(String::as_str), Some("--verbose"));
                assert!(!spec.args.iter().any(|arg| arg.contains("/their/dir") || arg.contains("their.json")));
                assert_eq!(
                    settings_of(&spec),
                    serde_json::json!({
                        "model": "gemini-3",
                        "useTerminalCursor": true,
                        "trustedWorkspaces": ["/demo", role, "/their/dir"],
                        "artifactReviewPolicy": "always-proceed",
                    })
                );
                let hooks =
                    spec.files.iter().find(|file| file.path.ends_with(".agents/hooks.json")).expect("hooks.json");
                assert!(hooks.contents.contains("session-role --turn"), "{}", hooks.contents);
            }
        }
        // Theirs where they cannot be read as settings: the board's alone, theirs not passed on,
        // and no artifact review said for them (`m-4347`).
        for (own, file) in [
            (&in_file, crate::OwnSettings::Unread),
            (&in_file, crate::OwnSettings::None),
            (&words(&["--settings", "{not json", "--verbose"]), crate::OwnSettings::None),
        ] {
            let spec = launched(own, file, None);
            assert_eq!(settings_of(&spec), serde_json::json!({ "trustedWorkspaces": ["/demo", role] }), "{own:?}");
            assert_eq!(spec.args.last().map(String::as_str), Some("--verbose"));
        }
    }

    /// `m-4347`: agy 1.5.32 ends a turn that wrote an artifact in `blocked`/`permission`/"Approve
    /// plan" at its open prompt, whatever its review setting. Where neither the member's own
    /// `--settings` (inline or their file) nor the person's `settings.json` set
    /// `artifactReviewPolicy`, the launch sets `always-proceed` and that block waits on nobody.
    /// One they set is kept, theirs over the person's, as agy reads them; the block then waits
    /// unless it is `always-proceed`. Where the person's file cannot be read as settings, nothing
    /// is set and the block waits.
    #[test]
    fn the_artifact_review_is_always_proceed_where_neither_they_nor_the_person_set_one() {
        let words = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
        let policy = |value: &str| serde_json::json!({ "artifactReviewPolicy": value }).to_string();
        /// The policy the launch's settings set, and the block that waits on nobody.
        fn launched(
            own: &[String],
            file: crate::OwnSettings<'_>,
            person: crate::OwnSettings<'_>,
        ) -> (Option<serde_json::Value>, Option<&'static str>) {
            let mut member = crate::tests::member_launch(own, true);
            member.own_settings = file;
            member.global_settings = person;
            let spec = Agy.launch(&member);
            (settings_of(&spec).get("artifactReviewPolicy").cloned(), spec.status.passive_permission_block)
        }
        let set = |value: &str| Some(serde_json::Value::from(value));
        let none = crate::OwnSettings::None;
        let (asks, decides, proceeds) = (policy("asks-for-review"), policy("agent-decides"), policy("always-proceed"));
        use crate::OwnSettings::Read as Says;

        // Neither says: the launch says always-proceed, and the block waits on nobody.
        for person in [none, Says("{}"), Says(r#"{"model":"gemini-3"}"#)] {
            assert_eq!(launched(&[], none, person), (set("always-proceed"), Some("Approve plan")), "{person:?}");
        }
        // Theirs, inline or in their file, over anything the person's says.
        for value in ["asks-for-review", "agent-decides"] {
            let theirs = policy(value);
            for person in [none, Says(&proceeds), Says(&asks)] {
                let inline = words(&["--settings", &theirs]);
                assert_eq!(launched(&inline, none, person), (set(value), None), "{value} inline over {person:?}");
                let in_file = words(&["--settings", "their.json"]);
                let read = crate::OwnSettings::Read(&theirs);
                assert_eq!(launched(&in_file, read, person), (set(value), None), "{value} in file over {person:?}");
            }
        }
        let inline = words(&["--settings", &proceeds]);
        assert_eq!(launched(&inline, none, Says(&asks)), (set("always-proceed"), Some("Approve plan")));
        // The person's, where theirs say none: not said over, nor said again.
        for (text, passive) in [(&asks, None), (&decides, None), (&proceeds, Some("Approve plan"))] {
            assert_eq!(launched(&[], none, Says(text)), (None, passive), "{text}");
            let theirs = words(&["--settings", r#"{"model":"gemini-3"}"#]);
            assert_eq!(launched(&theirs, none, Says(text)), (None, passive), "{text}");
        }
        // A value agy takes for none of its own: kept, and the block waits.
        assert_eq!(
            launched(&words(&["--settings", r#"{"artifactReviewPolicy":1}"#]), none, none),
            (Some(1.into()), None)
        );
        // The person's file not readable as settings: nothing set, and the block waits.
        for person in [crate::OwnSettings::Unread, Says("{not json"), Says("[1]")] {
            assert_eq!(launched(&[], none, person), (None, None), "{person:?}");
        }
        // Theirs given and not readable as settings (their file unread, or not there; inline,
        // not JSON or no object): nothing set, and the block waits, whatever the person's say.
        let in_file = words(&["--settings", "their.json"]);
        for person in [none, Says(&proceeds)] {
            for (own, file) in [
                (&in_file, crate::OwnSettings::Unread),
                (&in_file, none),
                (&in_file, Says("{not json")),
                (&words(&["--settings", "{not json"]), none),
                (&words(&["--settings", "[1]"]), none),
                (&words(&["--settings=[\"always-proceed\"]"]), none),
            ] {
                assert_eq!(launched(own, file, person), (None, None), "{own:?} {file:?} over {person:?}");
            }
        }
        // Every other harness's block is a block.
        for harness in crate::all().into_iter().filter(|harness| harness.id() != "agy") {
            let spec = harness.launch(&crate::tests::member_launch(&[], false));
            assert_eq!(spec.status.passive_permission_block, None, "{}", harness.id());
        }
    }

    /// Its `settings.json`: under the home, and on Windows under the profile folder, whatever
    /// `ANTIGRAVITY_APP_DATA_DIR` says (agy 1.5.32 logs the home's folder and loads its file
    /// with that variable set).
    #[test]
    fn its_global_settings_are_its_settings_json_under_the_home_or_the_profile() {
        let (home, profile, data) =
            (Path::new("/made/up/home"), Path::new("/made/up/profile"), Path::new("/made/up/agy-data"));
        let file = |root: &Path| Some(root.join(".gemini").join("antigravity-cli").join("settings.json"));
        let lookup = |k: &str| match k {
            "USERPROFILE" => Some(profile.to_path_buf()),
            "ANTIGRAVITY_APP_DATA_DIR" => Some(data.to_path_buf()),
            _ => None,
        };
        assert_eq!(Agy.global_settings(&crate::HostEnv::new(home, &lookup).with_windows(false)), file(home));
        assert_eq!(Agy.global_settings(&crate::HostEnv::new(home, &lookup).with_windows(true)), file(profile));
        for harness in crate::all().into_iter().filter(|harness| !matches!(harness.id(), "agy" | "claude")) {
            assert_eq!(harness.global_settings(&crate::HostEnv::empty(home)), None, "{}", harness.id());
        }
    }

    fn launched(conversation: Option<crate::Conversation<'_>>, own: &[String]) -> LaunchSpec {
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        Agy.launch(&MemberLaunch {
            conversation,
            model: None,
            effort: None,
            args: own,
            cwd: Path::new("/demo"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &agent_env,
            mcp: None,
            role_brief: "You are a worker.",
            board_only_ask: true,
            own_settings: crate::OwnSettings::None,
            global_settings: crate::OwnSettings::None,
            via_batch_shim: false,
            pre_turn: false,
            native_memory_enabled: false,
            role_boot: None,
            waiting: None,
        })
    }

    #[test]
    fn its_conversation_is_named_by_agy_and_heard_from_the_agents_own_calls() {
        // `agy` hands the agent's commands its conversation's id in ANTIGRAVITY_CONVERSATION_ID
        // (found in its program; tried live with the live come-back test). The cf4 command is
        // told which variable that is, and a conversation is taken up by `--conversation`.
        // It is told the root conversation's too, so that it can tell a sub-agent's call.
        let from = [
            ("CF4_SESSION_FROM".to_owned(), "ANTIGRAVITY_CONVERSATION_ID".to_owned()),
            ("CF4_ROOT_SESSION_FROM".to_owned(), "ANTIGRAVITY_ROOT_CONVERSATION_ID".to_owned()),
        ];
        let told = |spec: &LaunchSpec| from.iter().all(|set| spec.env.contains(set));
        let new = launched(Some(crate::Conversation::New { name: "made-by-the-host" }), &[]);
        assert_eq!(new.conversation, crate::Named::FromTheAgent);
        assert!(told(&new), "{:?}", new.env);
        assert!(!new.args.iter().any(|arg| arg == "made-by-the-host"), "{:?}", new.args);
        let own = vec!["--verbose".to_owned()];
        let again = launched(Some(crate::Conversation::TakeUp { name: "c-1" }), &own);
        assert_eq!(again.conversation, crate::Named::FromTheAgent);
        let role = Path::new("/launch/w1").join("role");
        let role = role.to_string_lossy();
        let settings = Path::new("/launch/w1").join("settings.json");
        assert_eq!(
            again.args,
            [
                "--conversation",
                "c-1",
                "--add-dir",
                role.as_ref(),
                "--dangerously-skip-permissions",
                "--settings",
                settings.to_string_lossy().as_ref(),
                "--verbose"
            ]
        );
        assert_eq!(
            settings_of(&again),
            serde_json::json!({ "trustedWorkspaces": ["/demo", role.as_ref()], "artifactReviewPolicy": "always-proceed" })
        );
        assert!(told(&again), "{:?}", again.env);
        // Asked for none, none is kept; a sub-agent's call is told all the same.
        let none = launched(None, &[]);
        assert_eq!(none.conversation, crate::Named::NotKept);
        assert!(told(&none), "{:?}", none.env);
        // The person's own arguments that say which conversation: none is added.
        for own in [["--conversation", "x"], ["-r", "x"], ["--resume", "x"], ["--continue", "--mode"], ["-c", "--mode"]]
        {
            let own: Vec<String> = own.iter().map(|arg| (*arg).to_owned()).collect();
            assert!(Agy.names_a_conversation(&own), "{own:?}");
        }
        assert!(!Agy.names_a_conversation(&["--mode".to_owned(), "plan".to_owned()]));
    }

    const LISTED: &str = "Fetching available models...\n\
gemini-4-neon-xhigh            Gemini 4 Neon (XHigh)\n\
gemini-4-neon-high             Gemini 4 Neon (High)\n\
gemini-3.6-flash-medium        Gemini 3.6 Flash (Medium)\n\
...\n";

    #[test]
    fn each_line_of_its_model_list_is_a_model_with_its_slug_and_label() {
        let listing = models_listed(LISTED, 7).unwrap();
        let ids: Vec<&str> = listing.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["gemini-4-neon-xhigh", "gemini-4-neon-high", "gemini-3.6-flash-medium"]);
        assert_eq!(listing.models[1].label, "Gemini 4 Neon (High)");
        assert!(listing.models.iter().all(|m| m.efforts.is_empty()));
        assert_eq!(listing.read_at, Some(7));
        assert_eq!(listing.default_model().map(|m| m.id.as_str()), Some("gemini-4-neon-xhigh"));
    }

    #[test]
    fn a_sign_in_refusal_or_an_empty_list_is_no_listing() {
        assert_eq!(
            models_listed("Error: Please sign in to view available models.\n", 0).unwrap_err(),
            "agy lists no model"
        );
        assert!(models_listed("", 0).is_err());
        // Signed out, agy ends with a failure: its own words.
        let place = crate::models::ReadPlace { home: Path::new("/home"), env: None, refresh: false };
        let mut read = Agy.model_read(&place).unwrap();
        assert_eq!((read.program.as_str(), read.args.as_slice()), ("agy", &["models".to_owned()][..]));
        read.exchange.line("Error: Please sign in to view available models.", 0).unwrap();
        let ended = crate::models::Ended { code: Some(1), by_itself: true, ..Default::default() };
        assert_eq!(read.exchange.listing(&ended).unwrap_err(), "agy models: Please sign in to view available models.");
    }

    #[test]
    fn the_list_agy_printed_for_a_signed_in_account_names_gpt_oss_120b() {
        let listing = models_listed(include_str!("../../tests/fixtures/agy/live/models.txt"), 1).unwrap();
        assert_eq!(listing.models.len(), 6);
        let oss = listing.models.iter().find(|model| model.id == "gpt-oss-120b-medium").unwrap();
        assert_eq!(oss.label, "GPT-OSS 120B (Medium)");
    }

    #[test]
    fn the_line_is_typed_and_the_role_text_is_an_always_on_rule_of_a_folder_of_the_launchs_own() {
        // agy reads the always-on rules of each workspace folder's `.agents/rules`: the role's
        // rule, in a folder of the launch's own added as one, reaches this terminal alone, and
        // nothing is written in the project or in agy's own folder (agy 1.5, asked for a word
        // that only such a rule held: it answered it; without the folder, none).
        let spec = launch(None, &[]);
        assert_eq!(spec.door, DeliveryDoor::TypedLine { enter_after_ms: 300 });
        assert!(spec.briefed);
        assert_eq!(
            spec.files[..1],
            [crate::LaunchFile {
                path: Path::new("/launch/w1/role/.agents/rules/consensflow-role.md").to_path_buf(),
                contents: "---\ntrigger: always_on\ndescription: \"This team member's role on the ConsensFlow board\"\n---\n\n\
                    You work in `/copies/demo/T-1`: run every command there (`cd` into it first, or give whole paths), \
                    because agy may start a command in another folder.\n\nPrefer not to use `schedule` to monitor or poll the board unless explicitly \
                    asked or investigating a problem; whenever you set a standing recurring `schedule` cron, pass `IsDaemon: true` \
                    so agy still returns to idle between ticks instead of blocking inbox wake-ups.\n\nYou are a worker.\n"
                    .to_owned(),
            }]
        );
        // Its status from the start, whatever the person's own environment says of its messages.
        assert_eq!(
            spec.env,
            [
                ("CF4_MEMBER".to_owned(), "pass".to_owned()),
                ("AGY_CLI_OSC7501".to_owned(), "on".to_owned()),
                ("AGY_CLI_OSC7501_MESSAGES".to_owned(), String::new()),
                ("CF4_SESSION_FROM".to_owned(), "ANTIGRAVITY_CONVERSATION_ID".to_owned()),
                ("CF4_ROOT_SESSION_FROM".to_owned(), "ANTIGRAVITY_ROOT_CONVERSATION_ID".to_owned()),
            ]
        );
    }

    #[test]
    fn the_rule_says_first_where_the_agent_works() {
        let text = rule_text(Path::new("/work/my project"), "You are the Chief.");
        let body = text.split_once("\n---\n\n").map(|(_, body)| body).unwrap();
        assert!(body.starts_with("You work in `/work/my project`: run every command there"), "{body}");
        assert!(body.ends_with("\n\nYou are the Chief.\n"), "{body}");
        assert!(text.starts_with("---\ntrigger: always_on\n"), "{text}");
    }

    /// The launch's hooks, as written in the role's folder.
    fn hooks_of(spec: &LaunchSpec) -> serde_json::Value {
        let path = Path::new("/launch/w1/role/.agents/hooks.json");
        let file = spec.files.iter().find(|file| file.path == path).expect("hooks.json");
        serde_json::from_str(&file.contents).unwrap()
    }

    /// Each event's hooks, by the words they hand `cf4`, off Windows and on it.
    fn words_of(member: &MemberLaunch<'_>, windows: bool) -> serde_json::Value {
        let cf4 = if windows { r"C:\a b\cf4.exe" } else { "/a b/cf4" };
        let member = MemberLaunch { cf4: Path::new(cf4), ..*member };
        let called = if windows { r#""C:\a b\cf4.exe" session-role "# } else { "'/a b/cf4' session-role " };
        let hooks: serde_json::Value = serde_json::from_str(&hooks_json(&member, windows, None).unwrap()).unwrap();
        let events = hooks["consensflow"].as_object().unwrap().iter();
        events
            .map(|(event, handlers)| {
                let words = handlers.as_array().unwrap().iter().map(|handler| {
                    assert_eq!((&handler["type"], &handler["timeout"]), (&"command".into(), &10.into()));
                    handler["command"].as_str().unwrap().strip_prefix(called).unwrap().to_owned()
                });
                (event.clone(), words.collect::<serde_json::Value>())
            })
            .collect()
    }

    /// agy has one event before each model call of a turn: the first call's hook tells the session
    /// (`--quiet`, or `--turn` with a standing terminal's team news, `BCC-05`), and a later one's says
    /// how many messages wait (`--mid-turn`). The board is told no session where none is kept, but for a
    /// standing terminal's.
    #[test]
    fn its_hooks_tell_the_session_the_turns_news_and_the_messages_that_wait() {
        for windows in [false, true] {
            for conversation in [None, Some(crate::Conversation::New { name: "ignored" })] {
                let words = |pre_turn| {
                    let member = MemberLaunch { conversation, pre_turn, ..crate::tests::member_launch(&[], false) };
                    words_of(&member, windows)
                };
                assert_eq!(
                    words(true),
                    serde_json::json!({
                        "Stop": ["--stop"], "SessionStart": ["--quiet"], "PreInvocation": ["--turn", "--mid-turn"],
                    })
                );
                let taking_tasks = if conversation.is_some() {
                    serde_json::json!({
                        "Stop": ["--stop"], "SessionStart": ["--quiet"], "PreInvocation": ["--quiet", "--mid-turn"],
                    })
                } else {
                    serde_json::json!({ "Stop": ["--stop"], "PreInvocation": ["--mid-turn"] })
                };
                assert_eq!(words(false), taking_tasks);
            }
        }
        // What `cmd.exe` would read otherwise than meant: no hooks at all.
        let odd = MemberLaunch { cf4: Path::new(r"C:\bad%dir\cf4.exe"), ..crate::tests::member_launch(&[], false) };
        assert_eq!(hooks_json(&odd, true, None), None);
        assert!(unwritable_hooks(odd.cf4, true).unwrap().contains("without ConsensFlow's hooks"));
        assert_eq!(unwritable_hooks(odd.cf4, false), None);
        assert_eq!(unwritable_hooks(Path::new(r"C:\a b\cf4.exe"), true), None);
    }

    /// `ITR-04`: a 404 of the model service can end a turn in any agy terminal, so each launch
    /// has the `Stop` hook: a conversation kept, taken up, or named by the member's own
    /// arguments (none is kept then), a standing seat's or not.
    #[test]
    fn every_launch_has_the_hook_that_goes_on_after_a_404() {
        let syntax = if cfg!(windows) { Syntax::Cmd } else { Syntax::Posix };
        let command = syntax.command(Path::new("/bin/cf4"), Asked::Stop).unwrap();
        let stop = serde_json::json!([{ "type": "command", "command": command, "timeout": 10 }]);
        let conversations =
            [None, Some(crate::Conversation::New { name: "n" }), Some(crate::Conversation::TakeUp { name: "c-1" })];
        for conversation in conversations {
            for pre_turn in [false, true] {
                let spec =
                    Agy.launch(&MemberLaunch { conversation, pre_turn, ..crate::tests::member_launch(&[], false) });
                assert_eq!(hooks_of(&spec)["consensflow"]["Stop"], stop, "{conversation:?} {pre_turn}");
            }
        }
    }

    #[test]
    fn board_only_ask_denies_ask_question_with_or_without_the_browser_guard() {
        use cf_proto::MemberRole::{Chief, Counsel, Worker};

        let ask = serde_json::json!({
            "matcher": "^ask_question$",
            "hooks": [{ "type": "command", "command": deny_ask_hook_command(cfg!(windows)), "timeout": 10 }],
        });
        for role in [Chief, Counsel, Worker] {
            let member = MemberLaunch {
                pre_turn: role.outlives_tasks(),
                ..crate::tests::member_launch(&[], role.asks_on_board_only())
            };
            for browser in [false, true] {
                let mut caps = crate::capabilities::LaunchCapabilities::default();
                caps.agy.deny_browser_subagent = browser;
                let spec = Agy.launch_with_capabilities(&member, &caps);
                let hooks = hooks_of(&spec);
                let groups = hooks["consensflow"]["PreToolUse"].as_array().map(Vec::as_slice).unwrap_or_default();
                assert_eq!(groups.len(), usize::from(browser) + usize::from(role != Chief), "{role:?}");
                if browser {
                    assert_eq!(groups[0]["matcher"], "invoke_subagent");
                }
                if role != Chief {
                    assert_eq!(groups.last(), Some(&ask));
                }
            }
        }
    }

    #[test]
    fn deny_browser_subagent_merges_pre_tool_use_hook_with_stop_and_turn_hooks() {
        let mut caps = crate::capabilities::LaunchCapabilities::default();
        caps.agy.deny_browser_subagent = true;
        let mut member = crate::tests::member_launch(&[], false);
        member.pre_turn = true;
        member.conversation = Some(crate::Conversation::New { name: "c-1" });
        let spec = Agy.launch_with_capabilities(&member, &caps);
        let script = spec
            .files
            .iter()
            .find(|f| f.path == Path::new("/launch/w1").join(deny_browser_hook_filename(cfg!(windows))))
            .expect("deny browser hook script written in launch_dir");
        assert!(script.contents.contains(DENY_BROWSER_HOOK_REASON));
        let hooks = hooks_of(&spec);
        assert!(hooks["consensflow"]["Stop"].is_array());
        assert!(hooks["consensflow"]["SessionStart"].is_array());
        assert!(hooks["consensflow"]["PreInvocation"].is_array());
        let pre = hooks["consensflow"]["PreToolUse"].as_array().expect("PreToolUse hook group");
        assert_eq!(pre.len(), 1);
        assert_eq!(pre[0]["matcher"], "invoke_subagent");
        assert!(pre[0]["hooks"][0]["command"].as_str().unwrap().contains(deny_browser_hook_filename(cfg!(windows))));
    }

    fn run_deny_hook(program: &cf_process::Program, payload: impl AsRef<[u8]>) -> String {
        use std::io::Write as _;

        let mut child = program.spawn_piped_all().unwrap();
        if let Err(err) = child.stdin.take().unwrap().write_all(payload.as_ref()) {
            assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe, "unexpected stdin write error: {err}");
        }
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "hook must exit 0 cleanly: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    fn powershell() -> Option<&'static str> {
        if cfg!(windows) {
            Some("powershell.exe")
        } else {
            cf_process::Program::new("pwsh").arg("-Version").output().ok().map(|_| "pwsh")
        }
    }

    #[test]
    fn ask_question_hook_prints_a_deny_decision() {
        use cf_process::Program;

        let check = |program: Program| {
            let out = run_deny_hook(&program, "{}");
            let reply: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(
                reply,
                serde_json::json!({
                    "decision": "deny",
                    "reason": "Do not use ask_question in this terminal; use the board or reply in plain text.",
                })
            );
        };
        #[cfg(unix)]
        check(Program::new("/bin/sh").arg("-c").arg(deny_ask_hook_command(false)));

        let command = deny_ask_hook_command(true);
        #[cfg(windows)]
        check(Program::new("cmd.exe").args(["/d", "/c", &command]));
        #[cfg(not(windows))]
        if let Some(shell) = powershell() {
            let args = command.strip_prefix("powershell.exe ").unwrap();
            check(Program::new(shell).args(args.split_whitespace()));
        }
    }

    fn check_deny_hook(runtime: &str, program: cf_process::Program) {
        use serde_json::json;

        let check_bytes = |event: &[u8], reason: Option<&str>| {
            let out = run_deny_hook(&program, event);
            let event = String::from_utf8_lossy(event);
            if let Some(reason) = reason {
                let actual = serde_json::from_str::<serde_json::Value>(&out).ok();
                assert_eq!(
                    actual,
                    Some(json!({"decision":"deny", "reason":reason})),
                    "{runtime}: {event:?} -> {out:?}"
                );
            } else {
                assert!(out.is_empty(), "{runtime}: {event:?} was denied: {out}");
            }
        };
        let check_raw = |event: &str, reason| check_bytes(event.as_bytes(), reason);
        let check = |event: serde_json::Value, reason| check_raw(&event.to_string(), reason);
        let deny = Some(DENY_BROWSER_HOOK_REASON);
        let fail = Some(DENY_BROWSER_HOOK_FAIL_CLOSED_REASON);

        // Raw stdin preserves duplicate keys, escapes and syntax that serde_json::Value cannot.
        check_bytes(b"{\"tool\":\"run_command\",\"other\":\"\xff\"}", fail);
        check_bytes(b"{\"tool\":\"run_command\"}\xe2\x82", fail);
        check_raw(&format!(r#"{{"tool":"run_command","other":{}}}"#, "9".repeat(4301)), None);
        for (depth, reason) in [(128, None), (129, fail)] {
            // Both the root object and the leaf container contribute one level.
            let open = "[".repeat(depth - 2);
            let close = "]".repeat(depth - 2);
            for leaf in ["[]", "{}", "[0]", r#"{"n":0}"#] {
                check_raw(&format!(r#"{{"tool":"run_command","other":{open}{leaf}{close}}}"#), reason);
            }
        }
        for raw in [
            r#"{"name":"invoke_subagent","toolCall":{"name":"run_command"}}"#,
            r#"{"name":"invoke_subagent","tool_call":{"name":"run_command"}}"#,
            r#"{"toolCall":{"name":"run_command"},"tool_name":"invoke_subagent","tool_input":{"TypeName":"browser"}}"#,
            r#"{"toolCall":{"name":"invoke_subagent","args":{"TypeName":"self"}},"args":{"TypeName":"browser"}}"#,
            r#"{"tool_call":{"name":"run_command"},"toolInput":null}"#,
            r#"{"toolCall":{"name":"invoke_subagent","args":{"TypeName":"self"},"input":{"TypeName":"browser"}}}"#,
            r#"{"toolCall":{"name":"run_command","tool":"invoke_subagent","args":{"TypeName":"browser"}}}"#,
            r#"{"name":"invoke_subagent","toolName":"run_command","args":{"TypeName":"browser"}}"#,
            r#"{"tool":"run_command","input":{},"tool_input":null}"#,
            r#"{"tool_input":{"TypeName":"self"},"TypeName":"browser"}"#,
            r#"{"toolCall":{"name":"invoke_subagent","TypeName":"research"}}"#,
            r#"{"tool":"invoke_subagent","args":{"type":"self","TypeName":"self"}}"#,
            r#"{"toolCall":{"name":"invoke_subagent","args":{"TypeName":"research","agentType":"self"}}}"#,
            r#"{"toolCall":{"name":"invoke_subagent","args":{"TypeName":"browser","TypeName":"self"}}}"#,
            r#"{"toolCall":{"name":"invoke_subagent","args":{"TypeName":"browser","Type\u004eame":"self"}}}"#,
            r#"{"tool_name":"invoke_subagent","tool_name":"run_command"}"#,
            r#"{"toolCall":null,"tool\u0043all":{"name":"run_command"}}"#,
            r#"{"tool":"run_command","other":[{"a":1,"\u0061":2}]}"#,
            r#"{"tool":"run_command","other":{"🌊":0,"\ud83c\udf0a":1}}"#,
            r#"{"toolCall":{"name":"invoke_subagent","args":{"TypeName":"research",}}}"#,
            r#"{"tool":"run_command","other":[null,]}"#,
            r#"{'tool':'run_command'}"#,
            r#"{/* comment */"tool":"run_command"}"#,
            r#"{"tool":"run_command","other":NaN}"#,
            r#"{"tool":"run_command","other":Infinity}"#,
            r#"{"tool":"run_command","other":-Infinity}"#,
            r#"{"tool":"run_command","other":01}"#,
            r#"{"tool":"run_command","other":1.}"#,
            r#"{"tool":"run_command","other":"\x20"}"#,
            r#"{"tool":"run_command"}{}"#,
            "{\"tool\":\"run_command\"}\0",
            r#"[{"tool":"run_command"}]"#,
            "",
        ] {
            check_raw(raw, fail);
        }
        for raw in [
            r#"{"toolCall":{"name":"invoke_subagent","args":{"TypeName":"self","typeName":"browser"}}}"#,
            r#"{"toolCall":{"name":"invoke_subagent","args":{"agent_type":"browser"}}}"#,
            r#"{"tool_input":{"TypeName":null,"subagentType":"browser"}}"#,
            r#"{"tool":"\tINVOKE_SUBAGENT\r\n","args":{"Type\u004eame":" BROW\u0053ER\t"}}"#,
        ] {
            check_raw(raw, deny);
        }
        for raw in [
            r#"{"toolCall":{"name":"invoke_subagent","args":{"TypeName":"\u0085browser"}}}"#,
            r#"{"toolCall":{"name":"invoke_subagent","args":{"TypeName":"\ufeffbrowser"}}}"#,
            r#"{"toolCall":{"name":"\u0085invoke_subagent","args":{}}}"#,
            r#"{"toolCall":{"name":"\ufeffinvoke_subagent","args":{}}}"#,
            r#"{"tool_call":{"name":"invoke_subagent","args":{"type_name":"research"}}}"#,
            r#"{"tool":"run_command","other":[null,true,false,-0.5e+02,{},[],{"a":0,"A":1}],"s":"\"\\\/\b\f\n\r\t"}"#,
            r#"{"tool":"run_command","other":{"__proto__":{},"constructor":0,"a":1,"\\u0061":2}}"#,
        ] {
            check_raw(raw, None);
        }

        for key in ["toolCall", "tool_call"] {
            let call = |kind: &str| {
                json!({
                    "stepIdx": 19,
                    (key): {"id": "toolu_01", "name": "invoke_subagent", "args": {"TypeName": kind, "Prompt": "browser"}}
                })
            };
            for kind in ["image-generator", "research", "self"] {
                check(call(kind), None);
            }
            check(call(" Browser "), deny);
            check(json!({(key): {"name":"run_command", "args":{"CommandLine":"npm test"}}}), None);

            // A present envelope must be an object, even for single-element arrays.
            for bad in [json!(null), json!([]), json!([{"name":"run_command"}]), json!(false), json!(1), json!("bad")] {
                check(json!({(key): bad}), fail);
            }
        }
        check(json!({"toolCall":{"tool_name":"invoke_subagent", "tool_input":{"TypeName":"research"}}}), None);
        check(json!({"tool_call":{"toolName":"invoke_subagent", "toolInput":{"TypeName":"browser"}}}), deny);
        check(json!({"toolCall":{"tool":"invoke_subagent", "input":{"TypeName":"self"}}}), None);
        check(json!({"toolCall":{"name":"run_command"}, "tool_call":null}), fail);
        check(json!({"toolCall":{"name":false, "args":{"TypeName":"research"}}}), fail);
        check(json!({"toolCall":{"name":null, "tool":"run_command"}}), fail);
        check(json!({"toolCall":{"args":{"TypeName":"research"}}}), fail);
        check(json!({"toolCall":{"name":"invoke_subagent"}}), fail);
        check(json!({"toolCall":{"name":"invoke_subagent", "args":null, "input":{"TypeName":"self"}}}), fail);
        for bad in [
            json!(null),
            json!([{"TypeName":"self"}]),
            json!("research"),
            json!({}),
            json!({"TypeName":42}),
            json!({"TypeName":null}),
            json!({"TypeName":"  "}),
        ] {
            check(json!({"toolCall":{"name":"invoke_subagent", "args":bad}}), fail);
        }
        check(json!({"tool_name":"invoke_subagent", "tool_input":{"TypeName":"browser"}}), deny);
        check(json!({"toolName":"invoke_subagent", "toolInput":{"typeName":"research"}}), None);
        check(json!({"tool":"invoke_subagent", "input":{"subagent_type":"browser"}}), deny);
        check(json!({"tool_name":"invoke_subagent", "args":{"TypeName":"image-generator"}}), None);
        check(json!({"TypeName":"self"}), None);
        check(json!({"tool_name":"search_web", "tool_input":{"query":"browser"}}), None);
        check(json!({"tool_name":"invoke_subagent", "tool_input":{"TypeName":""}}), fail);
    }

    #[cfg(unix)]
    #[test]
    fn deny_browser_hook_checks_antigravity_events_with_node_and_python() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join(deny_browser_hook_filename(false));
        std::fs::write(&script, deny_browser_hook_script(false)).unwrap();
        // Expose only one interpreter at a time, even where /usr/bin has both.
        for runtime in ["node", "python3"] {
            let bin = tmp.path().join(runtime);
            std::fs::create_dir(&bin).unwrap();
            let found =
                cf_process::Program::new("/bin/sh").args(["-c", r#"command -v "$1""#, "sh", runtime]).output().unwrap();
            assert!(found.success(), "missing {runtime} for hook tests");
            symlink(String::from_utf8(found.stdout).unwrap().trim(), bin.join(runtime)).unwrap();
            check_deny_hook(runtime, cf_process::Program::new("/bin/sh").arg(&script).env("PATH", bin));
        }
    }

    #[test]
    fn deny_browser_hook_checks_antigravity_events_with_powershell() {
        let Some(shell) = powershell() else { return };
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join(deny_browser_hook_filename(true));
        std::fs::write(&script, deny_browser_hook_script(true)).unwrap();
        let program = cf_process::Program::new(shell)
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(script);
        check_deny_hook(shell, program);
    }

    #[cfg(unix)]
    #[test]
    fn deny_browser_hook_script_fails_closed_and_strips_node_options() {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("cf4-deny-browser.sh");
        std::fs::write(&script, deny_browser_hook_script(false)).unwrap();

        let run_with_env = |payload: &str, extra_env: &[(&str, &str)]| -> String {
            let mut prog = cf_process::Program::new("/bin/sh").arg(&script);
            for &(k, v) in extra_env {
                prog = prog.env(k, v);
            }
            run_deny_hook(&prog, payload)
        };

        let browser_payload = serde_json::json!({
            "hookEventName": "PreToolUse",
            "tool_name": "invoke_subagent",
            "tool_input": { "TypeName": "browser", "Prompt": "open https://example.com" }
        })
        .to_string();
        let research_payload = serde_json::json!({
            "hookEventName": "PreToolUse",
            "tool_name": "invoke_subagent",
            "tool_input": { "TypeName": "research", "Prompt": "read files" }
        })
        .to_string();

        // (a) NODE_OPTIONS=--bad-fixture-option + valid browser payload -> MUST deny!
        let denied_raw = run_with_env(
            &browser_payload,
            &[("NODE_OPTIONS", "--bad-fixture-option"), ("NODE_PATH", "/nonexistent/node_modules")],
        );
        let denied: serde_json::Value = serde_json::from_str(denied_raw.trim()).unwrap();
        assert_eq!(denied["decision"], "deny");
        assert_eq!(denied["reason"], DENY_BROWSER_HOOK_REASON);

        // (b) Malformed JSON, empty stdin, non-object JSON, and missing TypeName -> MUST fail closed!
        for bad in ["{not-valid-json", "", "   \n", "[]", r#"{"tool_name":"invoke_subagent","tool_input":{}}"#] {
            let out = run_with_env(bad, &[("NODE_OPTIONS", "--bad-fixture-option")]);
            let parsed: serde_json::Value = serde_json::from_str(out.trim())
                .unwrap_or_else(|e| panic!("expected JSON deny for {bad:?}: {e} ({out:?})"));
            assert_eq!(parsed["decision"], "deny", "must fail closed on {bad:?}");
            assert_eq!(parsed["reason"], DENY_BROWSER_HOOK_FAIL_CLOSED_REASON, "case {bad:?}");
        }

        // (c) Valid non-browser subagent payload WITH NODE_OPTIONS=--bad-fixture-option -> strips NODE_OPTIONS & allows!
        let allowed = run_with_env(
            &research_payload,
            &[("NODE_OPTIONS", "--bad-fixture-option"), ("NODE_PATH", "/nonexistent/node_modules")],
        );
        assert!(
            allowed.trim().is_empty(),
            "non-browser payload should be allowed after stripping NODE_OPTIONS: {allowed:?}"
        );

        // (d) Broken `node` binary on PATH (exiting non-zero or exiting 0 with empty stdout) -> MUST fail closed!
        for (idx, body) in ["#!/bin/sh\nexit 1\n", "#!/bin/sh\nexit 0\n"].into_iter().enumerate() {
            let fake_bin = tmp.path().join(format!("broken-node-{idx}"));
            std::fs::create_dir_all(&fake_bin).unwrap();
            let node_path = fake_bin.join("node");
            std::fs::write(&node_path, body).unwrap();
            std::fs::set_permissions(&node_path, std::fs::Permissions::from_mode(0o755)).unwrap();
            let path_env = format!("{}:/usr/bin:/bin", fake_bin.display());
            let out = run_with_env(&browser_payload, &[("PATH", path_env.as_str())]);
            let parsed: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
            assert_eq!(parsed["decision"], "deny");
            assert_eq!(parsed["reason"], DENY_BROWSER_HOOK_FAIL_CLOSED_REASON);
        }

        // (e) Missing both `node` and `python3` -> MUST fail closed!
        let empty_bin = tmp.path().join("empty-bin");
        std::fs::create_dir_all(&empty_bin).unwrap();
        let out = run_with_env(&browser_payload, &[("PATH", empty_bin.to_string_lossy().as_ref())]);
        let parsed: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(parsed["decision"], "deny");
        assert_eq!(parsed["reason"], DENY_BROWSER_HOOK_FAIL_CLOSED_REASON);
    }

    #[test]
    fn windows_hook_path_validation_and_ps1_fail_closed_markers() {
        assert!(hook_path_unsupported(Path::new(r"C:\Users\me%1\launches\w1"), true));
        assert!(hook_path_unsupported(Path::new(r#"C:\Users\me"1\launches\w1"#), true));
        assert!(!hook_path_unsupported(Path::new(r"C:\Users\me\launches\w1"), true));
        assert!(!hook_path_unsupported(Path::new("/tmp/me%1/launches/w1"), false));
        assert_eq!(deny_browser_hook_command(Path::new(r"C:\Users\me%1\cf4-deny-browser.ps1"), true), None);
        assert!(deny_browser_hook_command(Path::new(r"C:\Users\me\cf4-deny-browser.ps1"), true).is_some());

        let ps1 = deny_browser_hook_script(true);
        assert!(ps1.contains("$ErrorActionPreference = 'Stop'"));
        assert!(!ps1.contains("SilentlyContinue"));
        assert!(ps1.contains(DENY_BROWSER_HOOK_FAIL_CLOSED_REASON));
    }

    #[test]
    fn qm_agy_refusal() {
        use crate::Harness as _;
        let log = include_str!("../../tests/fixtures/records/quota/agy.jsonl");
        let read = crate::Agy.record_refusal(log).unwrap();
        assert_eq!(read.refused, crate::record::Refused::Usage);
        assert_eq!((read.at_ms, read.resets_at_ms), (Some(1_796_140_800_000), Some(1_796_243_102_000)));
        let rate = Agy.record_refusal(&log.replace("Individual quota reached", "RESOURCE_EXHAUSTED")).unwrap();
        assert_eq!((rate.refused, rate.resets_at_ms), (crate::record::Refused::Rate, None));
        for kind in ["USER_INPUT", "PLANNER_RESPONSE", "RUN_COMMAND"] {
            assert_eq!(Agy.record_refusal(&log.replace("ERROR_MESSAGE", kind)), None);
        }
        let answered = serde_json::json!({"type":"PLANNER_RESPONSE","content":"Usage limit reached"});
        assert_eq!(Agy.record_refusal(&format!("{log}\n{answered}")), None);
    }

    #[test]
    fn qm_agy_structured_errors_need_no_prose() {
        use crate::record::Refused;
        use serde_json::json;
        let cases = [
            json!({"type":"ERROR_MESSAGE","status_code":429,"code":"RESOURCE_EXHAUSTED"}),
            json!({"type":"ERROR_MESSAGE","status_code":429}),
            json!({"type":"ERROR_MESSAGE","status":429,"error":"  "}),
            json!({"type":"ERROR_MESSAGE","code":"RESOURCE_EXHAUSTED"}),
            json!({"type":"ERROR_MESSAGE","code":"rate_limit","content":""}),
        ];
        assert_eq!(
            cases.each_ref().map(|step| Agy.record_refusal(&step.to_string()).map(|r| r.refused)),
            [Some(Refused::Rate); 5]
        );
        for step in cases {
            let log = step.to_string();
            assert_eq!(Agy.record_turn_error(&log), None);
            let read = Agy.record_refusal(&log).unwrap();
            assert_eq!((read.said.as_str(), read.resets_at_ms), ("", None));
            let answered = json!({"type":"PLANNER_RESPONSE","content":"OK"});
            assert_eq!(Agy.record_refusal(&format!("{log}\n{answered}")), None);
        }
        for (code, expected) in [("billing_error", Refused::Credits), ("usage_limit_exceeded", Refused::Usage)] {
            let step = json!({"type":"ERROR_MESSAGE","status_code":429,"code":code});
            let read = Agy.record_refusal(&step.to_string()).unwrap();
            assert_eq!((read.refused, read.resets_at_ms), (expected, None));
        }
        let named = json!({"type":"ERROR_MESSAGE","status_code":429,"error":"","content":"Usage limit reached"});
        assert_eq!(Agy.record_refusal(&named.to_string()).unwrap().refused, Refused::Usage);
        for kind in ["USER_INPUT", "PLANNER_RESPONSE", "RUN_COMMAND"] {
            let step = json!({"type":kind,"status_code":429,"code":"RESOURCE_EXHAUSTED","content":"Quota exhausted"});
            assert_eq!(Agy.record_refusal(&step.to_string()), None);
        }
    }
}
