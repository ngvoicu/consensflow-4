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
mod usage;

pub use stop::stop_answer;

use crate::{
    DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchSpec, MemberLaunch, StatusSource,
};

const FLAGS: &[Flag] = &[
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
              again, and any other error ends the turn as it did. When keeping a conversation or \
              for a Chief, a lead or a Counsel, the hooks also tell the board agy's conversation \
              as a session starts (`SessionStart`) and at each turn's first model call \
              (`PreInvocation`). For a Chief, a lead or a Counsel, that `PreInvocation` hook runs \
              `cf4 session-role --turn`, which hands the turn what changed of the team since its \
              conversation was last told (the whole team, the first time), and a word to read its \
              role brief first where its session was not given it as it is now, whether the person \
              typed or the board did, as a step injected the way agy 1.5.30's own hooks guide says \
              (read there, not yet seen in a run); it asks the board nothing between turns, so an \
              idle member stays idle. News past what a hook may print (16,000 bytes) is not \
              printed, and on Windows no hooks are written where the cf4 command's path holds `\"` \
              or `%`: the team is then told with the next inbox read, and a 404 ends the turn",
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
            capabilities: HarnessCapabilities { can_generate_images: true, supports_mcp: false },
            install: InstallPaths {
                home_dirs: &[&[".local", "bin"]],
                windows_local_dir: Some(&["agy", "bin"]),
                managed_bin_env: None,
            },
            asks_folder_trust: false,
            login_args: &[],
        }
    }

    /// Its config folder's skills (it reads no `antigravity/skills`), and the one agents share.
    fn skill_roots(&self, env: &crate::HostEnv<'_>) -> Vec<std::path::PathBuf> {
        let home = env.profile_or_home();
        vec![home.join(".gemini").join("config").join("skills"), home.join(".agents").join("skills")]
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    /// By `agy --help`: `--conversation`, its aliases `-r` and `--resume`, and `--continue`
    /// (`-c`) say which conversation it is to be in.
    fn names_a_conversation(&self, own_args: &[String]) -> bool {
        crate::any_option(own_args, &["--conversation", "-r", "--resume", "--continue", "-c"])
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

    /// Its `settings.json`, under the profile folder on Windows and the home elsewhere: where
    /// agy 1.5.32 reads it, `ANTIGRAVITY_APP_DATA_DIR` or not (its log, 2026-12-16). What it says
    /// of the artifact review is not said over ([`review_policy`]).
    fn global_settings(&self, env: &crate::HostEnv<'_>) -> Option<std::path::PathBuf> {
        Some(env.profile_or_home().join(".gemini").join("antigravity-cli").join("settings.json"))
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
                if let crate::Conversation::TakeUp { name } = conversation {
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
        let role = member.launch_dir.join("role");
        let rule = role.join(".agents").join("rules").join("consensflow-role.md");
        args.extend(["--add-dir".to_owned(), role.to_string_lossy().into_owned()]);
        let mut trusted_dirs = vec![member.cwd.to_string_lossy().into_owned(), role.to_string_lossy().into_owned()];
        if let Some(root) = member.specmint.and_then(|s| s.own_root.as_deref()) {
            let root_str = root.to_string_lossy().into_owned();
            args.extend(["--add-dir".to_owned(), root_str.clone()]);
            trusted_dirs.push(root_str);
        }
        // Without asking first, in the project's folder trusted for this launch, always: a
        // member's own mode is dropped before the launch (`pick_flags`), and its own settings
        // are merged with the launch's (`settings_with`), in a file of the launch's own: what a
        // settings file of theirs holds is not put on the command line.
        args.push("--dangerously-skip-permissions".to_owned());
        let (theirs, own_args) = crate::own_settings_arg(&self.pick_flags(), member.args);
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
        args.extend(own_args);

        let mut files = vec![
            crate::LaunchFile { path: rule, contents: rule_text(member.cwd, member.role_brief) },
            crate::LaunchFile { path: settings, contents: settings_with(theirs, trusted_dirs) },
        ];
        let tells_session = member.conversation.is_some() || member.pre_turn;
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
        if let Some(contents) =
            hooks_json(member.cf4, cfg!(windows), tells_session, member.pre_turn, deny_browser_cmd.as_deref())
        {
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
# ConsensFlow 4: fail-closed deny hook for Antigravity's built-in browser subagent.
FAIL_CLOSED='{"decision":"deny","reason":"Browser Use is managed by ConsensFlow on this host (hook verification failed closed)."}'
PAYLOAD=$(cat) || { printf '%s\n' "$FAIL_CLOSED"; exit 0; }
if [ -z "$PAYLOAD" ]; then
  printf '%s\n' "$FAIL_CLOSED"
  exit 0
fi
unset NODE_OPTIONS NODE_PATH
if command -v node >/dev/null 2>&1; then
  OUT=$(printf '%s' "$PAYLOAD" | node -e '
const fs = require("fs");
const DENY = JSON.stringify({
  decision: "deny",
  reason: "Browser Use is managed by ConsensFlow on this host."
});
const FAIL_CLOSED = JSON.stringify({
  decision: "deny",
  reason: "Browser Use is managed by ConsensFlow on this host (hook verification failed closed)."
});
try {
  const raw = fs.readFileSync(0, "utf8");
  const ev = JSON.parse(raw);
  if (!ev || typeof ev !== "object" || Array.isArray(ev)) {
    process.stdout.write(FAIL_CLOSED + "\n");
    process.exit(0);
  }
  const toolRaw = ev.tool_name ?? ev.toolName ?? ev.tool ?? "";
  if (toolRaw !== "" && typeof toolRaw !== "string") {
    process.stdout.write(FAIL_CLOSED + "\n");
    process.exit(0);
  }
  const tool = toolRaw.trim().toLowerCase();
  if (tool && tool !== "invoke_subagent") {
    process.stdout.write("ALLOW\n");
    process.exit(0);
  }
  const inp = ev.tool_input ?? ev.toolInput ?? ev.input ?? ev.args ?? ev;
  if (!inp || typeof inp !== "object" || Array.isArray(inp)) {
    process.stdout.write(FAIL_CLOSED + "\n");
    process.exit(0);
  }
  const keys = ["TypeName", "typeName", "type_name", "subagent_type", "subagentType", "agent_type", "agentType", "type"];
  let sawKind = false;
  for (const k of keys) {
    if (Object.prototype.hasOwnProperty.call(inp, k) && inp[k] != null) {
      if (typeof inp[k] !== "string") {
        process.stdout.write(FAIL_CLOSED + "\n");
        process.exit(0);
      }
      sawKind = true;
      if (inp[k].trim().toLowerCase() === "browser") {
        process.stdout.write(DENY + "\n");
        process.exit(0);
      }
    }
  }
  if (!sawKind) {
    process.stdout.write(FAIL_CLOSED + "\n");
    process.exit(0);
  }
  process.stdout.write("ALLOW\n");
  process.exit(0);
} catch (_) {
  process.stdout.write(FAIL_CLOSED + "\n");
  process.exit(0);
}
' 2>/dev/null)
  RC=$?
  if [ "$RC" -eq 0 ]; then
    case "$OUT" in
      ALLOW)
        exit 0
        ;;
      '{"decision":"deny"'*)
        printf '%s\n' "$OUT"
        exit 0
        ;;
    esac
  fi
  printf '%s\n' "$FAIL_CLOSED"
  exit 0
fi
if command -v python3 >/dev/null 2>&1; then
  OUT=$(printf '%s' "$PAYLOAD" | python3 -I -c '
import json, sys
DENY = json.dumps({"decision": "deny", "reason": "Browser Use is managed by ConsensFlow on this host."}, separators=(",", ":"))
FAIL_CLOSED = json.dumps({"decision": "deny", "reason": "Browser Use is managed by ConsensFlow on this host (hook verification failed closed)."}, separators=(",", ":"))
try:
    ev = json.load(sys.stdin)
    if not isinstance(ev, dict):
        print(FAIL_CLOSED)
        sys.exit(0)
    tool_raw = ""
    for k in ("tool_name", "toolName", "tool"):
        if k in ev and ev[k] is not None:
            tool_raw = ev[k]
            break
    if not isinstance(tool_raw, str):
        print(FAIL_CLOSED)
        sys.exit(0)
    tool = tool_raw.strip().lower()
    if tool and tool != "invoke_subagent":
        print("ALLOW")
        sys.exit(0)
    inp = ev
    for k in ("tool_input", "toolInput", "input", "args"):
        if k in ev and ev[k] is not None:
            inp = ev[k]
            break
    if not isinstance(inp, dict):
        print(FAIL_CLOSED)
        sys.exit(0)
    saw_kind = False
    for k in ("TypeName", "typeName", "type_name", "subagent_type", "subagentType", "agent_type", "agentType", "type"):
        if k in inp and inp[k] is not None:
            if not isinstance(inp[k], str):
                print(FAIL_CLOSED)
                sys.exit(0)
            saw_kind = True
            if inp[k].strip().lower() == "browser":
                print(DENY)
                sys.exit(0)
    if not saw_kind:
        print(FAIL_CLOSED)
        sys.exit(0)
    print("ALLOW")
    sys.exit(0)
except Exception:
    print(FAIL_CLOSED)
    sys.exit(0)
' 2>/dev/null)
  RC=$?
  if [ "$RC" -eq 0 ]; then
    case "$OUT" in
      ALLOW)
        exit 0
        ;;
      '{"decision":"deny"'*)
        printf '%s\n' "$OUT"
        exit 0
        ;;
    esac
  fi
  printf '%s\n' "$FAIL_CLOSED"
  exit 0
fi
printf '%s\n' "$FAIL_CLOSED"
exit 0
"#;

const DENY_BROWSER_HOOK_PS1: &str = r#"$ErrorActionPreference = 'Stop'
$deny = '{"decision":"deny","reason":"Browser Use is managed by ConsensFlow on this host."}'
$failClosed = '{"decision":"deny","reason":"Browser Use is managed by ConsensFlow on this host (hook verification failed closed)."}'
try {
    $raw = [Console]::In.ReadToEnd()
    if ([string]::IsNullOrWhiteSpace($raw)) {
        Write-Output $failClosed
        exit 0
    }
    $ev = $raw | ConvertFrom-Json
    if ($null -eq $ev -or $ev -isnot [PSCustomObject]) {
        Write-Output $failClosed
        exit 0
    }
    $tool = ''
    foreach ($k in @('tool_name', 'toolName', 'tool')) {
        if ($ev.PSObject.Properties.Name -contains $k -and $null -ne $ev.$k) {
            if ($ev.$k -isnot [string]) {
                Write-Output $failClosed
                exit 0
            }
            $tool = $ev.$k.Trim().ToLowerInvariant()
            break
        }
    }
    if ($tool -and $tool -ne 'invoke_subagent') {
        exit 0
    }
    $inp = $ev
    foreach ($k in @('tool_input', 'toolInput', 'input', 'args')) {
        if ($ev.PSObject.Properties.Name -contains $k -and $null -ne $ev.$k) {
            $inp = $ev.$k
            break
        }
    }
    if ($null -eq $inp -or $inp -isnot [PSCustomObject]) {
        Write-Output $failClosed
        exit 0
    }
    $sawKind = $false
    foreach ($k in @('TypeName', 'typeName', 'type_name', 'subagent_type', 'subagentType', 'agent_type', 'agentType', 'type')) {
        if ($inp.PSObject.Properties.Name -contains $k -and $null -ne $inp.$k) {
            if ($inp.$k -isnot [string]) {
                Write-Output $failClosed
                exit 0
            }
            $sawKind = $true
            if ($inp.$k.Trim().ToLowerInvariant() -eq 'browser') {
                Write-Output $deny
                exit 0
            }
        }
    }
    if (-not $sawKind) {
        Write-Output $failClosed
        exit 0
    }
    exit 0
} catch {
    Write-Output $failClosed
    exit 0
}
"#;

/// Per-launch `.agents/hooks.json` in `<launch>/role`. Every launch's runs `cf4 session-role
/// --stop` on `Stop` ([`stop_answer`], `ITR-04`). With `tells_session`, it runs `cf4 session-role
/// --quiet` on `SessionStart` and on each turn's first `PreInvocation`, so the board learns agy's
/// `conversation_id` as soon as the window opens (and again on `/new`), before any board command
/// is called. With `turn` (`MemberLaunch::pre_turn`, `BCC-05`), `PreInvocation` runs `cf4
/// session-role --turn` instead, which tells the session too and hands the turn what changed of
/// the team as it starts. With `deny_browser_cmd`, adds a `PreToolUse` deny group matching
/// `invoke_subagent` (`BCU-07`). Never writes to `~/.gemini` or the project's own `.agents`.
fn hooks_json(
    cf4: &std::path::Path,
    windows: bool,
    tells_session: bool,
    turn: bool,
    deny_browser_cmd: Option<&str>,
) -> Option<String> {
    // agy's own hooks guide: each of these events takes its handlers in a flat list.
    let handler =
        |command: String| serde_json::json!([{ "type": "command", "command": command, "timeout": HOOK_SECONDS }]);
    let mut hooks = serde_json::Map::new();
    if let Some(stop_cmd) = crate::session_role::stop_command(cf4, windows) {
        hooks.insert("Stop".to_owned(), handler(stop_cmd));
        if tells_session {
            if let Some(quiet_cmd) = crate::session_role::capture_command(cf4, windows) {
                let quiet = handler(quiet_cmd);
                let pre = if turn {
                    crate::session_role::turn_command(cf4, windows).map(handler)
                } else {
                    Some(quiet.clone())
                };
                if let Some(pre) = pre {
                    hooks.insert("PreInvocation".to_owned(), pre);
                    hooks.insert("SessionStart".to_owned(), quiet);
                }
            }
        }
    }
    if let Some(deny_cmd) = deny_browser_cmd {
        hooks.insert(
            "PreToolUse".to_owned(),
            serde_json::json!([{
                "matcher": "invoke_subagent",
                "hooks": [{ "type": "command", "command": deny_cmd, "timeout": HOOK_SECONDS }],
            }]),
        );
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
            specmint: None,
            pre_turn: false,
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
            specmint: None,
            pre_turn: false,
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
        for harness in crate::all().into_iter().filter(|harness| harness.id() != "agy") {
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
            specmint: None,
            pre_turn: false,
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
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agy/live/models.txt");
        let listing = models_listed(&std::fs::read_to_string(file).unwrap(), 1).unwrap();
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

    #[test]
    fn session_start_hook_is_written_in_role_folder_only_when_keeping_conversation() {
        let new = launched(Some(crate::Conversation::New { name: "ignored" }), &[]);
        let parsed = hooks_of(&new);
        let entry = &parsed["consensflow"]["SessionStart"][0];
        assert_eq!(entry["type"], "command");
        assert_eq!(entry["timeout"], 10);
        assert!(entry["command"].as_str().unwrap().contains("session-role --quiet"), "{entry}");
        assert_eq!(parsed["consensflow"]["PreInvocation"][0], *entry);

        // Asked for none, the board is told no session.
        let none = hooks_of(&launched(None, &[]));
        assert_eq!(none["consensflow"].as_object().unwrap().keys().collect::<Vec<_>>(), ["Stop"]);

        // Explicit Unix and Windows formatting (same binary logic on every OS).
        let unix: serde_json::Value =
            serde_json::from_str(&hooks_json(Path::new("/a b/cf4"), false, true, false, None).unwrap()).unwrap();
        assert_eq!(unix["consensflow"]["SessionStart"][0]["command"], "'/a b/cf4' session-role --quiet");
        let win: serde_json::Value =
            serde_json::from_str(&hooks_json(Path::new(r"C:\a b\cf4.exe"), true, true, false, None).unwrap()).unwrap();
        assert_eq!(win["consensflow"]["SessionStart"][0]["command"], r#""C:\a b\cf4.exe" session-role --quiet"#);
        assert_eq!(hooks_json(Path::new(r"C:\bad%dir\cf4.exe"), true, true, false, None), None);
    }

    /// `ITR-04`: a 404 of the model service can end a turn in any agy terminal, so each launch
    /// has the `Stop` hook: a conversation kept, taken up, or named by the member's own
    /// arguments (none is kept then), a standing seat's or not.
    #[test]
    fn every_launch_has_the_hook_that_goes_on_after_a_404_in_the_flat_form_of_each_system() {
        let stop = |command: &str| serde_json::json!([{ "type": "command", "command": command, "timeout": 10 }]);
        let conversations =
            [None, Some(crate::Conversation::New { name: "n" }), Some(crate::Conversation::TakeUp { name: "c-1" })];
        for conversation in conversations {
            for pre_turn in [false, true] {
                let spec = Agy.launch(&MemberLaunch {
                    conversation,
                    pre_turn,
                    launch_dir: Path::new("/launch/w1"),
                    cf4: Path::new("/bin/cf4"),
                    ..crate::tests::member_launch(&[], false)
                });
                let command = crate::session_role::stop_command(Path::new("/bin/cf4"), cfg!(windows)).unwrap();
                assert_eq!(hooks_of(&spec)["consensflow"]["Stop"], stop(&command), "{conversation:?} {pre_turn}");
            }
        }
        for tells_session in [false, true] {
            let hooks = |cf4, windows| -> Option<serde_json::Value> {
                hooks_json(Path::new(cf4), windows, tells_session, false, None)
                    .map(|text| serde_json::from_str(&text).unwrap())
            };
            let unix = hooks("/Applications/ConsensFlow 4.app/it's/cf4", false).unwrap();
            assert_eq!(
                unix["consensflow"]["Stop"],
                stop(r"'/Applications/ConsensFlow 4.app/it'\''s/cf4' session-role --stop")
            );
            let windows = hooks(r"C:\Program Files\ConsensFlow 4\cf4.exe", true).unwrap();
            assert_eq!(
                windows["consensflow"]["Stop"],
                stop(r#""C:\Program Files\ConsensFlow 4\cf4.exe" session-role --stop"#)
            );
            // What `cmd.exe` would read otherwise than meant: no hooks at all.
            assert_eq!(hooks(r"C:\bad%dir\cf4.exe", true), None);
        }
    }

    /// `BCC-05`: a Chief's, a lead's or a Counsel's own terminal (`pre_turn`) has hooks.json
    /// written, kept conversation or not, its `PreInvocation` running `cf4 session-role --turn`
    /// (which tells the session too) and its `SessionStart` still the quiet capture.
    #[cfg(unix)]
    #[test]
    fn a_standing_seats_hooks_hand_each_turn_its_team_news_before_its_first_model_call() {
        let standing = |conversation| {
            let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
            Agy.launch(&MemberLaunch {
                conversation,
                pre_turn: true,
                agent_env: &agent_env,
                cf4: Path::new("/a b/cf4"),
                launch_dir: Path::new("/launch/w1"),
                ..crate::tests::member_launch(&[], false)
            })
        };
        for conversation in [None, Some(crate::Conversation::New { name: "ignored" })] {
            assert_eq!(
                hooks_of(&standing(conversation)),
                serde_json::json!({ "consensflow": {
                    "SessionStart": [{ "type": "command", "command": "'/a b/cf4' session-role --quiet", "timeout": 10 }],
                    "PreInvocation": [{ "type": "command", "command": "'/a b/cf4' session-role --turn", "timeout": 10 }],
                    "Stop": [{ "type": "command", "command": "'/a b/cf4' session-role --stop", "timeout": 10 }],
                } }),
                "{conversation:?}"
            );
        }
        let win: serde_json::Value =
            serde_json::from_str(&hooks_json(Path::new(r"C:\a b\cf4.exe"), true, true, true, None).unwrap()).unwrap();
        assert_eq!(win["consensflow"]["PreInvocation"][0]["command"], r#""C:\a b\cf4.exe" session-role --turn"#);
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

    #[cfg(unix)]
    #[test]
    fn deny_browser_hook_script_denies_browser_subagent_and_allows_others() {
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("cf4-deny-browser.sh");
        // Write with mode 0o600 (non-executable, matching launch_files::write_file!).
        std::fs::write(&script, deny_browser_hook_script(false)).unwrap();
        let run = |payload: &str, stripped_path: bool| {
            use std::io::Write as _;
            let mut prog = cf_process::Program::new("/bin/sh").arg(&script);
            if stripped_path {
                prog = prog.env("PATH", "/usr/bin:/bin");
            }
            let mut child = prog.spawn_piped_all().unwrap();
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(payload.as_bytes()).unwrap();
            }
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8(out.stdout).unwrap()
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
            "tool_input": { "TypeName": "research", "Prompt": "check browser docs" }
        })
        .to_string();
        let search_payload = serde_json::json!({
            "hookEventName": "PreToolUse",
            "tool_name": "search_web",
            "tool_input": { "query": "browser" }
        })
        .to_string();

        for stripped in [false, true] {
            let denied: serde_json::Value = serde_json::from_str(&run(&browser_payload, stripped)).unwrap();
            assert_eq!(denied["decision"], "deny");
            assert_eq!(denied["reason"], DENY_BROWSER_HOOK_REASON);
            assert!(run(&research_payload, stripped).trim().is_empty(), "research subagent must be allowed");
            assert!(run(&search_payload, stripped).trim().is_empty(), "search_web must be allowed");
        }
    }

    #[cfg(unix)]
    #[test]
    fn deny_browser_hook_script_fails_closed_and_strips_node_options() {
        use std::io::Write as _;
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("cf4-deny-browser.sh");
        std::fs::write(&script, deny_browser_hook_script(false)).unwrap();

        let run_with_env = |payload: &str, extra_env: &[(&str, &str)]| -> String {
            let mut prog = cf_process::Program::new("/bin/sh").arg(&script);
            for &(k, v) in extra_env {
                prog = prog.env(k, v);
            }
            let mut child = prog.spawn_piped_all().unwrap();
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(payload.as_bytes()).unwrap();
            }
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "hook must exit 0 cleanly: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8(out.stdout).unwrap()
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
