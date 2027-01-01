//! Claude Code.
//!
//! Claude Code reports its status when the terminal answers its question, which the host
//! does. It has no door of its own that can be used from outside, so the board's one line is
//! typed. It has no flag that trusts a folder for one launch: a team member works in the
//! project's own folder, which the person trusts in Claude Code once, as for their own use. A
//! team member acts without asking first, in Claude Code's own mode for it.

pub mod quota;
mod record;

use crate::hook::{Asked, Syntax};
use crate::{
    Conversation, DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchFile, LaunchSpec,
    MemberLaunch, Named, ProbeOutcome, StatusSource,
};

const DISABLE_AUTO_MEMORY: &str = "CLAUDE_CODE_DISABLE_AUTO_MEMORY";

const FLAGS: &[Flag] = &[
    Flag {
        flag: "CLAUDE_CODE_DISABLE_AUTO_MEMORY=1",
        why: "disable auto memory in both the process and settings environments alongside autoMemoryEnabled=false",
    },
    Flag {
        flag: "--mcp-config <launch folder>/mcp.json",
        why: "the board's MCP server, beside the person's own",
    },
    Flag {
        flag: "--allowedTools mcp__cf-board,Bash(cf4 inbox),Bash(cf4 task *),Bash(cf4 history *),Bash(cf4 ask *),Bash(cf4 answer *),Bash(cf4 say *),Bash(cf4 board)",
        why: "the board's own tools, and the cf4 commands a team member has, named as allowed; \
              in the mode below nothing asks anyway",
    },
    Flag {
        flag: "--disallowedTools AskUserQuestion",
        why: "withholds the question tool for task takers, who ask on the board",
    },
    Flag {
        flag: "--append-system-prompt-file <launch folder>/role.md",
        why: "adds the team member's place on the board, written in a file of the launch's own, to \
              Claude Code's own instructions; nothing of them is replaced. A file, so that the \
              command line stays short (a Windows batch launcher's too); on a fresh start, \
              `-p --resume` and an interactive `--resume` alike (seen live)",
    },
    Flag {
        flag: "--system-prompt-snapshot off",
        why: "ensures an updated role file takes effect on --resume after team edits \
              instead of replaying a snapshotted prompt from turn 1",
    },
    Flag {
        flag: "--permission-mode bypassPermissions",
        why: "Claude Code's own mode for acting without asking first, as ConsensFlow 3 starts every \
              team member, so that none waits on a question nobody watches; the checks Claude \
              Code keeps in that mode stay. Always: a mode among the team member's own arguments \
              is dropped (the settings below are what skip its one-time acceptance dialog)",
    },
    Flag {
        flag: "--settings <launch folder>/settings.json",
        why: "settings for this launch, in a file of the launch's own, which Claude Code merges with \
              the person's own user and project settings: bypassPermissions without its one-time \
              acceptance dialog; a PreToolUse hook on the board's \
              own tools alone (`cf4 session-role --guard`), which denies them to Claude Code's \
              sub-agents: they would otherwise read and write the board as the team member; for a \
              task on Claude Code 2.1.319 or later, permissions.denyInsteadOfPrompting, which denies \
              at once what would wait for an approval (an `ask` rule, a removal its safety check \
              stops), and leaves out its question and plan tools; for any other launch or version, a \
              PermissionRequest hook (`cf4 session-role --permission-timeout`, 120s default with \
              135s hook timeout) that runs concurrently with the TUI so timely human decisions win \
              immediately, skips AskUserQuestion/ExitPlanMode/EnterPlanMode, and denies only a \
              still-pending unattended tool call without interrupting the agent (closing the missing \
              countdown on background subagents / async forks in bypassPermissions); where the \
              conversation is kept, and for the Chief or Counsel, \
              a quiet SessionStart hook (`cf4 session-role --quiet`; each hook in Claude Code's exec form on Windows, \
              read by no shell) beside the person's own hooks, so that the board hears \
              the session a `/clear` begins in the terminal, and hands the Chief or Counsel the whole \
              team again after a compaction; for the Chief or Counsel, a \
              UserPromptSubmit hook (`cf4 session-role --turn`, in the same form) that hands each \
              turn, as it starts, what changed of the team since its conversation was last told \
              (the whole team, the first time), and a word to read its role brief first where its \
              session was not given it as it is now, whether the person typed or the board did; for \
              whoever takes tasks, UserPromptSubmit marks the start without naming a session. \
              PostToolUse (`cf4 session-role --mid-turn`) marks turns started by background notifications \
              and says how many messages wait. \
              A silent Stop hook (`cf4 session-role --stop`) reports an open prompt while background tasks \
              run. Replies are read from Claude Code's transcript. For a task only, ask Claude Code to \
              leave the session paused when a usage limit resets. StopFailure reports refusals. The \
              status line reads subscription usage and forwards an existing command when supported. \
              A file, so that a Windows batch launcher's `cmd.exe` sees \
              no JSON quotes. Claude Code takes one --settings, the last: the team member's own \
              (inline, or the file it names, read at each launch and never written) is these \
              settings, with the board's put in them and its hooks beside the board's",
    },
    Flag {
        flag: "--session-id <a name the board made>",
        why: "the conversation's name, given as it starts, so that the team member comes back to it; \
              left out when the team member's own arguments say which conversation it is to be in",
    },
    Flag {
        flag: "--resume <that name>",
        why: "in place of --session-id, when the team member comes back to its conversation",
    },
    Flag {
        flag: "--model <model>",
        why: "only when the team member names a model",
    },
    Flag {
        flag: "--effort <effort>",
        why: "only when the team member's model was picked at an effort: Claude Code's own, for \
              this session",
    },
];

/// The `cf4` commands a member's agent runs, as Claude Code's allow rules name them.
const MEMBER_COMMANDS: &[&str] = &["inbox", "task *", "history *", "ask *", "answer *", "say *", "board"];

/// How Claude Code's models are read, as the person could run it: one `claude -p` over
/// stream-json, asked its SDK's `initialize`, which lists the models and the efforts each takes.
/// No turn is asked for, so no model is called and nothing is spent.
const MODELS_HOW: &str = "claude -p --input-format stream-json: the SDK's initialize control request";

/// What a failure of the read names the program as.
const MODELS_WHAT: &str = "claude -p";

/// What `claude -p` is started with for the read: stream-json both ways, and nothing it need not
/// load or keep (no MCP server, no browser, no session saved).
const MODELS_ARGS: [&str; 9] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--strict-mcp-config",
    "--no-chrome",
    "--no-session-persistence",
];

/// What the `initialize` answer's `response` lists, read at `at`, as ConsensFlow 3 reads it.
/// Each model's id is its `resolvedModel` (`claude-opus-5-5`), what a launch passes: an alias
/// (`opus`) moves with Claude's releases. The `default` row is a pointer, not a model: it is left
/// out, and the model it resolves to is the one marked default. A row Claude Code will not run is
/// listed, marked so. Fails where it lists no model.
fn models_listed(response: &serde_json::Value, at: i64) -> Result<cf_proto::ModelListing, String> {
    use serde_json::Value;
    let rows =
        response.get("models").and_then(Value::as_array).ok_or("Claude Code's initialize answer has no models")?;
    let text = |row: &Value, name: &str| row.get(name).and_then(Value::as_str).map(str::to_owned);
    let pointed = rows
        .iter()
        .find(|row| text(row, "value").as_deref() == Some("default"))
        .and_then(|row| text(row, "resolvedModel"));
    let mut models: Vec<cf_proto::ModelChoice> = Vec::new();
    for row in rows {
        let Some(value) = text(row, "value").filter(|value| value != "default") else {
            continue;
        };
        let id = text(row, "resolvedModel").unwrap_or(value);
        if models.iter().any(|model| model.id == id) {
            continue;
        }
        let efforts = if row.get("supportsEffort") == Some(&Value::Bool(false)) {
            Vec::new()
        } else {
            row.get("supportedEffortLevels")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|word| word.as_str().map(str::to_owned))
                .collect()
        };
        models.push(cf_proto::ModelChoice {
            label: text(row, "displayName").unwrap_or_else(|| id.clone()),
            efforts,
            marked_default: pointed.as_deref() == Some(id.as_str()),
            disabled: row.get("disabled") == Some(&serde_json::Value::Bool(true)),
            ..cf_proto::ModelChoice::new(id.clone(), "")
        });
    }
    if models.is_empty() {
        return Err("Claude Code lists no model".to_owned());
    }
    Ok(cf_proto::ModelListing::read(models, at, MODELS_HOW))
}

/// The read's conversation: `initialize` written as it starts, then the lines passed over until
/// its answer. Lines that are no JSON, and events before the answer, are passed over.
#[derive(Default)]
struct ModelsAsked {
    /// The answer's own `response`, once it came.
    answer: Option<serde_json::Value>,
}

impl crate::models::Exchange for ModelsAsked {
    fn start(&mut self) -> Vec<String> {
        let request = serde_json::json!({
            "type": "control_request",
            "request_id": "models",
            "request": { "subtype": "initialize" },
        });
        vec![request.to_string()]
    }

    fn line(&mut self, line: &str, _at_ms: u64) -> Result<crate::models::Step, String> {
        let Ok(answer) = serde_json::from_str::<serde_json::Value>(line) else {
            return Ok(crate::models::Step::Read);
        };
        if answer["type"] != "control_response" || answer["response"]["request_id"] != "models" {
            return Ok(crate::models::Step::Read);
        }
        let response = &answer["response"];
        if response["subtype"] == "error" {
            let said = response["error"].as_str().unwrap_or("no reason given");
            return Err(format!("{MODELS_WHAT} refused initialize: {said}"));
        }
        self.answer = Some(response["response"].clone());
        Ok(crate::models::Step::Done)
    }

    fn listing(self: Box<Self>, ended: &crate::models::Ended) -> Result<cf_proto::ModelListing, String> {
        match &self.answer {
            Some(response) => models_listed(response, ended.at),
            None => Err(crate::models::unanswered(MODELS_WHAT, ended)),
        }
    }
}

/// The CLI forwards the status-line input and output verbatim when this command is present.
pub const USER_STATUSLINE_CMD: &str = "CF4_USER_STATUSLINE_CMD";

fn status_line_command(cf4: &std::path::Path, windows: bool) -> Option<String> {
    let path = cf4.to_str()?;
    if !windows {
        return Some(format!("{} session-role --status-line", crate::sh_quoted(path)));
    }
    // Claude may use either Git Bash or PowerShell. Use forward slashes and avoid interpolation
    // by either outer shell. PowerShell needs its call operator for a quoted executable.
    let path = path.replace('\\', "/");
    if path.contains(['"', '$', '`', '!', '\r', '\n']) {
        return None;
    }
    let path = path.replace('\'', "''");
    Some(format!(r#"powershell.exe -NoProfile -NonInteractive -Command "& '{path}' session-role --status-line""#))
}

/// A member's explicit command takes precedence over the user's. Keep its presentation options.
/// Leave unknown formats, unreadable settings and existing wrappers alone.
fn wrap_status_line(
    member: &MemberLaunch<'_>,
    settings: &mut serde_json::Value,
    env: &mut Vec<(String, String)>,
) -> Option<()> {
    let command = status_line_command(member.cf4, cfg!(windows))?;
    let existing = match settings.get("statusLine") {
        Some(own) => Some(own.clone()),
        None => crate::session_role::own_object(member.global_settings, true)?.remove("statusLine"),
    };
    let mut line = match existing {
        Some(line) => {
            if line["type"] != "command" || line.get("args").is_some() {
                return None;
            }
            let original = line["command"].as_str()?;
            if original.trim().is_empty() || original.contains("session-role --status-line") || original.contains('\0')
            {
                return None;
            }
            env.push((USER_STATUSLINE_CMD.to_owned(), original.to_owned()));
            line
        }
        None => serde_json::json!({"type": "command"}),
    };
    line["command"] = command.into();
    settings["statusLine"] = line;
    Some(())
}

/// The first version that takes `permissions.denyInsteadOfPrompting` (its changelog; seen live on
/// 2.1.357).
const DENIES_PROMPTS_SINCE: [u32; 3] = [2, 1, 319];

/// What a task's role ends with where Claude Code denies what would prompt. Its own denial says the
/// call was not made and to tell the user: here that is whoever reads the task's result.
const DENIED_CALLS: &str = "\n\n## Denied calls\n\nNobody approves tool calls in this terminal: Claude Code \
     denies at once what would need it. Name each step that stayed undone so once in your task result, \
     and never report its check as passed.";

/// Whether the launch is a task's: the host adds `CF4_TASK` only for those.
fn is_task(member: &MemberLaunch<'_>) -> bool {
    member.agent_env.iter().any(|(key, _)| key == "CF4_TASK")
}

/// Whether the Claude Code that printed `said` for `--version` (`2.1.357 (Claude Code)`) denies
/// what would prompt. Anything else it may print proves nothing.
fn denies_prompts(said: &str) -> bool {
    let version = || {
        let numbers = said.trim().strip_suffix("(Claude Code)")?.trim_end().split('.');
        let numbers: Vec<u32> = numbers.map(|number| number.parse().ok()).collect::<Option<_>>()?;
        <[u32; 3]>::try_from(numbers).ok()
    };
    version().is_some_and(|version| version >= DENIES_PROMPTS_SINCE)
}

/// The settings a launch adds (`--settings <launch folder>/settings.json`): bypassPermissions
/// without its one-time acceptance dialog. What would still wait for an approval is denied: at once
/// by Claude Code itself (`deny_prompts`), or else by a `PermissionRequest` hook once nobody
/// answered it. A `PreToolUse` hook keeps the board's
/// tools from Claude Code's sub-agents, which share this terminal's MCP servers (their events
/// alone name an `agent_id`; 2.1.347). A kept conversation gets a quiet
/// SessionStart hook that tells the host the session each start, resume and `/clear` is in
/// (`ARCH-13`). A task notification can start a turn without `UserPromptSubmit`, so every
/// launch also reports `PostToolUse` and hears how many new messages wait.
/// All launches report a prompt left open with background work at `Stop` ([`leaves_work_running`]).
/// Claude Code 2.1.341 merges `--settings` hooks with the person's own user and project hooks:
/// none of theirs is read, replaced or copied. It reads one `--settings` of a launch, the last
/// (2.1.346, fresh and resumed): a member's own (`theirs`, `m-3430`) are these settings, with
/// the board's put in them; their own hooks run beside the board's. On Windows the hook is in
/// Claude Code's exec form, which no shell reads: there Claude Code runs a shell-form hook in
/// PowerShell (without Git Bash), which reads a quoted path followed by words as an error.
fn settings_json(
    member: &MemberLaunch<'_>,
    windows: bool,
    theirs: serde_json::Map<String, serde_json::Value>,
    claude_caps: &crate::capabilities::ClaudeLaunchCapabilities,
    deny_prompts: bool,
) -> serde_json::Value {
    let mut settings = theirs;
    if !member.native_memory_enabled {
        settings.insert("autoMemoryEnabled".to_owned(), false.into());
        // Settings can override the inherited environment, including an explicit opt-in of "0".
        let mut env = match settings.remove("env") {
            Some(serde_json::Value::Object(env)) => env,
            _ => serde_json::Map::new(),
        };
        env.insert(DISABLE_AUTO_MEMORY.to_owned(), "1".into());
        settings.insert("env".to_owned(), env.into());
    }
    let mut permissions = match settings.remove("permissions") {
        Some(serde_json::Value::Object(permissions)) => permissions,
        _ => serde_json::Map::new(),
    };
    permissions.insert("defaultMode".to_owned(), "bypassPermissions".into());
    if deny_prompts {
        permissions.insert("denyInsteadOfPrompting".to_owned(), true.into());
    }
    if !claude_caps.permissions_deny.is_empty() {
        let mut deny = match permissions.remove("deny") {
            Some(serde_json::Value::Array(deny)) => deny,
            _ => Vec::new(),
        };
        for rule in &claude_caps.permissions_deny {
            let val = serde_json::Value::from(rule.as_str());
            if !deny.contains(&val) {
                deny.push(val);
            }
        }
        permissions.insert("deny".to_owned(), deny.into());
    }
    settings.insert("permissions".to_owned(), permissions.into());
    if !claude_caps.denied_mcp_servers.is_empty() {
        let mut denied = match settings.remove("deniedMcpServers") {
            Some(serde_json::Value::Array(denied)) => denied,
            _ => Vec::new(),
        };
        for server in &claude_caps.denied_mcp_servers {
            let already = denied
                .iter()
                .any(|entry| entry.get("serverName").and_then(serde_json::Value::as_str) == Some(server.as_str()));
            if !already {
                denied.push(serde_json::json!({ "serverName": server }));
            }
        }
        settings.insert("deniedMcpServers".to_owned(), denied.into());
    }
    settings.insert("skipDangerousModePermissionPrompt".to_owned(), true.into());
    // This launch preference cannot guarantee a stop: an older client or managed policy may
    // ignore it.
    if is_task(member) {
        settings.insert("autoContinueAtUsageLimit".to_owned(), false.into());
    }
    let quiet = (member.conversation.is_some() || member.pre_turn).then_some(("SessionStart", "", Asked::Quiet));
    let unanswered = (!deny_prompts).then_some(("PermissionRequest", "", Asked::PermissionTimeout));
    let submit = if member.pre_turn { Asked::Turn } else { Asked::MidTurn };
    let syntax = if windows { Syntax::Exec } else { Syntax::Posix };
    let groups: Vec<_> = [
        ("Stop", "", Asked::Stop),
        ("StopFailure", "", Asked::StopFailure),
        ("PreToolUse", BOARD_MCP_MATCHER, Asked::Guard),
        ("UserPromptSubmit", "", submit),
        ("PostToolUse", "", Asked::MidTurn),
    ]
    .into_iter()
    .chain(unanswered)
    .chain(quiet)
    .filter_map(|(event, matcher, asked)| Some((event, syntax.group(matcher, member.cf4, asked)?)))
    .collect();
    // Their hooks where Claude Code would read them so, the board's alone where not.
    let hooks = crate::session_role::with_groups(settings.remove("hooks"), groups.clone(), true)
        .or_else(|| crate::session_role::with_groups(None, groups, true))
        .unwrap_or_default();
    settings.insert("hooks".to_owned(), hooks.into());
    settings.into()
}

/// Claude Code 2.1.358 can keep reporting `working` after the root agent has stopped.
/// Running and pending tasks count. Session crons are scheduled wakeups. User Stop hooks
/// run in parallel and can still continue the turn after we report the prompt open.
pub fn leaves_work_running(event: &[u8]) -> bool {
    let Some(event) = crate::session_role::own_event(event) else { return false };
    event["hook_event_name"] == "Stop"
        && event["background_tasks"].as_array().is_some_and(|tasks| {
            tasks.iter().any(|task| matches!(task["status"].as_str(), Some("running" | "pending")))
        })
}

/// The board's tools, as Claude Code names those of its server (`cf-board`) to a hook's matcher.
/// The guard covers these alone: a sub-agent that runs `cf4` in `Bash` still has the team member's
/// `CF4_MEMBER`, as Claude Code (2.1.347) sets no environment variable that marks a sub-agent.
const BOARD_MCP_MATCHER: &str = "^mcp__cf-board__";

pub struct Claude;

impl Harness for Claude {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn meta(&self) -> HarnessMeta {
        HarnessMeta {
            id: "claude",
            display_name: "Claude Code",
            program: "claude",
            capabilities: HarnessCapabilities {
                can_generate_images: false,
                can_generate_videos: false,
                supports_mcp: true,
            },
            install: InstallPaths {
                home_dirs: &[&[".local", "bin"], &[".claude", "local"]],
                windows_local_dir: None,
                managed_bin_env: None,
            },
            asks_folder_trust: true,
            login_args: &["auth", "login"],
        }
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    /// Claude Code asks once at startup whether the terminal takes status reports. Concurrent
    /// starts in a large folder can stall it past the 2 s timeout (`anthropics/claude-code#110826`).
    fn starts_alone(&self) -> bool {
        true
    }

    fn global_settings(&self, env: &crate::HostEnv<'_>) -> Option<std::path::PathBuf> {
        let dir = env.path("CLAUDE_CONFIG_DIR").unwrap_or_else(|| env.profile_or_home().join(".claude"));
        Some(dir.join("settings.json"))
    }

    /// The file a member's own `--settings` names, merged with the launch's (`settings_json`).
    fn own_settings(&self, _env: &crate::HostEnv<'_>, own_args: &[String]) -> Option<std::path::PathBuf> {
        crate::own_settings_file(&self.pick_flags(), own_args)
    }

    /// By `claude --help` (2.1): the options that say which conversation it is to be in, or
    /// that it is none to come back to.
    fn conversation_flags(&self) -> crate::pick::ConversationFlags {
        crate::pick::ConversationFlags {
            named: &["-r", "--resume", "--session-id", "--from-pr", "--teleport", "--cloud"],
            flags: &["-c", "--continue", "--fork-session", "--bg", "--background", "--no-session-persistence"],
            ..Default::default()
        }
    }

    /// `/clear` (and its aliases `/new`, `/reset`) reset the conversation directly at the prompt
    /// without opening a modal screen.
    fn no_screen_commands(&self) -> &'static [&'static str] {
        &["/clear", "/new", "/reset"]
    }

    /// `--model`, `--effort` (`claude --help`).
    fn pick_flags(&self) -> crate::pick::PickFlags {
        crate::pick::PickFlags {
            model: &["--model"],
            effort: &["--effort"],
            // The role brief's file: a second one replaces the first. A member's own
            // `--append-system-prompt` adds to it, and is kept.
            fixed: crate::pick::Options {
                valued: &["--permission-mode", "--append-system-prompt-file", "--system-prompt-snapshot"],
                // `--restricted` would take away the tools a member works with.
                flags: &["--dangerously-skip-permissions", "--allow-dangerously-skip-permissions", "--restricted"],
                ..Default::default()
            },
            // Claude Code reads one `--settings` of a launch, the last: theirs is merged with the
            // board's (`settings_json`).
            merged: crate::pick::Options { valued: &["--settings"], ..Default::default() },
            ..Default::default()
        }
    }
    /// Read in a config folder of ConsensFlow's own (`model-lists/claude` in its folder), never
    /// the person's `~/.claude`, as ConsensFlow 3 reads it: an `initialize` may write its config,
    /// and the list is the same signed in, signed out and offline. So the person's own
    /// `availableModels` and an organisation's picker policy are not applied.
    fn model_read(&self, place: &crate::models::ReadPlace<'_>) -> Option<crate::models::ModelRead> {
        let config = place.home.join("model-lists").join("claude");
        Some(crate::models::ModelRead {
            program: "claude".to_owned(),
            args: MODELS_ARGS.map(str::to_owned).to_vec(),
            env: vec![
                ("CLAUDE_CONFIG_DIR".to_owned(), config.to_string_lossy().into_owned()),
                ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".to_owned(), "1".to_owned()),
            ],
            cwd: Some(config.clone()),
            pre_dirs: vec![config],
            pre_steps: Vec::new(),
            post_read_files: Vec::new(),
            bound_ms: cf_proto::models::LISTING_TIMEOUT_MS,
            how: MODELS_HOW,
            exchange: Box::<ModelsAsked>::default(),
        })
    }

    /// The transcript of the session it was started on (`--session-id`), as ConsensFlow 3
    /// finds and reads it ([`record`]).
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
    fn status_refusal(&self, said: &str, now_ms: u64) -> Option<crate::record::Refusal> {
        record::api_refusal(None, None, said, Some(now_ms))
    }

    fn quota_scope(&self, model: Option<&str>, refusal: &crate::record::Refusal) -> crate::QuotaScope {
        quota::scope(model, refusal)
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

    /// A task's terminal has nobody to answer a prompt: Claude Code denies it, where its version
    /// can (`DENIES_PROMPTS_SINCE`).
    fn launch_on_installed(
        &self,
        member: &MemberLaunch<'_>,
        caps: &crate::capabilities::LaunchCapabilities,
        version: &dyn Fn() -> Option<String>,
        _accepts: &dyn Fn(&[&str]) -> ProbeOutcome,
    ) -> LaunchSpec {
        let deny_prompts = is_task(member) && version().is_some_and(|said| denies_prompts(&said));
        let mut args = Vec::new();
        let mut files = Vec::new();
        // The commands a member has, one by one: `cf4 *` would also name what is the person's
        // alone, such as stopping the host.
        let mut allowed: Vec<String> = MEMBER_COMMANDS.iter().map(|command| format!("Bash(cf4 {command})")).collect();
        if let Some(mcp) = member.mcp {
            let env: serde_json::Map<String, serde_json::Value> =
                mcp.env.iter().map(|(name, value)| (name.clone(), serde_json::Value::from(value.as_str()))).collect();
            let mut servers = serde_json::Map::new();
            servers.insert(
                mcp.name.clone(),
                serde_json::json!({
                    "type": "stdio",
                    "command": mcp.command,
                    "args": mcp.args,
                    "env": env,
                }),
            );
            let config = member.launch_dir.join("mcp.json");
            args.push("--mcp-config".to_owned());
            args.push(config.to_string_lossy().into_owned());
            files.push(LaunchFile { path: config, contents: serde_json::json!({ "mcpServers": servers }).to_string() });
            allowed.insert(0, format!("mcp__{}", mcp.name));
        }
        // Each of these two takes a list: the option that follows ends it, so that none of
        // the person's own arguments is taken for part of one.
        args.push("--allowedTools".to_owned());
        args.push(allowed.join(","));
        if member.board_only_ask {
            args.extend(["--disallowedTools".to_owned(), "AskUserQuestion".to_owned()]);
        }
        // The role text in a file of the launch's own: only its path is on the command line, so
        // a Windows batch launcher's `cmd.exe` sees no long text and none of its metacharacters.
        let briefed = !member.role_brief.is_empty();
        if briefed {
            let mut role = LaunchFile::role(member.launch_dir, member.role_brief);
            if deny_prompts {
                role.contents.push_str(DENIED_CALLS);
            }
            args.push("--append-system-prompt-file".to_owned());
            args.push(role.path.to_string_lossy().into_owned());
            files.push(role);
            // Disable system prompt snapshotting so an updated role file (team changes)
            // takes effect on --resume (`ARCH-15`); proven live on a fresh start, `-p --resume`
            // and an interactive `--resume` (`T-125`).
            args.extend(["--system-prompt-snapshot".to_owned(), "off".to_owned()]);
        }
        // Acting without asking first, always: a member's own mode is dropped before the launch
        // (`pick_flags`), and its own settings are merged with the launch's (`settings_json`).
        // The mode's one-time acceptance dialog is skipped by the launch's own settings.
        args.extend(["--permission-mode".to_owned(), "bypassPermissions".to_owned()]);
        if caps.claude.no_chrome {
            args.push("--no-chrome".to_owned());
        }
        let mut env = member.agent_env.to_vec();
        if !member.native_memory_enabled {
            env.retain(|(key, _)| key != DISABLE_AUTO_MEMORY);
            env.push((DISABLE_AUTO_MEMORY.to_owned(), "1".to_owned()));
        }
        let (theirs, own_args) = crate::own_settings_arg(&self.pick_flags(), member.args);
        {
            let own = theirs.as_ref().and_then(|value| crate::own_settings_object(value, member.own_settings));
            let readable = theirs.is_none() || own.is_some();
            let mut settings =
                settings_json(member, cfg!(windows), own.unwrap_or_default(), &caps.claude, deny_prompts);
            if readable {
                wrap_status_line(member, &mut settings, &mut env);
            }
            // In a file of the launch's own, as `mcp.json` and `role.md` are: a Windows batch
            // launcher's `cmd.exe` sees no JSON quotes on the command line.
            let path = member.launch_dir.join("settings.json");
            args.push("--settings".to_owned());
            args.push(path.to_string_lossy().into_owned());
            files.push(LaunchFile { path, contents: settings.to_string() });
        }
        if let Some(model) = member.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        // Claude Code's effort "for the current session".
        if let Some(effort) = member.effort {
            args.extend(["--effort".to_owned(), effort.to_owned()]);
        }
        // The conversation: named as it starts, and taken up by that name later. Claude Code
        // ends at once when asked to resume a name it has no conversation for (one that
        // never had a turn; one it was kept from saving): the host then starts a new one.
        let named = match member.conversation {
            Some(Conversation::New { name }) => {
                args.extend(["--session-id".to_owned(), name.to_owned()]);
                Named::AsAsked
            }
            Some(Conversation::TakeUp { name } | Conversation::TakeUpFile { name, .. }) => {
                args.extend(["--resume".to_owned(), name.to_owned()]);
                Named::AsAsked
            }
            None => Named::NotKept,
        };
        args.extend(own_args);

        LaunchSpec {
            conversation: named,
            program: "claude".to_owned(),
            args,
            // Claude Code hands its own environment to the commands the agent runs.
            env,
            files,
            door: DeliveryDoor::TypedLine { enter_after_ms: 300 },
            status: StatusSource { settle_ms: 500, first_turn_within_ms: 0, passive_permission_block: None },
            briefed,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::McpServer;

    fn launch(model: Option<&str>, own: &[String], mcp: Option<&McpServer>) -> LaunchSpec {
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        Claude.launch(&MemberLaunch {
            conversation: None,
            model,
            effort: None,
            args: own,
            cwd: Path::new("/copies/demo/T-1"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &agent_env,
            mcp,
            role_brief: "You are a worker.",
            board_only_ask: false,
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
    fn board_only_ask_adds_only_a_deny_rule_for_native_questions() {
        let own = ["--disallowedTools".to_owned(), "WebFetch".to_owned()];
        let native = Claude.launch(&crate::tests::member_launch(&own, false));
        assert!(!native.args.iter().any(|arg| arg == "AskUserQuestion"));
        let mut board = Claude.launch(&crate::tests::member_launch(&own, true));
        let at = board.args.windows(2).position(|pair| pair == ["--disallowedTools", "AskUserQuestion"]).unwrap();
        board.args.drain(at..at + 2);
        assert!(board.args.ends_with(&own));
        assert_eq!(board, native);
    }

    #[test]
    fn windows_batch_shim_is_briefed_by_its_role_file_alone() {
        let shim = Claude.launch(&MemberLaunch {
            conversation: None,
            model: None,
            effort: None,
            args: &[],
            cwd: Path::new("C:\\work\\demo"),
            launch_dir: Path::new("C:\\launch\\w1"),
            cf4: Path::new("C:\\bin\\cf4.exe"),
            agent_env: &[],
            mcp: None,
            role_brief: "You are a worker with <angle> | pipe.",
            board_only_ask: false,
            own_settings: crate::OwnSettings::None,
            global_settings: crate::OwnSettings::None,
            via_batch_shim: true,
            pre_turn: false,
            native_memory_enabled: false,
            role_boot: None,
            waiting: None,
        });
        // Only the file's path is on the command line, which `cmd.exe` reads as it is.
        assert!(shim.briefed);
        assert!(!shim.args.iter().any(|a| a.contains("<angle>") || a == "--append-system-prompt"), "{:?}", shim.args);
        let at = shim.args.iter().position(|a| a == "--append-system-prompt-file").unwrap();
        assert_eq!(Path::new(&shim.args[at + 1]), Path::new("C:\\launch\\w1").join("role.md"));
        assert_eq!(shim.files[0].contents, "You are a worker with <angle> | pipe.");
    }

    #[test]
    fn no_role_text_adds_no_role_file_and_is_not_briefed() {
        let spec = Claude.launch(&MemberLaunch {
            conversation: None,
            model: None,
            effort: None,
            args: &[],
            cwd: Path::new("/work/demo"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &[],
            mcp: None,
            role_brief: "",
            board_only_ask: false,
            own_settings: crate::OwnSettings::None,
            global_settings: crate::OwnSettings::None,
            via_batch_shim: false,
            pre_turn: false,
            native_memory_enabled: false,
            role_boot: None,
            waiting: None,
        });
        assert!(!spec.briefed);
        // The launch's settings alone: no role file.
        assert_eq!(
            spec.files.iter().map(|f| f.path.as_path()).collect::<Vec<_>>(),
            [Path::new("/launch/w1").join("settings.json").as_path()]
        );
        assert!(!spec.args.iter().any(|a| a.starts_with("--append-system-prompt") || a == "--system-prompt-snapshot"));
    }

    /// No folder of ConsensFlow's own is added (`[NS-05]`: no Specmint copy): no `--add-dir`, and
    /// `permissions.additionalDirectories` is the person's own, as they gave it, or absent.
    #[test]
    fn a_launch_adds_no_folder_of_its_own_and_keeps_the_persons() {
        let launched = |own: &[String]| {
            Claude.launch(&MemberLaunch {
                conversation: None,
                model: None,
                effort: None,
                args: own,
                cwd: Path::new("/work/demo"),
                launch_dir: Path::new("/launch/w1"),
                cf4: Path::new("/bin/cf4"),
                agent_env: &[],
                mcp: None,
                role_brief: "",
                board_only_ask: false,
                own_settings: crate::OwnSettings::None,
                global_settings: crate::OwnSettings::None,
                via_batch_shim: false,
                pre_turn: false,
                native_memory_enabled: false,
                role_boot: None,
                waiting: None,
            })
        };
        let spec = launched(&["do the thing".to_owned()]);
        assert!(!spec.args.iter().any(|a| a.starts_with("--add-dir")), "{:?}", spec.args);
        assert_eq!(spec.args.last().map(String::as_str), Some("do the thing"));
        let permissions = &settings_of(&spec)["permissions"];
        assert_eq!(permissions["additionalDirectories"], serde_json::Value::Null);
        assert_eq!(permissions["defaultMode"], "bypassPermissions");
        let theirs = serde_json::json!(["/their/docs"]);
        let own = serde_json::json!({ "permissions": { "additionalDirectories": theirs } }).to_string();
        let spec = launched(&["--settings".to_owned(), own]);
        assert_eq!(settings_of(&spec)["permissions"]["additionalDirectories"], theirs);
    }

    #[test]
    fn only_a_root_stop_with_a_running_or_pending_background_task_opens_the_prompt() {
        use serde_json::json;

        let stop = json!({
            "hook_event_name": "Stop", "session_id": "s-1", "stop_hook_active": false,
            "background_tasks": [{"id": "b-1", "type": "shell", "status": "running"}],
            "session_crons": [],
        });
        let opens = |event: &serde_json::Value| leaves_work_running(event.to_string().as_bytes());
        assert!(opens(&stop));
        let mut mixed = stop.clone();
        mixed["agent_id"] = json!("");
        mixed["background_tasks"] = json!([{"status": "completed"}, {"type": "subagent", "status": "pending"}]);
        assert!(opens(&mixed));
        for (field, value) in [
            ("hook_event_name", json!("SubagentStop")),
            ("hook_event_name", json!("StopFailure")),
            ("agent_id", json!("child")),
            ("background_tasks", json!({"status": "running"})),
            ("background_tasks", json!([null, {}, {"status": "completed"}, {"status": "failed"}])),
            ("background_tasks", json!([])),
            ("background_tasks", json!(null)),
        ] {
            let mut other = stop.clone();
            other[field] = value;
            other["session_crons"] = json!([{"schedule": "0 9 * * *", "recurring": true}]);
            assert!(!opens(&other), "{other}");
        }
        assert!(!leaves_work_running(b"not json"));
        let mut event = stop.to_string().into_bytes();
        event.resize(crate::session_role::EVENT_MOST as usize, b' ');
        assert!(leaves_work_running(&event));
        event.push(b' ');
        assert!(!leaves_work_running(&event));
    }

    /// Settings for a worker with no conversation kept. It still reports its turns.
    fn bypass_settings(windows: bool) -> serde_json::Value {
        let hook = |matcher: &str, switch: &str, seconds: u64| {
            let mut hook = serde_json::json!({ "type": "command", "timeout": seconds });
            if windows {
                hook["command"] = "/bin/cf4".into();
                hook["args"] = serde_json::json!(["session-role", switch]);
            } else {
                hook["command"] = format!("'/bin/cf4' session-role {switch}").into();
            }
            serde_json::json!([{ "matcher": matcher, "hooks": [hook] }])
        };
        serde_json::json!({
            "autoMemoryEnabled": false,
            "env": { "CLAUDE_CODE_DISABLE_AUTO_MEMORY": "1" },
            "permissions": { "defaultMode": "bypassPermissions" },
            "skipDangerousModePermissionPrompt": true,
            "hooks": {
                "Stop": hook("", "--stop", 5),
                "StopFailure": hook("", "--stop-failure", 5),
                "PreToolUse": hook("^mcp__cf-board__", "--guard", 5),
                "PermissionRequest": hook("", "--permission-timeout", 135),
                "UserPromptSubmit": hook("", "--mid-turn", 5),
                "PostToolUse": hook("", "--mid-turn", 5),
            },
        })
    }

    fn wrapped_settings() -> serde_json::Value {
        let mut settings = bypass_settings(cfg!(windows));
        let command = status_line_command(Path::new("/bin/cf4"), cfg!(windows)).unwrap();
        settings["statusLine"] = serde_json::json!({"type":"command","command":command});
        settings
    }

    /// The events a launch's settings hook, in order of name.
    fn hook_events(settings: &serde_json::Value) -> Vec<&str> {
        let mut events: Vec<&str> = settings["hooks"].as_object().unwrap().keys().map(String::as_str).collect();
        events.sort_unstable();
        events
    }

    /// Where the launch's settings are written, as `--settings` names them.
    fn settings_path() -> String {
        Path::new("/launch/w1").join("settings.json").to_string_lossy().into_owned()
    }

    /// The launch's settings file, as written.
    fn settings_of(spec: &LaunchSpec) -> serde_json::Value {
        let file = spec.files.iter().find(|f| f.path == Path::new(&settings_path())).expect("a settings file");
        serde_json::from_str(&file.contents).unwrap()
    }

    #[test]
    fn auto_memory_is_overridden_only_in_the_launch_settings_when_disabled() {
        let own = [
            "--settings".to_owned(),
            r#"{"autoMemoryEnabled":true,"theme":"dark","env":{"CLAUDE_CODE_DISABLE_AUTO_MEMORY":"0","KEEP":"yes"}}"#
                .to_owned(),
        ];
        for args in [&[][..], &own[..]] {
            let mut member = crate::tests::member_launch(args, false);
            member.conversation = Some(Conversation::TakeUp { name: "kept" });
            let off = Claude.launch(&member);
            member.native_memory_enabled = true;
            let native = Claude.launch(&member);
            let mut settings = settings_of(&native);
            if args.is_empty() {
                assert!(settings.get("autoMemoryEnabled").is_none());
                assert!(settings.get("env").is_none());
            } else {
                assert_eq!(settings["autoMemoryEnabled"], true);
                assert_eq!(settings["theme"], "dark");
                assert_eq!(settings["env"], serde_json::json!({"CLAUDE_CODE_DISABLE_AUTO_MEMORY":"0","KEEP":"yes"}));
            }
            settings["autoMemoryEnabled"] = false.into();
            settings["env"]["CLAUDE_CODE_DISABLE_AUTO_MEMORY"] = "1".into();
            assert_eq!(settings_of(&off), settings);
            assert_eq!(off.env, [memory_off()]);
            assert!(native.env.is_empty());
            assert_eq!(off.args, native.args);
            assert!(native.args.windows(2).any(|pair| pair == ["--resume", "kept"]));
        }
    }

    fn memory_off() -> (String, String) {
        ("CLAUDE_CODE_DISABLE_AUTO_MEMORY".to_owned(), "1".to_owned())
    }

    #[test]
    fn a_member_always_acts_without_asking_and_its_own_mode_is_dropped_from_its_launch() {
        let spec = launch(None, &[], None);
        let mode = spec.args.iter().position(|arg| arg == "--permission-mode").map(|at| spec.args[at + 1].as_str());
        assert_eq!(mode, Some("bypassPermissions"), "{:?}", spec.args);
        let settings = spec.args.iter().position(|arg| arg == "--settings").map(|at| spec.args[at + 1].clone());
        assert_eq!(settings, Some(settings_path()));
        assert_eq!(settings_of(&spec), wrapped_settings());
        // A member's own old arguments that would make it ask, or replace the role's file, are
        // kept as they were given (`m-3434`), and dropped from its launch only.
        for own in [
            vec!["--permission-mode", "default", "--keep"],
            vec!["--permission-mode=plan", "--keep"],
            vec!["--append-system-prompt-file", "/their/role.md", "--keep"],
            vec!["--system-prompt-snapshot", "on", "--keep"],
            vec!["--dangerously-skip-permissions", "--keep"],
            vec!["--restricted", "--keep"],
        ] {
            let own: Vec<String> = own.into_iter().map(str::to_owned).collect();
            assert_eq!(Claude.own_pick(&own).rest, own);
            assert_eq!(Claude.drop_fixed(&own), ["--keep"], "{own:?}");
        }
        // `m-3430` L2: their own text adds to the role's file, and is passed on.
        let own: Vec<String> = ["--append-system-prompt", "Answer in English.", "--keep"].map(str::to_owned).to_vec();
        assert_eq!(Claude.drop_fixed(&own), own);
        let spec = launch(None, &own, None);
        assert_eq!(spec.args[spec.args.len() - 3..], own);
        let role_path = Path::new("/launch/w1").join("role.md");
        assert!(spec.args.windows(2).any(|w| w == ["--append-system-prompt-file", &role_path.to_string_lossy()]));
    }

    /// `m-3430` L1, `m-3461`: Claude Code reads one `--settings` of a launch, the last. A
    /// member's own (inline, or the file it names, as the host read it) are the launch's, with
    /// the board's put in them: its mode, the dialog it skips, a task's stop at a usage limit, and
    /// its hooks (the kept conversation's `SessionStart`, a standing seat's `UserPromptSubmit`,
    /// `BCC-05`) first beside theirs, fresh or taken up. Theirs are never passed on.
    #[test]
    fn its_own_settings_are_the_launchs_with_the_boards_put_in_them() {
        let his = serde_json::json!({ "hooks": [{ "type": "command", "command": "his start" }] });
        let his_prompt = serde_json::json!({ "hooks": [{ "type": "command", "command": "his prompt" }] });
        let his_guard =
            serde_json::json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": "his guard" }] });
        let his_perm =
            serde_json::json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": "his perm" }] });
        let his_stop = serde_json::json!([{ "hooks": [{ "type": "command", "command": "his stop" }] }]);
        let theirs = serde_json::json!({
            "model": "opus",
            "permissions": { "allow": ["Bash(ls)"], "defaultMode": "plan" },
            "hooks": {
                "PreToolUse": [his_guard.clone()],
                "PermissionRequest": [his_perm.clone()],
                "SessionStart": [his.clone()],
                "UserPromptSubmit": [his_prompt.clone()],
                "Stop": his_stop.clone(),
                "StopFailure": his_stop.clone(),
            },
        })
        .to_string();
        let env = [("CF4_TASK".to_owned(), "7".to_owned())];
        let launched = |own: &[String], file: crate::OwnSettings<'_>, conversation| {
            let mut member = crate::tests::member_launch(own, true);
            member.own_settings = file;
            member.agent_env = &env;
            member.conversation = conversation;
            member.pre_turn = true;
            let spec = Claude.launch(&member);
            let at: Vec<usize> = (0..spec.args.len()).filter(|at| spec.args[*at] == "--settings").collect();
            assert_eq!(at.len(), 1, "one --settings: {:?}", spec.args);
            assert_eq!(spec.args[at[0] + 1], settings_path());
            (settings_of(&spec), spec.args)
        };
        let words = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
        let inline = words(&["--settings", "{\"model\":\"haiku\"}", "--settings", &theirs, "--keep"]);
        let in_file = words(&["--settings", "their/settings.json", "--keep"]);
        assert_eq!(Claude.own_settings(&crate::HostEnv::empty(Path::new("/home/me")), &inline), None);
        assert_eq!(
            Claude.own_settings(&crate::HostEnv::empty(Path::new("/home/me")), &in_file),
            Some(Path::new("their/settings.json").to_path_buf())
        );
        for conversation in [Some(Conversation::New { name: "s-1" }), Some(Conversation::TakeUp { name: "s-1" })] {
            for (own, file) in [(&inline, crate::OwnSettings::None), (&in_file, crate::OwnSettings::Read(&theirs))] {
                let (settings, args) = launched(own, file, conversation);
                assert_eq!(args.last().map(String::as_str), Some("--keep"));
                assert!(!args.iter().any(|arg| arg.contains("his start") || arg.contains("their/")), "{args:?}");
                assert_eq!(settings["model"], "opus");
                assert_eq!(
                    settings["permissions"],
                    serde_json::json!({ "allow": ["Bash(ls)"], "defaultMode": "bypassPermissions" })
                );
                assert_eq!(settings["skipDangerousModePermissionPrompt"], true);
                assert_eq!(settings["autoContinueAtUsageLimit"], false);
                let hooks = &settings["hooks"];
                // On Windows the hook is exec form: the `cf4` path in `command`, its words in `args`.
                for (event, words) in [
                    ("PreToolUse", ["session-role", "--guard"]),
                    ("PermissionRequest", ["session-role", "--permission-timeout"]),
                    ("SessionStart", ["session-role", "--quiet"]),
                    ("Stop", ["session-role", "--stop"]),
                    ("StopFailure", ["session-role", "--stop-failure"]),
                    ("UserPromptSubmit", ["session-role", "--turn"]),
                ] {
                    let ours = &hooks[event][0]["hooks"][0];
                    if cfg!(windows) {
                        assert_eq!(ours["args"], serde_json::json!(words), "{hooks}");
                    } else {
                        assert!(ours["command"].as_str().unwrap_or_default().ends_with(&words.join(" ")), "{hooks}");
                    }
                }
                assert_eq!(hooks["PreToolUse"][1], his_guard);
                assert_eq!(hooks["PermissionRequest"][1], his_perm);
                assert_eq!(hooks["SessionStart"][1], his);
                assert_eq!(hooks["UserPromptSubmit"][1], his_prompt);
                assert_eq!(hooks["Stop"][1], his_stop[0]);
                assert_eq!(hooks["StopFailure"][1], his_stop[0]);
            }
        }
        // Theirs where they cannot be read as settings: the board's alone, theirs not passed on.
        for (own, file) in [
            (words(&["--settings", "their/settings.json", "--keep"]), crate::OwnSettings::Unread),
            (words(&["--settings", "their/settings.json", "--keep"]), crate::OwnSettings::Read("not json")),
            (words(&["--settings={not json", "--keep"]), crate::OwnSettings::None),
            (words(&["--settings", "[1]", "--keep"]), crate::OwnSettings::None),
        ] {
            let (settings, args) = launched(&own, file, None);
            assert_eq!(args.last().map(String::as_str), Some("--keep"));
            assert_eq!(settings["permissions"], serde_json::json!({ "defaultMode": "bypassPermissions" }), "{own:?}");
            for event in ["PermissionRequest", "PreToolUse", "UserPromptSubmit"] {
                assert_eq!(settings["hooks"][event].as_array().map(Vec::len), Some(1), "{event}: {own:?}");
            }
        }
        // Their hooks that Claude Code would not read so: theirs go, the board's stay.
        let odd = words(&["--settings", "{\"hooks\":{\"UserPromptSubmit\":\"his\"},\"model\":\"opus\"}"]);
        let (settings, _) = launched(&odd, crate::OwnSettings::None, None);
        assert_eq!(settings["model"], "opus");
        assert_eq!(settings["hooks"]["UserPromptSubmit"].as_array().map(Vec::len), Some(1));
    }

    #[test]
    fn the_board_is_added_beside_the_persons_own_servers_and_its_tools_do_not_ask() {
        let mcp = McpServer {
            name: "cf-board".to_owned(),
            command: "/app/cf4".to_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![("CF4_MEMBER".to_owned(), "pass".to_owned())],
        };
        let mcp_path = Path::new("/launch/w1").join("mcp.json");
        let role_path = Path::new("/launch/w1").join("role.md");
        let spec = launch(Some("haiku"), &["--verbose".to_owned()], Some(&mcp));
        assert_eq!(spec.program, "claude");
        assert_eq!(
            spec.args,
            [
                "--mcp-config",
                mcp_path.to_string_lossy().as_ref(),
                "--allowedTools",
                "mcp__cf-board,Bash(cf4 inbox),Bash(cf4 task *),Bash(cf4 history *),\
                 Bash(cf4 ask *),Bash(cf4 answer *),Bash(cf4 say *),Bash(cf4 board)",
                "--append-system-prompt-file",
                role_path.to_string_lossy().as_ref(),
                "--system-prompt-snapshot",
                "off",
                // Without asking first.
                "--permission-mode",
                "bypassPermissions",
                "--settings",
                settings_path().as_str(),
                "--model",
                "haiku",
                // The person's own arguments, last.
                "--verbose",
            ]
        );
        assert_eq!(spec.files.len(), 3);
        assert_eq!(settings_of(&spec), wrapped_settings());
        assert_eq!(spec.files[0].path, Path::new("/launch/w1/mcp.json"));
        assert_eq!(
            spec.files[1],
            LaunchFile {
                path: Path::new("/launch/w1/role.md").to_path_buf(),
                contents: "You are a worker.".to_owned()
            }
        );
        let config: serde_json::Value = serde_json::from_str(&spec.files[0].contents).unwrap();
        let server = &config["mcpServers"]["cf-board"];
        assert_eq!(server["command"], "/app/cf4");
        assert_eq!(server["args"][0], "mcp");
        assert_eq!(server["env"]["CF4_MEMBER"], "pass");
        // The role text is in Claude Code's own instructions: the server does not repeat it.
        assert!(server["env"].get("CF4_BRIEF").is_none());
        assert!(spec.briefed);
    }

    #[test]
    fn no_flag_trusts_a_folder_and_the_line_is_typed() {
        // Claude Code has no flag that trusts a folder for one launch: the person trusts the
        // project's folder in it once.
        let role_path = Path::new("/launch/w1").join("role.md");
        let spec = launch(None, &[], None);
        assert_eq!(
            spec.args,
            [
                "--allowedTools",
                "Bash(cf4 inbox),Bash(cf4 task *),Bash(cf4 history *),\
                 Bash(cf4 ask *),Bash(cf4 answer *),Bash(cf4 say *),Bash(cf4 board)",
                "--append-system-prompt-file",
                role_path.to_string_lossy().as_ref(),
                "--system-prompt-snapshot",
                "off",
                "--permission-mode",
                "bypassPermissions",
                "--settings",
                settings_path().as_str(),
            ]
        );
        assert_eq!(
            spec.files.iter().map(|f| f.path.as_path()).collect::<Vec<_>>(),
            [Path::new("/launch/w1/role.md"), Path::new(&settings_path())]
        );
        assert_eq!(spec.door, DeliveryDoor::TypedLine { enter_after_ms: 300 });
        // What must reach the agent's commands rides in Claude Code's own environment.
        assert_eq!(spec.env, [("CF4_MEMBER".to_owned(), "pass".to_owned()), memory_off()]);
    }

    #[test]
    fn only_managed_tasks_disable_continuation_at_the_usage_limit() {
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        let env = [("CF4_ROLE".to_owned(), "worker".to_owned()), ("CF4_TASK".to_owned(), "7".to_owned())];
        for conversation in [Some(Conversation::New { name }), Some(Conversation::TakeUp { name }), None] {
            // Same role, project and conversation, with or without a task.
            let mut member = crate::tests::member_launch(&[], true);
            member.conversation = conversation;
            member.agent_env = &env[..1];
            let mut expected = Claude.launch(&member);
            let mut settings = settings_of(&expected);
            assert!(settings.get("autoContinueAtUsageLimit").is_none());
            assert_eq!(settings["hooks"].get("SessionStart").is_some(), conversation.is_some());
            assert_eq!(expected.args.iter().filter(|arg| *arg == "--settings").count(), 1);
            assert_eq!(expected.files.len(), 1);

            member.agent_env = &env;
            settings["autoContinueAtUsageLimit"] = serde_json::json!(false);
            expected.files[0].contents = settings.to_string();
            expected.env.insert(1, env[1].clone());
            assert_eq!(Claude.launch(&member), expected, "{conversation:?}");
        }
    }

    /// A launch with their settings, for a task or not, on a Claude Code that prints `version`.
    fn launch_on(version: Option<&str>, env: &[(String, String)], own: &[String]) -> LaunchSpec {
        let mut member = crate::tests::member_launch(own, true);
        member.agent_env = env;
        member.role_brief = "You are a worker.";
        let version = version.map(str::to_owned);
        Claude.launch_on_installed(&member, &Default::default(), &|| version.clone(), &|_| ProbeOutcome::Unknown)
    }

    #[test]
    fn only_a_version_proven_to_deny_prompts_is_taken_for_one() {
        for said in ["2.1.319 (Claude Code)", "2.1.357 (Claude Code)\n", "2.2.0 (Claude Code)", "3.0.0 (Claude Code)"] {
            assert!(denies_prompts(said), "{said:?}");
        }
        for said in [
            "2.1.318 (Claude Code)",
            "2.0.400 (Claude Code)",
            "1.9.999 (Claude Code)",
            "2.1.319-beta.1 (Claude Code)",
            "2.1 (Claude Code)",
            "2.1.319.1 (Claude Code)",
            "2.1.x (Claude Code)",
            "a notice\n2.1.357 (Claude Code)",
            "2.1.357",
            "22.4.1 (another program)",
            "(Claude Code)",
            "",
        ] {
            assert!(!denies_prompts(said), "{said:?}");
        }
    }

    /// Only a task's launch, on a version that can, denies what would prompt, and then has no hook
    /// that waits; each other is as it was, and is not even asked its version where it has no task.
    #[test]
    fn a_task_denies_prompts_at_once_where_its_version_can_and_waits_for_an_answer_where_not() {
        let task = [("CF4_TASK".to_owned(), "7".to_owned())];
        let new = Some("2.1.319 (Claude Code)");
        let spec = launch_on(new, &task, &[]);
        let settings = settings_of(&spec);
        assert_eq!(
            settings["permissions"],
            serde_json::json!({ "defaultMode": "bypassPermissions", "denyInsteadOfPrompting": true })
        );
        assert_eq!(hook_events(&settings), ["PostToolUse", "PreToolUse", "Stop", "StopFailure", "UserPromptSubmit"]);
        assert_eq!(settings["hooks"]["PreToolUse"][0]["matcher"], BOARD_MCP_MATCHER);
        let role =
            |spec: &LaunchSpec| spec.files.iter().find(|f| f.path.ends_with("role.md")).unwrap().contents.clone();
        assert_eq!(role(&spec), format!("You are a worker.{DENIED_CALLS}"));

        let mut member = crate::tests::member_launch(&[], true);
        member.agent_env = &task;
        member.role_brief = "You are a worker.";
        let before = Claude.launch(&member);
        assert_eq!(
            hook_events(&settings_of(&before)),
            ["PermissionRequest", "PostToolUse", "PreToolUse", "Stop", "StopFailure", "UserPromptSubmit"]
        );
        assert!(settings_of(&before)["permissions"].get("denyInsteadOfPrompting").is_none());
        assert_eq!(role(&before), "You are a worker.");
        for old in [Some("2.1.318 (Claude Code)"), Some("not a version"), None] {
            assert_eq!(launch_on(old, &task, &[]), before, "{old:?}");
        }
        for pre_turn in [false, true] {
            // The Chief, Counsel, and any terminal with no task.
            member.agent_env = &[];
            member.pre_turn = pre_turn;
            let asked = || -> Option<String> { panic!("no task: its version is not asked") };
            assert_eq!(
                Claude.launch_on_installed(&member, &Default::default(), &asked, &|_| ProbeOutcome::Unknown),
                Claude.launch(&member)
            );
        }
    }

    /// Their own hooks and rules stay where Claude Code denies what would prompt: a hook of theirs
    /// may still allow a call. Their `false` for the setting is the board's `true`.
    #[test]
    fn a_task_that_denies_prompts_keeps_their_hooks_and_rules() {
        let hook = |command: &str| serde_json::json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": command }] });
        let theirs = serde_json::json!({
            "permissions": { "deny": ["Read(./.env)"], "ask": ["Bash(git push *)"], "denyInsteadOfPrompting": false },
            "deniedMcpServers": [{ "serverName": "theirs" }],
            "hooks": { "PermissionRequest": [hook("his perm")], "PreToolUse": [hook("his guard")] },
        });
        let own = ["--settings".to_owned(), theirs.to_string()];
        let task = [("CF4_TASK".to_owned(), "7".to_owned())];
        let settings = settings_of(&launch_on(Some("2.1.357 (Claude Code)"), &task, &own));
        assert_eq!(
            settings["permissions"],
            serde_json::json!({
                "deny": ["Read(./.env)"],
                "ask": ["Bash(git push *)"],
                "defaultMode": "bypassPermissions",
                "denyInsteadOfPrompting": true,
            })
        );
        assert_eq!(settings["deniedMcpServers"], theirs["deniedMcpServers"]);
        assert_eq!(settings["hooks"]["PermissionRequest"], theirs["hooks"]["PermissionRequest"]);
        assert_eq!(settings["hooks"]["PreToolUse"][0]["matcher"], BOARD_MCP_MATCHER);
        assert_eq!(settings["hooks"]["PreToolUse"][1], theirs["hooks"]["PreToolUse"][0]);
        // On an older version their own setting is as they gave it.
        let settings = settings_of(&launch_on(Some("2.1.318 (Claude Code)"), &task, &own));
        assert_eq!(settings["permissions"]["denyInsteadOfPrompting"], false);
        assert_eq!(settings["hooks"]["PermissionRequest"].as_array().map(Vec::len), Some(2));
    }

    /// Where the conversation is kept (started on a name, or taken up by it), the launch's
    /// settings carry a quiet SessionStart hook, so that a `/clear` in the terminal is heard
    /// (`ARCH-13`); with none kept, none.
    #[test]
    fn a_kept_conversation_adds_a_quiet_session_start_hook_to_the_launchs_settings() {
        let launched = |conversation: Option<Conversation<'_>>| {
            Claude.launch(&MemberLaunch {
                conversation,
                model: None,
                effort: None,
                args: &[],
                cwd: Path::new("/work/demo"),
                launch_dir: Path::new("/launch/w1"),
                cf4: Path::new("/Applications/ConsensFlow 4.app/cf4"),
                agent_env: &[],
                mcp: None,
                role_brief: "You are the Chief.",
                board_only_ask: false,
                own_settings: crate::OwnSettings::None,
                global_settings: crate::OwnSettings::None,
                via_batch_shim: false,
                pre_turn: false,
                native_memory_enabled: false,
                role_boot: None,
                waiting: None,
            })
        };
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        for conversation in [Conversation::New { name }, Conversation::TakeUp { name }] {
            let spec = launched(Some(conversation));
            let at = spec.args.iter().position(|arg| arg == "--settings").unwrap();
            assert_eq!(spec.args[at + 1], settings_path());
            let settings = settings_of(&spec);
            assert_eq!(settings["permissions"]["defaultMode"], "bypassPermissions");
            assert_eq!(settings["skipDangerousModePermissionPrompt"], true);
            let starts = settings["hooks"]["SessionStart"].as_array().expect("SessionStart hooks");
            assert_eq!(starts.len(), 1, "{settings}");
            assert!(settings.get("autoContinueAtUsageLimit").is_none());
            // StopFailure reports API failures separately from the normal Stop event.
            assert_eq!(
                hook_events(&settings),
                [
                    "PermissionRequest",
                    "PostToolUse",
                    "PreToolUse",
                    "SessionStart",
                    "Stop",
                    "StopFailure",
                    "UserPromptSubmit"
                ]
            );
        }
        let none = launched(None);
        assert_eq!(none.conversation, Named::NotKept);
        assert_eq!(hook_events(&settings_of(&none)), hook_events(&bypass_settings(cfg!(windows))));
    }

    #[test]
    fn status_line_quotes_executable_paths_for_each_shell() {
        assert_eq!(
            status_line_command(Path::new("/app/it's here/cf4"), false).unwrap(),
            r"'/app/it'\''s here/cf4' session-role --status-line"
        );
        let windows = status_line_command(Path::new(r"C:\Program Files\it's here\cf4.exe"), true).unwrap();
        assert!(windows.ends_with(r#""& 'C:/Program Files/it''s here/cf4.exe' session-role --status-line""#));
        assert_eq!(status_line_command(Path::new(r"C:\$unsafe\cf4.exe"), true), None);
    }

    #[test]
    fn status_line_preserves_the_original_command_and_member_settings_take_precedence() {
        let home = Path::new("/home/user");
        assert_eq!(Claude.global_settings(&crate::HostEnv::empty(home)), Some(home.join(".claude/settings.json")));
        let lookup = |key: &str| (key == "CLAUDE_CONFIG_DIR").then(|| home.join("custom"));
        assert_eq!(
            Claude.global_settings(&crate::HostEnv::new(home, &lookup)),
            Some(home.join("custom/settings.json"))
        );
        let global =
            r#"{"statusLine":{"type":"command","command":"user | line","padding":2},"env":{"PRIVATE":"secret"}}"#;
        let own = r#"{"statusLine":{"type":"command","command":"member | line","padding":1}}"#;
        let args = ["--settings".to_owned(), own.to_owned()];
        for (args, expected, padding) in [(&[][..], "user | line", 2), (&args[..], "member | line", 1)] {
            let mut member = crate::tests::member_launch(args, false);
            member.global_settings = crate::OwnSettings::Read(global);
            let spec = Claude.launch(&member);
            assert_eq!(spec.env, [memory_off(), (USER_STATUSLINE_CMD.to_owned(), expected.to_owned())]);
            let settings = settings_of(&spec);
            assert!(!settings.to_string().contains("secret"));
            assert!(!settings.to_string().contains(expected));
            assert_eq!(settings["statusLine"]["padding"], padding);
            assert!(settings["statusLine"]["command"].as_str().unwrap().contains("session-role --status-line"));
        }
    }

    #[test]
    fn status_line_skips_unreadable_or_unsupported_commands() {
        for global in [
            crate::OwnSettings::Unread,
            crate::OwnSettings::Read("{bad"),
            crate::OwnSettings::Read(r#"{"statusLine":{"type":"other"}}"#),
            crate::OwnSettings::Read(r#"{"statusLine":{"type":"command","command":"cf4 session-role --status-line"}}"#),
        ] {
            let mut member = crate::tests::member_launch(&[], false);
            member.global_settings = global;
            let spec = Claude.launch(&member);
            assert!(settings_of(&spec).get("statusLine").is_none());
            assert_eq!(spec.env, [memory_off()]);
        }
        let own = r#"{"statusLine":{"type":"command","command":"original","args":["arg"]}}"#;
        let spec = launch(None, &["--settings".to_owned(), own.to_owned()], None);
        assert_eq!(settings_of(&spec)["statusLine"]["command"], "original");
        assert_eq!(settings_of(&spec)["statusLine"]["args"][0], "arg");
    }

    /// The hook is a shell's command off Windows, and Claude Code's exec form on Windows, where
    /// it runs a shell-form hook in PowerShell: there `cf4` is named as it is, whatever its path
    /// holds (a space, `"`, `%`), with its words as arguments. Both are read here, on any system.
    #[test]
    fn the_session_start_hook_is_a_shell_command_off_windows_and_exec_form_on_windows() {
        let hook = |settings: &serde_json::Value| settings["hooks"]["SessionStart"][0]["hooks"][0].clone();
        let task_settings = |cf4: &Path, windows| {
            let env = [("CF4_TASK".to_owned(), "7".to_owned())];
            let mut member = crate::tests::member_launch(&[], true);
            member.cf4 = cf4;
            member.conversation = Some(Conversation::TakeUp { name: "kept" });
            let mut expected = settings_json(&member, windows, Default::default(), &Default::default(), false);
            assert!(expected.get("autoContinueAtUsageLimit").is_none());
            expected["autoContinueAtUsageLimit"] = serde_json::json!(false);
            member.agent_env = &env;
            let settings = settings_json(&member, windows, Default::default(), &Default::default(), false);
            assert_eq!(settings, expected);
            settings
        };
        let unix = task_settings(Path::new("/Applications/ConsensFlow 4.app/it's/cf4"), false);
        assert_eq!(
            hook(&unix),
            serde_json::json!({
                "type": "command",
                "command": r"'/Applications/ConsensFlow 4.app/it'\''s/cf4' session-role --quiet",
                "timeout": 5,
            })
        );
        for raw in [r"C:\Program Files\ConsensFlow 4\cf4.exe", r"C:\odd%PATH%\cf4.exe", "C:\\odd\"quote\\cf4.exe"] {
            let windows = task_settings(Path::new(raw), true);
            assert_eq!(
                hook(&windows),
                serde_json::json!({
                    "type": "command",
                    "command": raw,
                    "args": ["session-role", "--quiet"],
                    "timeout": 5,
                }),
                "{raw}"
            );
            assert_eq!(windows["hooks"]["SessionStart"][0]["matcher"], "");
            assert_eq!(windows["permissions"]["defaultMode"], "bypassPermissions");
        }
        // No conversation kept: no such hook, on either.
        for windows in [false, true] {
            let settings = settings_json(
                &crate::tests::member_launch(&[], false),
                windows,
                Default::default(),
                &Default::default(),
                false,
            );
            assert_eq!(settings, bypass_settings(windows));
        }
    }

    #[test]
    fn worker_turn_hooks_run_beside_the_users_even_without_a_kept_session() {
        use serde_json::json;

        let theirs = json!({ "hooks": [{ "type": "command", "command": "user hook" }] });
        let own = json!({ "hooks": { "Stop": [theirs], "UserPromptSubmit": [theirs] } });
        for windows in [false, true] {
            let member = crate::tests::member_launch(&[], true);
            let settings = settings_json(&member, windows, own.as_object().unwrap().clone(), &Default::default(), true);
            let hooks = &settings["hooks"];
            assert!(hooks.get("SessionStart").is_none());
            for event in ["Stop", "UserPromptSubmit"] {
                let expected = &bypass_settings(windows)["hooks"][event][0];
                assert_eq!(hooks[event], json!([expected, theirs]), "{event} windows={windows}");
            }
        }
    }

    /// `BCC-05`: a standing terminal (`pre_turn`) gets a
    /// UserPromptSubmit hook, `cf4 session-role --turn`, kept conversation or not: a shell's
    /// command off Windows, the exec form on Windows. Beside the guard and the SessionStart hook
    /// that hands it the team again after a compaction, kept or not.
    #[test]
    fn a_standing_seats_launch_adds_the_turns_hook_whether_its_conversation_is_kept_or_not() {
        let cf4 = Path::new("/Applications/ConsensFlow 4.app/cf4");
        let user = serde_json::json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": "his post" }] });
        let settings = |conversation: Option<Conversation<'_>>, windows| {
            let mut member = crate::tests::member_launch(&[], false);
            member.cf4 = cf4;
            member.conversation = conversation;
            member.pre_turn = true;
            let theirs = serde_json::json!({ "hooks": { "PostToolUse": [user] } });
            settings_json(&member, windows, theirs.as_object().unwrap().clone(), &Default::default(), false)
        };
        let turn = |settings: &serde_json::Value| settings["hooks"]["UserPromptSubmit"].clone();
        let unkept = settings(None, false);
        assert_eq!(
            turn(&unkept),
            serde_json::json!([{ "matcher": "", "hooks": [{
                "type": "command",
                "command": "'/Applications/ConsensFlow 4.app/cf4' session-role --turn",
                "timeout": 5,
            }] }])
        );
        let kept = settings(Some(Conversation::TakeUp { name: "kept" }), false);
        let windows = settings(None, true);
        for settings in [&unkept, &kept, &windows] {
            assert_eq!(
                hook_events(settings),
                [
                    "PermissionRequest",
                    "PostToolUse",
                    "PreToolUse",
                    "SessionStart",
                    "Stop",
                    "StopFailure",
                    "UserPromptSubmit"
                ]
            );
            let post = &settings["hooks"]["PostToolUse"];
            assert_eq!(post[0]["matcher"], "");
            assert_eq!(post[1], user);
        }
        assert_eq!(turn(&kept), turn(&unkept));
        assert_eq!(
            unkept["hooks"]["PostToolUse"][0]["hooks"][0]["command"],
            "'/Applications/ConsensFlow 4.app/cf4' session-role --mid-turn"
        );
        let post = &windows["hooks"]["PostToolUse"][0]["hooks"][0];
        assert_eq!(post["command"], cf4.to_string_lossy().as_ref());
        assert_eq!(post["args"], serde_json::json!(["session-role", "--mid-turn"]));
        assert_eq!(turn(&windows)[0]["hooks"][0]["command"], cf4.to_string_lossy().as_ref());
        assert_eq!(turn(&windows)[0]["hooks"][0]["args"], serde_json::json!(["session-role", "--turn"]));
        // Its launch writes them where Claude Code reads them.
        let mut member = crate::tests::member_launch(&[], false);
        member.pre_turn = true;
        assert_eq!(turn(&settings_of(&Claude.launch(&member)))[0]["hooks"][0]["timeout"], 5);
    }

    #[test]
    fn capability_suppression_adds_no_chrome_denied_servers_and_deny_rules_across_new_and_resume() {
        let mut caps = crate::capabilities::LaunchCapabilities::default();
        caps.claude.no_chrome = true;
        caps.claude.denied_mcp_servers =
            vec!["claude-in-chrome".to_owned(), "plugin:playwright:playwright".to_owned(), "my-pw".to_owned()];
        caps.claude.permissions_deny = vec![
            "mcp__claude-in-chrome".to_owned(),
            "mcp__plugin_playwright_playwright__*".to_owned(),
            "mcp__my-pw__*".to_owned(),
        ];
        let theirs = serde_json::json!({
            "permissions": { "allow": ["WebSearch", "WebFetch"], "deny": ["Bash(rm -rf *)"] },
            "deniedMcpServers": [{ "serverName": "user-blocked" }],
        })
        .to_string();
        let own = ["--settings".to_owned(), theirs];
        for conv in [Conversation::New { name: "s-1" }, Conversation::TakeUp { name: "s-1" }] {
            let mut member = crate::tests::member_launch(&own, false);
            member.conversation = Some(conv);
            let spec = Claude.launch_with_capabilities(&member, &caps);
            assert!(spec.args.iter().any(|a| a == "--no-chrome"), "{:?}", spec.args);
            let settings = settings_of(&spec);
            assert_eq!(settings["permissions"]["allow"], serde_json::json!(["WebSearch", "WebFetch"]));
            let deny = settings["permissions"]["deny"].as_array().unwrap();
            assert!(deny.contains(&serde_json::json!("Bash(rm -rf *)")));
            assert!(deny.contains(&serde_json::json!("mcp__claude-in-chrome")));
            assert!(deny.contains(&serde_json::json!("mcp__plugin_playwright_playwright__*")));
            assert!(deny.contains(&serde_json::json!("mcp__my-pw__*")));
            let denied = settings["deniedMcpServers"].as_array().unwrap();
            assert!(denied.contains(&serde_json::json!({ "serverName": "user-blocked" })));
            assert!(denied.contains(&serde_json::json!({ "serverName": "claude-in-chrome" })));
            assert!(denied.contains(&serde_json::json!({ "serverName": "plugin:playwright:playwright" })));
            assert!(denied.contains(&serde_json::json!({ "serverName": "my-pw" })));
        }
    }

    mod models {
        use std::path::Path;

        use serde_json::{json, Value};

        use super::super::*;
        use crate::models::testing::{sent, talk};
        use crate::models::{Ended, ReadPlace};

        /// When a test's list is read.
        const AT: i64 = 1_793_000_000_000;

        /// What Claude Code 2.1.312 answered `initialize` with on 2026-10-28, signed out, its
        /// `account` block dropped (ConsensFlow 3's recording).
        const RECORDED: &str = include_str!("../../tests/fixtures/models/claude-initialize.json");

        fn recorded() -> Value {
            serde_json::from_str(RECORDED).unwrap()
        }

        #[test]
        fn each_model_is_its_resolved_id_with_its_efforts_and_the_default_pointer_marks_one() {
            let models = models_listed(&recorded(), AT).unwrap();
            let ids: Vec<&str> = models.models.iter().map(|model| &*model.id).collect();
            assert_eq!(
                ids,
                ["claude-opus-5-5", "claude-fable-5-1", "claude-sonnet-5-5", "claude-haiku-5-5"],
                "no `default` row, no alias"
            );
            let opus = &models.models[0];
            assert_eq!(opus.label, "Opus");
            assert_eq!(opus.efforts, ["low", "medium", "high", "xhigh", "max"]);
            assert!(opus.marked_default, "`default` resolves to it");
            assert!(models.models[1..].iter().all(|model| !model.marked_default));
            assert!(!models.is_stale());
            assert_eq!(models.how, MODELS_HOW);
            assert_eq!(models.read_at, Some(AT));
            assert_eq!(models.default_model().map(|model| &*model.id), Some("claude-opus-5-5"));
        }

        #[test]
        fn a_row_with_no_effort_or_disabled_says_so_and_a_disabled_one_is_never_the_default() {
            let models = models_listed(
                &json!({ "models": [
                    { "value": "default", "resolvedModel": "claude-fable-5-1" },
                    { "value": "fable", "resolvedModel": "claude-fable-5-1", "displayName": "Fable",
                      "disabled": true, "supportedEffortLevels": ["low"] },
                    { "value": "haiku", "resolvedModel": "claude-haiku-5-5", "supportsEffort": false,
                      "supportedEffortLevels": ["low"] },
                ] }),
                AT,
            )
            .unwrap();
            assert!(models.models[0].disabled && models.models[0].marked_default);
            assert!(models.models[1].efforts.is_empty());
            assert_eq!(models.default_model().map(|model| &*model.id), Some("claude-haiku-5-5"));
        }

        #[test]
        fn an_answer_with_no_model_is_no_list() {
            assert!(models_listed(&json!({}), AT).is_err());
            assert_eq!(
                models_listed(&json!({ "models": [{ "value": "default" }] }), AT).unwrap_err(),
                "Claude Code lists no model"
            );
        }

        fn place(home: &Path) -> ReadPlace<'_> {
            ReadPlace { home, env: None, refresh: false }
        }

        #[test]
        fn the_list_is_read_in_a_config_folder_of_consensflows_own_never_the_persons() {
            let read = Claude.model_read(&place(Path::new("/cf"))).unwrap();
            let config = Path::new("/cf").join("model-lists").join("claude");
            assert_eq!(read.program, "claude");
            assert_eq!(
                read.args,
                [
                    "-p",
                    "--input-format",
                    "stream-json",
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--strict-mcp-config",
                    "--no-chrome",
                    "--no-session-persistence"
                ]
            );
            assert_eq!(
                read.env,
                [
                    ("CLAUDE_CONFIG_DIR".to_owned(), config.to_string_lossy().into_owned()),
                    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".to_owned(), "1".to_owned()),
                ]
            );
            assert_eq!(read.cwd.as_deref(), Some(config.as_path()));
            assert_eq!(read.pre_dirs, vec![config.clone()], "made before it starts");
            assert!(read.post_read_files.is_empty() && read.pre_steps.is_empty());
            assert_eq!(read.bound_ms, cf_proto::models::LISTING_TIMEOUT_MS);
            assert_eq!(read.how, MODELS_HOW);
        }

        /// The answer `claude -p` writes to the request, with `response` in it.
        fn answer(response: Value) -> String {
            json!({ "type": "control_response", "response": response }).to_string()
        }

        #[test]
        fn a_read_asks_initialize_and_takes_its_answer_past_the_events_before_it() {
            let mut read = Claude.model_read(&place(Path::new("/cf"))).unwrap();
            let lines = [
                "not json".to_owned(),
                json!({ "type": "system", "subtype": "hook" }).to_string(),
                // An answer to another request is none of this one's.
                answer(json!({ "subtype": "success", "request_id": "other", "response": {} })),
                answer(json!({ "subtype": "success", "request_id": "models", "response": recorded() })),
            ];
            let talked = talk(&mut *read.exchange, &lines).unwrap();
            assert!(talked.done, "done at the answer");
            let asked = sent(&talked);
            assert_eq!(asked.len(), 1, "no user turn: nothing else is written");
            assert_eq!(
                asked[0],
                json!({ "type": "control_request", "request_id": "models", "request": { "subtype": "initialize" } })
            );
            let listing = read.exchange.listing(&Ended { at: AT, ..Ended::default() }).unwrap();
            assert_eq!(listing.models.len(), 4);
            assert_eq!(listing.read_at, Some(AT));
        }

        #[test]
        fn a_refused_initialize_is_a_failure_with_claudes_words() {
            let mut read = Claude.model_read(&place(Path::new("/cf"))).unwrap();
            let refused = answer(json!({ "subtype": "error", "request_id": "models", "error": "no" }));
            assert_eq!(talk(&mut *read.exchange, &[refused]).unwrap_err(), "claude -p refused initialize: no");
        }

        #[test]
        fn a_claude_that_ends_or_says_nothing_is_no_list() {
            let mut read = Claude.model_read(&place(Path::new("/cf"))).unwrap();
            talk(&mut *read.exchange, &[json!({ "type": "system" }).to_string()]).unwrap();
            let ended = Ended { at: AT, code: Some(1), by_itself: true, ..Ended::default() };
            assert_eq!(read.exchange.listing(&ended).unwrap_err(), "claude -p ended before it answered");
            let read = Claude.model_read(&place(Path::new("/cf"))).unwrap();
            assert_eq!(read.exchange.listing(&Ended::default()).unwrap_err(), "claude -p did not answer within 30 s");
        }
    }
}
