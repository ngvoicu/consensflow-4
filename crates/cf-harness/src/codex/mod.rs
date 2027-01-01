//! Codex.
//!
//! Codex reports its status itself. A team member acts without asking first and outside
//! Codex's sandbox, as ConsensFlow 3 starts every one. The board reaches the agent as an MCP
//! server too: its tools are approved for the launch, its settings (the member's pass among them)
//! reach it by name from the pane's environment and never on the command line, and Codex's own
//! instructions carry the member's role text. A message goes in by `codex queue` once this run has
//! proven its live root conversation (via a bound MCP call or the hook of a prompt); the board's one
//! line is typed only as the run's first line before any key of the person's reaches the terminal.

use crate::session_role;
use crate::{
    Conversation, DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchSpec,
    MemberLaunch, Named, ProbeOutcome, StatusSource,
};

mod hooks;
pub mod record;
pub mod usage;

const FLAGS: &[Flag] = &[
    Flag {
        flag: "--no-daemon",
        why: "the agent runs inside this pane and not in Codex's shared background server, so \
              closing the pane ends it",
    },
    Flag {
        flag: "--dangerously-bypass-approvals-and-sandbox",
        why: "Codex's own mode for acting without asking first and outside its sandbox, as \
              ConsensFlow 3 starts every team member, fresh and taken up, so that none waits on a \
              question nobody watches. Always: the team member's own word on how Codex asks or \
              sandboxes (-a, --ask-for-approval, -s, --sandbox, --approve-for-me, an older \
              Codex's --full-auto, and the settings approval_policy and sandbox_mode) is dropped",
    },
    Flag {
        flag: "resume <the session's name>",
        why: "Codex's own command for coming back to a session, when the team member comes back to \
              its conversation: by the name Codex gave it, which the board heard from the \
              agent. Left out when the team member's own arguments say which session it is to be in",
    },
    Flag {
        flag: "-c check_for_update_on_startup=false",
        why: "Codex's own setting for not looking for an update as it starts. Its \"Update \
              available\" chooser reports no status, and its default answer updates Codex",
    },
    Flag {
        flag: "-c features.memories=false",
        why: "disable native memories for this launch when native memory is off",
    },
    Flag {
        flag: "-c memories.generate_memories=false",
        why: "also prevent generation of new memories from this session when native memory is off",
    },
    Flag { flag: "--disable memory_tool", why: "override the legacy feature name when native memory is off" },
    Flag { flag: "--disable memories", why: "override --enable memories when native memory is off" },
    Flag {
        flag: "--disable external_agent_memory_import",
        why: "disable imports separately when native memory is off",
    },
    Flag {
        flag: "-c tools.experimental_request_user_input.enabled=false",
        why: "withholds the question tool for task takers, after their own settings",
    },
    Flag {
        flag: "-c projects={\"<the project's folder>\"={trust_level=\"trusted\"}}",
        why: "trusts the project's folder for this launch, named as Codex resolves it, so Codex \
              does not stop to ask; nothing is saved in the person's config. A projects setting \
              among the team member's own arguments is dropped",
    },
    Flag {
        flag: "-c mcp_servers.cf-board={command, args, env_vars, default_tools_approval_mode=\"approve\"}",
        why: "the board's MCP server, beside the person's own, its tools approved for this launch. \
              Its settings (the team member's pass among them) reach it by name (`env_vars`) from \
              the pane's environment, only those that are set there: none is written on the \
              command line, where any process of the machine could read it",
    },
    Flag {
        flag: "CF4_SESSION_META=threadId",
        why: "in the pane's environment, for the board's MCP server alone (named in its env_vars): \
              the field of a tool call's `_meta` Codex names its thread in",
    },
    Flag {
        flag: "CF4_ROOT_SESSION_META=sessionId",
        why: "as above: the field it names the terminal's own thread in, so that the server refuses a \
              sub-agent's call (the two differ in one) and goes on serving the team member's",
    },
    Flag {
        flag: "-c developer_instructions=<role brief>",
        why: "injects the team member's named role brief directly into Codex's developer prompt \
              for this launch, followed by the person's own developer_instructions (the team \
              member's own -c, else their config.toml's), which a launch's take the place of. \
              Omitted, and the person's own left as they are, under Windows .cmd/.bat shims, \
              where their config.toml cannot be read, and where it would take the command line \
              past ARGV_SAFE_BOUND. A resumed thread can keep its original instructions until \
              compaction, so SessionStart also supplies the current role on Codex 0.179.0. The \
              first inbox read remains a fallback",
    },
    Flag {
        flag: "-- <the board's request to read the role>",
        why: "for a Chief or Counsel whose launch leaves developer_instructions out, in a new \
              conversation: Codex's initial prompt, run before anything typed meanwhile. Not where \
              the team member's own arguments may hold a prompt: the board then types the request \
              once Codex is idle",
    },
    Flag {
        flag: "-- <the board's line for its inbox>",
        why: "the same, where something waits for the team member as its terminal starts: Codex runs \
              it once any question of its own at startup is answered, after which the board may type \
              nothing there",
    },
    Flag {
        flag: "-c shell_environment_policy.set.<NAME>=<value>",
        why: "hands the board's settings (the host's socket, the member's role) to the commands \
              the agent runs; Codex does not pass the pane's own environment on when the person's \
              config says inherit = \"core\". Never the team member's pass, which would be on the \
              command line: the commands have it from the pane's environment, which Codex passes \
              on by default, and the agent reaches the board by the MCP server anyway",
    },
    Flag { flag: "-m <model>", why: "only when the team member names a model" },
    Flag {
        flag: "-c model_reasoning_effort=<effort>",
        why: "only when the team member's model was picked at an effort: one setting for this run",
    },
    Flag {
        flag: "-c hooks.SessionStart=<role hook>",
        why:
            "supplies the current role and rules on resumed conversations and standing seats, including before a typed \
              first prompt; after a compaction, with the whole team again for the Chief and Counsel",
    },
    Flag {
        flag: "-c hooks.UserPromptSubmit=<prompt hook>",
        why: "names the conversation each prompt goes into, so that the board's messages go to the one \
              shown, also where the person only talks in the terminal; gives the Chief and Counsel team \
              news with it",
    },
    Flag { flag: "-c hooks.PostToolUse=<waiting messages hook>", why: "says after a tool call how many messages wait" },
    Flag {
        flag: "-c hooks.state=<per-command trust>",
        why: "trusts only the board's exact inline hook commands for this launch",
    },
    Flag {
        flag: "-c shell_environment_policy.set.CF4_SESSION_FROM=\"CODEX_THREAD_ID\"",
        why: "one of those settings: tells the cf4 command which variable names Codex's \
              thread, so the board can hand later messages in with codex queue. The board's \
              MCP server is told the same in its own environment",
    },
    Flag {
        flag: "-c shell_environment_policy.set.CF4_ROOT_SESSION_FROM=\"CODEX_SESSION_ID\"",
        why: "one of those settings: tells the cf4 command which variable names the terminal's own \
              thread, so that it refuses a sub-agent's and the sub-agent does not use the board as \
              the team member",
    },
];

/// Codex's options that are followed by their one value, as `codex --help` lists them (0.179.0).
/// `--image` takes every word after it.
const TAKES_A_VALUE: &[&str] = &[
    "-c",
    "--config",
    "--enable",
    "--disable",
    "--remote",
    "--remote-auth-token-env",
    "-m",
    "--model",
    "--local-provider",
    "-p",
    "--profile",
    "-s",
    "--sandbox",
    "-C",
    "--cd",
    "--add-dir",
    "-a",
    "--ask-for-approval",
];

/// How Codex names the thread with each MCP tool call, in the call's `_meta`.
const THREAD_IN_META: &str = "threadId";
/// How it names the terminal's own thread there, in a sub-agent's call too (0.177.4).
const ROOT_THREAD_IN_META: &str = "sessionId";
/// The variable that names the thread in the commands the agent runs.
const THREAD_IN_ENV: &str = "CODEX_THREAD_ID";
/// The variable that names the terminal's own thread there.
const ROOT_THREAD_IN_ENV: &str = "CODEX_SESSION_ID";

/// A string as TOML reads one.
fn toml_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(ch))),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn toml_table(pairs: &[(String, String)]) -> String {
    let inner: Vec<String> =
        pairs.iter().map(|(name, value)| format!("{}={}", toml_string(name), toml_string(value))).collect();
    format!("{{{}}}", inner.join(","))
}

/// How Codex's models are read, as the person could run it: `codex app-server` over its
/// standard streams, `initialize`, then each page of `model/list`. No turn is asked for.
///
/// It runs on the person's own Codex folder, the account the team members use. Signed in, the
/// app-server fetches the account's list and keeps it in `models_cache.json`, which it answers
/// from while the copy is fresh; signed out, or with no network and no copy, it answers from the
/// list it ships, with nothing in the answer to say so. So a list is stale where Codex's folder
/// holds no copy, or one fetched more than [`MODELS_FRESH_MS`] before the read: an app-server
/// that could have fetched it again would have (ConsensFlow 3's rule).
const MODELS_HOW: &str = "codex app-server: model/list";

/// What a failure of the read names the program as.
const MODELS_WHAT: &str = "codex app-server";

/// How old Codex's copy of the account's list may be and the list still be the account's: an
/// hour, well past the few minutes it keeps a copy before it fetches again.
const MODELS_FRESH_MS: i64 = 3_600_000;

/// The most pages of `model/list` read: one held every model on Codex 0.165.
const MODELS_PAGES: usize = 10;

/// The id of the `initialize` request; each page's is the one after the last.
const INITIALIZE_ID: u64 = 1;

/// What the pages of `model/list` list, the hidden models left out. Stale where `fetched` (when
/// Codex's copy was fetched, if it kept one) is more than [`MODELS_FRESH_MS`] before `at`. Fails
/// where it lists no model.
fn models_listed(pages: &[serde_json::Value], fetched: Option<i64>, at: i64) -> Result<cf_proto::ModelListing, String> {
    use serde_json::Value;
    let text = |row: &Value, name: &str| row.get(name).and_then(Value::as_str).map(str::to_owned);
    let models: Vec<cf_proto::ModelChoice> = pages
        .iter()
        .flat_map(|page| page.get("data").and_then(Value::as_array).into_iter().flatten())
        .filter(|row| row.get("hidden") != Some(&Value::Bool(true)))
        .filter_map(|row| {
            let id = text(row, "model").or_else(|| text(row, "id")).filter(|id| !id.is_empty())?;
            let efforts = row
                .get("supportedReasoningEfforts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|effort| text(effort, "reasoningEffort"))
                .collect();
            Some(cf_proto::ModelChoice {
                label: text(row, "displayName").unwrap_or_else(|| id.clone()),
                efforts,
                default_effort: text(row, "defaultReasoningEffort"),
                marked_default: row.get("isDefault") == Some(&Value::Bool(true)),
                ..cf_proto::ModelChoice::new(id.clone(), "")
            })
        })
        .collect();
    if models.is_empty() {
        return Err("Codex lists no model".to_owned());
    }
    let listing = cf_proto::ModelListing::read(models, at, MODELS_HOW);
    Ok(match fetched {
        None => listing.stale("the list Codex ships: it holds no copy of the account's"),
        Some(fetched) if at - fetched > MODELS_FRESH_MS => {
            listing.stale("Codex's copy of the account's list, which it could not fetch again")
        }
        Some(_) => listing,
    })
}

/// When Codex's copy in `cache` (`models_cache.json`) was fetched: none where it says no time.
fn fetched_at(cache: &str) -> Option<i64> {
    let cache: serde_json::Value = serde_json::from_str(cache).ok()?;
    epoch_ms(cache.get("fetched_at")?.as_str()?)
}

/// Milliseconds since the epoch of an RFC 3339 time, delegated to [`crate::record::rfc3339_ms`] (`ARCH-15`).
fn epoch_ms(text: &str) -> Option<i64> {
    crate::record::rfc3339_ms(text)
}

/// The read's conversation, as ConsensFlow 3 holds it: `initialize`; at its answer the
/// `initialized` notification and the first page; each page kept, and the next asked while
/// Codex says there is one, [`MODELS_PAGES`] at the most. Lines that are no JSON, and the answers
/// of other ids, are passed over.
#[derive(Default)]
struct ModelsAsked {
    /// The id of the request whose answer is awaited: `initialize`'s, then each page's.
    awaited: u64,
    pages: Vec<serde_json::Value>,
    done: bool,
}

impl ModelsAsked {
    /// The request for the page after `cursor` (none for the first page), with the next id.
    fn ask_page(&mut self, cursor: serde_json::Value) -> String {
        self.awaited += 1;
        serde_json::json!({
            "id": self.awaited,
            "method": "model/list",
            "params": { "cursor": cursor, "includeHidden": false },
        })
        .to_string()
    }
}

/// The `result` of an answer to `method`, or the app-server's refusal.
fn result_of(answer: &serde_json::Value, method: &str) -> Result<serde_json::Value, String> {
    if let Some(error) = answer.get("error") {
        let said = error["message"].as_str().unwrap_or("no reason given");
        return Err(format!("{MODELS_WHAT} refused {method}: {said}"));
    }
    Ok(answer.get("result").cloned().unwrap_or(serde_json::Value::Null))
}

fn initialize_request() -> String {
    serde_json::json!({
        "id": INITIALIZE_ID,
        "method": "initialize",
        "params": {
            "clientInfo": { "name": "consensflow", "version": env!("CARGO_PKG_VERSION") },
            "capabilities": { "experimentalApi": true },
        },
    })
    .to_string()
}

impl crate::models::Exchange for ModelsAsked {
    fn start(&mut self) -> Vec<String> {
        self.awaited = INITIALIZE_ID;
        vec![initialize_request()]
    }

    fn line(&mut self, line: &str, _at_ms: u64) -> Result<crate::models::Step, String> {
        use crate::models::Step;
        let Ok(answer) = serde_json::from_str::<serde_json::Value>(line) else {
            return Ok(Step::Read);
        };
        if self.done || answer["id"] != self.awaited {
            return Ok(Step::Read);
        }
        if self.awaited == INITIALIZE_ID {
            result_of(&answer, "initialize")?;
            // A notification: no id, no answer.
            let initialized = serde_json::json!({ "method": "initialized" }).to_string();
            return Ok(Step::Write(vec![initialized, self.ask_page(serde_json::Value::Null)]));
        }
        let page = result_of(&answer, "model/list")?;
        let cursor = page.get("nextCursor").cloned().unwrap_or(serde_json::Value::Null);
        self.pages.push(page);
        if cursor.is_string() && self.pages.len() < MODELS_PAGES {
            return Ok(Step::Write(vec![self.ask_page(cursor)]));
        }
        self.done = true;
        Ok(Step::Done)
    }

    fn listing(self: Box<Self>, ended: &crate::models::Ended) -> Result<cf_proto::ModelListing, String> {
        if !self.done {
            return Err(crate::models::unanswered(MODELS_WHAT, ended));
        }
        models_listed(&self.pages, ended.post_read.first().and_then(|s| s.as_deref()).and_then(fetched_at), ended.at)
    }
}

/// The person's own `config.toml` as its table: an empty one where they have none. None where it
/// cannot be read, or is no TOML.
fn own_config(own: crate::OwnSettings<'_>) -> Option<toml::Table> {
    match own {
        crate::OwnSettings::None => Some(toml::Table::new()),
        crate::OwnSettings::Read(text) => text.parse().ok(),
        crate::OwnSettings::Unread => None,
    }
}

/// The person's own developer instructions, which a launch's take the place of (`m-3430`): the
/// member's own last `-c developer_instructions` (as Codex reads a `-c` value: TOML, else the
/// text as it is), else their config.toml's. Empty where they have none; None where theirs
/// cannot be read, and a launch then sets none of its own.
fn instructions_after(own: crate::OwnSettings<'_>, theirs: &[crate::pick::Taken]) -> Option<String> {
    if let Some(value) = theirs.iter().rev().find_map(|taken| taken.value.as_deref()) {
        return Some(match value.trim().parse::<toml::Value>() {
            Ok(toml::Value::String(text)) => text,
            _ => value.to_owned(),
        });
    }
    match own_config(own)?.remove("developer_instructions") {
        None => Some(String::new()),
        Some(toml::Value::String(text)) => Some(text),
        Some(_) => None,
    }
}

pub struct Codex;

impl Codex {
    /// What the host says ahead of the role it gives a conversation taken up, which may hold an older
    /// one: `cf_engine::text::BRIEF_REPLACES_EARLIER`, which this crate does not see. The host's tests
    /// hold the two to be the same.
    pub const BRIEF_REPLACES_EARLIER: &str = "This role brief replaces the role text and rules this terminal started \
        with. Any section no longer here, such as removed rules, no longer applies.";

    /// Whether the hook of the start of a conversation taken up can be given `role_brief` as the host
    /// gives it there. One too long is only pointed to.
    fn hook_tells(&self, role_brief: &str) -> bool {
        let given = format!("{}\n\n{role_brief}", Self::BRIEF_REPLACES_EARLIER);
        !role_brief.is_empty() && session_role::fits_a_hook(&given, false, self.hook_answer_most())
    }
}

/// Follow npm's codex.cmd to the same platform package as @openai/codex/bin/codex.js.
/// A native launch preserves the inline TOML in one argv element. Leave unknown wrappers
/// alone, even if an unrelated Codex installation is in the same folder.
#[cfg(any(windows, test))]
fn npm_executable(shim: &std::path::Path, arch: &str) -> Option<std::path::PathBuf> {
    if !crate::is_batch_shim(shim) || !shim.file_stem()?.to_str()?.eq_ignore_ascii_case("codex") {
        return None;
    }
    let platform = match arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => return None,
    };
    let dir = shim.parent()?;
    let (modules, entry) = if dir.ends_with(".bin") {
        (dir.parent()?.to_owned(), "../@openai/codex/bin/codex.js")
    } else {
        (dir.join("node_modules"), "node_modules/@openai/codex/bin/codex.js")
    };
    let wrapper = std::fs::read_to_string(shim).ok()?.replace('\\', "/").to_ascii_lowercase();
    if !wrapper.contains(&format!(r#"%dp0%/{entry}" %*"#)) || !dir.join(entry).is_file() {
        return None;
    }
    let package = modules.join("@openai/codex");
    let native = format!("@openai/codex-win32-{platform}");
    let target = format!("vendor/{arch}-pc-windows-msvc/bin/codex.exe");
    [package.join("node_modules").join(&native), modules.join(native), package]
        .into_iter()
        .map(|root| root.join(&target))
        .find(|bin| bin.is_file())
}

// Codex applies --enable after -c, and 0.180.0 still lists imports as enabled
// with features.memories=false.
const MEMORY_FLAGS: [[&str; 2]; 5] = [
    ["-c", "features.memories=false"],
    ["-c", "memories.generate_memories=false"],
    ["--disable", "memory_tool"],
    ["--disable", "memories"],
    ["--disable", "external_agent_memory_import"],
];

/// One probe for a current Codex. Only a definite rejection warrants checking
/// individual options. If the probe fails, keep the four original protections
/// for blind tasks and memory-off launches, without assuming import support.
fn disable_memory(args: &mut Vec<String>, accepts: &dyn Fn(&[&str]) -> ProbeOutcome) {
    let combined = accepts(&[MEMORY_FLAGS.as_flattened(), &["features", "list"]].concat());
    for [option, value] in MEMORY_FLAGS {
        let support = match combined {
            ProbeOutcome::Unsupported => accepts(&[option, value, "features", "list"]),
            _ => combined,
        };
        let include = match support {
            ProbeOutcome::Supported => true,
            ProbeOutcome::Unsupported => false,
            ProbeOutcome::Unknown => value != "external_agent_memory_import",
        };
        if include {
            args.extend([option, value].map(str::to_owned));
        }
    }
}

impl Harness for Codex {
    #[cfg(windows)]
    fn resolve_executable(&self, found: std::path::PathBuf) -> Result<std::path::PathBuf, String> {
        Ok(npm_executable(&found, std::env::consts::ARCH).unwrap_or(found))
    }

    fn id(&self) -> &'static str {
        "codex"
    }

    fn meta(&self) -> HarnessMeta {
        HarnessMeta {
            id: "codex",
            display_name: "Codex",
            program: "codex",
            capabilities: HarnessCapabilities {
                can_generate_images: true,
                can_generate_videos: false,
                supports_mcp: true,
            },
            install: InstallPaths {
                home_dirs: &[&[".codex", "bin"], &[".local", "bin"]],
                windows_local_dir: None,
                managed_bin_env: None,
            },
            asks_folder_trust: false,
            login_args: &["login"],
        }
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    /// By `codex --help` (0.172): `resume` and `fork` are commands of its own that say which
    /// session it is to be in; a member whose own arguments hold one gets none added.
    fn conversation_flags(&self) -> crate::pick::ConversationFlags {
        crate::pick::ConversationFlags {
            commands: &["resume", "fork"],
            command_flags: &["--last", "--all", "--include-non-interactive"],
            valued: TAKES_A_VALUE,
            ..Default::default()
        }
    }

    /// `resume <thread>` sends the developer instructions the thread began with; the launch's
    /// reach it only once it is compacted, or with a `/new` (0.177.4, seen in its requests).
    fn keeps_first_role_when_taken_up(&self) -> bool {
        true
    }

    /// A conversation taken up may have its role from the hook of its start alone, where the command
    /// line has no room for it. The person's own instructions stand there then.
    fn instructs_role(&self, spec: &LaunchSpec, role_brief: &str) -> bool {
        let brief = toml_string(role_brief);
        let begins = format!("developer_instructions={}", &brief[..brief.len() - 1]);
        !role_brief.is_empty() && spec.args.iter().any(|arg| arg.starts_with(&begins))
    }

    fn launch_warning(&self, member: &MemberLaunch<'_>) -> Option<String> {
        member.via_batch_shim.then(|| {
            crate::without_hooks(
                "Codex starts here through a batch file, which cannot be given them. Install Codex so that codex.exe \
                 is found first, then restart this terminal.",
            )
        })
    }

    /// A Codex thread id is a UUIDv7 whose first 48 bits are the time the thread began.
    fn session_began_ms(&self, name: &str) -> Option<u64> {
        crate::record::uuidv7_ms(name)
    }

    /// `-m`/`--model`, and the settings `model` and `model_reasoning_effort` given with
    /// `-c`/`--config` (`codex --help`). A profile's model (`-p`) is not known here.
    fn pick_flags(&self) -> crate::pick::PickFlags {
        crate::pick::PickFlags {
            model: &["-m", "--model"],
            setting: &["-c", "--config"],
            model_setting: Some("model"),
            effort_setting: Some("model_reasoning_effort"),
            fixed: crate::pick::Options {
                valued: &["-a", "--ask-for-approval", "-s", "--sandbox"],
                // `--approve-for-me` routes approvals through a review in the workspace-write
                // sandbox; `--full-auto` is an older Codex's.
                flags: &["--full-auto", "--approve-for-me", "--dangerously-bypass-approvals-and-sandbox"],
                settings: &["approval_policy", "sandbox_mode", "projects"],
                ..Default::default()
            },
            // The role brief's setting: theirs follows the brief in it (`instructions_after`).
            merged: crate::pick::Options { settings: &["developer_instructions"], ..Default::default() },
            ..Default::default()
        }
    }
    /// `codex app-server`'s `model/list`, then Codex's own record of when it last fetched the
    /// account's list (`models_cache.json` in its folder), which says whether the list is the
    /// account's as of now. Where Codex's folder is not known, nothing says so: the list is
    /// stale, as one with no copy is.
    fn model_read(&self, place: &crate::models::ReadPlace<'_>) -> Option<crate::models::ModelRead> {
        Some(crate::models::ModelRead {
            program: "codex".to_owned(),
            args: vec!["app-server".to_owned()],
            env: Vec::new(),
            cwd: None,
            pre_dirs: Vec::new(),
            pre_steps: Vec::new(),
            post_read_files: place
                .env
                .map(|env| env.path("CODEX_HOME").unwrap_or_else(|| env.home.join(".codex")).join("models_cache.json"))
                .into_iter()
                .collect(),
            bound_ms: cf_proto::models::LISTING_TIMEOUT_MS,
            how: MODELS_HOW,
            exchange: Box::<ModelsAsked>::default(),
        })
    }

    fn own_settings(&self, env: &crate::HostEnv<'_>, _own_args: &[String]) -> Option<std::path::PathBuf> {
        Some(env.path("CODEX_HOME").unwrap_or_else(|| env.home.join(".codex")).join("config.toml"))
    }

    /// Starting a fresh thread with `/new` (or `/clear`) leaves Codex at an open prompt in `Idle`
    /// without emitting a status transition or hook until the next message is sent.
    fn no_screen_commands(&self) -> &'static [&'static str] {
        &["/new", "/clear"]
    }

    /// Its rollouts, a file each in the folder of the day its thread began; whose a thread is,
    /// by the folder its first line (`session_meta`) says it runs in. A child agent's is none.
    fn session_scan(&self) -> Option<crate::scan::SessionScan> {
        Some(crate::scan::SessionScan {
            sessions_dir: record::sessions_dir,
            layout: crate::scan::SessionLayout::File,
            owner: crate::scan::SessionOwner::Cwd,
            named: |name| {
                record::rollout_thread_id(name).map(|id| crate::scan::SessionName { id: id.to_owned(), began_ms: None })
            },
            facts: |heads| {
                let first_line = heads.first()?.as_deref()?.lines().next()?;
                let (id, cwd, began) = record::session_meta(first_line)?;
                Some(crate::scan::SessionFacts {
                    id: Some(id),
                    cwd: Some(cwd),
                    pid: None,
                    // One said to begin before the epoch began long before the launch.
                    began_ms: began.map(|ms| u64::try_from(ms).unwrap_or(0)),
                })
            },
        })
    }

    /// The rollout of the thread the agent's calls named, as ConsensFlow 3 finds and reads it
    /// ([`record`]).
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
    fn board_link(&self) -> bool {
        true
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
        let mut args = vec!["--no-daemon".to_owned()];
        // The member's own developer instructions, put after the role brief (`instructions_after`).
        let flags = self.pick_flags();
        let (their_instructions, own_args) = crate::pick::take_out(&flags, &flags.merged, member.args);
        // Without asking first and with no sandbox, always: a member's own approval or sandbox
        // choice is dropped before the launch (`pick_flags`).
        args.push("--dangerously-bypass-approvals-and-sandbox".to_owned());
        args.extend(["-c".to_owned(), "check_for_update_on_startup=false".to_owned()]);
        let set = |args: &mut Vec<String>, key: String, value: String| {
            args.push("-c".to_owned());
            args.push(format!("{key}={value}"));
        };
        // The project's folder, trusted for this launch (an inline table: a dotted key with
        // the folder in it does not take).
        set(
            &mut args,
            "projects".to_owned(),
            format!("{{{}={{trust_level=\"trusted\"}}}}", toml_string(&member.cwd.to_string_lossy())),
        );
        // What reaches the pane, and so Codex: the agent's settings, and those of the board's
        // server that are not among them.
        let mut env = member.agent_env.to_vec();
        if let Some(mcp) = member.mcp {
            let mut server_env = mcp.env.clone();
            server_env.push(("CF4_SESSION_META".to_owned(), THREAD_IN_META.to_owned()));
            server_env.push(("CF4_ROOT_SESSION_META".to_owned(), ROOT_THREAD_IN_META.to_owned()));
            // Each by name, from the pane's environment (`env_vars`), only one that is set there:
            // Codex refuses to start a server whose listed variable is not set. One the pane has
            // with another value (none does) is written in the server's own `env`.
            let mut by_name: Vec<String> = Vec::new();
            let mut inline: Vec<(String, String)> = Vec::new();
            for (name, value) in server_env {
                match env.iter().find(|(set_name, _)| *set_name == name) {
                    Some((_, set_value)) if *set_value != value => inline.push((name, value)),
                    Some(_) => by_name.push(name),
                    None => {
                        env.push((name.clone(), value));
                        by_name.push(name);
                    }
                }
            }
            let list: Vec<String> = mcp.args.iter().map(|arg| toml_string(arg)).collect();
            let names: Vec<String> = by_name.iter().map(|name| toml_string(name)).collect();
            let inline = if inline.is_empty() { String::new() } else { format!(",env={}", toml_table(&inline)) };
            set(
                &mut args,
                format!("mcp_servers.{}", mcp.name),
                format!(
                    "{{command={},args=[{}],env_vars=[{}]{inline},default_tools_approval_mode=\"approve\"}}",
                    toml_string(&mcp.command),
                    list.join(","),
                    names.join(","),
                ),
            );
        }
        // Inject the named ConsensFlow role brief directly via Codex's native
        // `developer_instructions` config key (`A2-05`), the person's own following it (`m-3430`);
        // omitted under Windows `.cmd`/`.bat` shims (`via_batch_shim`) so `cmd.exe` never breaks
        // on 7 KB briefs containing `<` or `|` (board delivers on first inbox read instead). It
        // stands here, and is put in once the rest of the command line is known: one it would
        // take past `ARGV_SAFE_BOUND` is left without it (`GR-06`), and the person's own stay.
        let brief_at = args.len();
        // What must reach the agent's commands. PATH is left to the pane's own environment:
        // Codex passes that one on, and adds to it itself. The member's pass is never written on
        // the command line (`ps`, `/proc/<pid>/cmdline`): the commands have it from the pane's
        // environment, which Codex passes on unless the person's config says otherwise.
        let mut for_commands: Vec<(String, String)> =
            member.agent_env.iter().filter(|(name, _)| name != "PATH" && name != "CF4_MEMBER").cloned().collect();
        for_commands.push(("CF4_SESSION_FROM".to_owned(), THREAD_IN_ENV.to_owned()));
        for_commands.push(("CF4_ROOT_SESSION_FROM".to_owned(), ROOT_THREAD_IN_ENV.to_owned()));
        for (name, value) in &for_commands {
            set(&mut args, format!("shell_environment_policy.set.{name}"), toml_string(value));
        }
        // Session flags are separate from file-based hooks. A member's own explicit
        // inline overrides still come last and cannot inherit trust for a changed command.
        let files: Vec<_> = hooks::install(member, &mut args).into_iter().collect();
        if let Some(model) = member.model {
            args.push("-m".to_owned());
            args.push(model.to_owned());
        }
        // Codex's effort as one setting for this run.
        if let Some(effort) = member.effort {
            args.extend(["-c".to_owned(), format!("model_reasoning_effort={}", toml_string(effort))]);
        }
        // The last -c wins, including over a tools table set by the member. It must follow
        // all their options but precede a bare --, after which even -c is prompt text.
        let end = own_args.iter().position(|arg| arg == "--").unwrap_or(own_args.len());
        args.extend(own_args[..end].iter().cloned());
        if member.board_only_ask {
            set(&mut args, "tools.experimental_request_user_input.enabled".to_owned(), "false".to_owned());
        }
        for override_kv in &caps.codex.config_overrides {
            args.push("-c".to_owned());
            args.push(override_kv.clone());
        }
        if !member.native_memory_enabled {
            disable_memory(&mut args, accepts);
        }
        args.extend(own_args[end..].iter().cloned());
        // The conversation: Codex names its own session (its thread), and the board hears
        // that name with the agent's first call. A new one is given no name. One is taken
        // up with Codex's own `resume <thread>`, which is a command: it stands after every
        // option, the person's own too, which are options of Codex's and not of the command.
        let named = match member.conversation {
            Some(Conversation::New { .. }) => Named::FromTheAgent,
            Some(Conversation::TakeUp { name } | Conversation::TakeUpFile { name, .. }) => {
                args.extend(["resume".to_owned(), name.to_owned()]);
                Named::FromTheAgent
            }
            None => Named::NotKept,
        };
        // The brief's setting, where it stands, when the whole command line with it stays within
        // `ARGV_SAFE_BOUND`: TOML's escaping can make a brief of quotes and backslashes near twice
        // its size. Past it, the brief comes with the first inbox read, as under a batch shim,
        // and the member's own setting of it stands there in its place.
        let instructions = (!member.via_batch_shim && !member.role_brief.is_empty())
            .then(|| instructions_after(member.own_settings, &their_instructions))
            .flatten()
            .map(|theirs| {
                if theirs.is_empty() {
                    member.role_brief.to_owned()
                } else {
                    format!("{}\n\n{theirs}", member.role_brief)
                }
            });
        let mut put: Vec<String> = their_instructions
            .iter()
            .flat_map(|taken| {
                ["-c".to_owned(), format!("{}={}", taken.name, taken.value.as_deref().unwrap_or_default())]
            })
            .collect();
        // One taken up keeps the instructions it began with: there the hook of its start tells the
        // role, one that fits its answer.
        let taken_up =
            matches!(member.conversation, Some(Conversation::TakeUp { .. } | Conversation::TakeUpFile { .. }));
        let mut briefed = taken_up && !files.is_empty() && self.hook_tells(member.role_brief);
        if let Some(instructions) = instructions {
            let setting = format!("developer_instructions={}", toml_string(&instructions));
            let with_it = crate::argv_bytes("codex", &args) + "-c".len() + 1 + setting.len() + 1;
            if with_it <= crate::ARGV_SAFE_BOUND {
                put = vec!["-c".to_owned(), setting];
                briefed |= !taken_up;
            }
        }
        args.splice(brief_at..brief_at, put);
        // Last, after `resume <thread>` too: Codex runs it once its thread is up, after any question
        // of its own at startup is answered and ahead of a line typed meanwhile (0.180.0). It is plain
        // words to `cmd.exe`.
        let first = member.role_boot.filter(|_| !briefed).or(member.waiting);
        if let Some(line) = first.filter(|_| !crate::may_hold_a_prompt(&own_args, TAKES_A_VALUE)) {
            args.extend(["--".to_owned(), line.to_owned()]);
        }

        LaunchSpec {
            conversation: named,
            program: "codex".to_owned(),
            args,
            env,
            files,
            door: DeliveryDoor::Command {
                program: "codex".to_owned(),
                args: ["queue", "--thread", "{session}", "--message", "{line}"].map(str::to_owned).to_vec(),
                // Used only for the run's first line before any person key; Codex takes keys
                // arriving in a burst for a paste, so Enter waits it out.
                enter_after_ms: 300,
                // A queued message is picked up some seconds after it is queued; after this wait
                // without a read, the reminder holds unresolved and nothing is retried or typed.
                taken_within_ms: 30_000,
            },
            // Codex 0.177.x reports idle as soon as it draws, while its own `thread/start` is
            // still pending, and reports no work when the thread has started. It keeps a line
            // typed meanwhile and runs it once the thread is up. Of 32 live starts (`T-417`),
            // 15 took 10 s or more, the longest 67 s, and one never started. So a terminal that
            // has had no turn yet is waited for up to three minutes after the board's first
            // Enter before it is taken to have not started; later turns begin within seconds.
            status: StatusSource { settle_ms: 1500, first_turn_within_ms: 180_000, passive_permission_block: None },
            briefed,
            // Unified last reply from Codex's rollout transcript (`ARCH-14`).
            // Role identity is injected directly via `-c developer_instructions=...` (`A2-05`);
            // thread_id capture remains `Named::FromTheAgent` via the `threadId` of each `cf-board`
            // MCP call's `_meta`, and `CODEX_THREAD_ID`.
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::McpServer;

    #[test]
    fn npm_shim_selects_the_native_codex_for_inline_hooks() {
        for (local, arch, package) in [
            (false, "x86_64", "@openai/codex/node_modules/@openai/codex-win32-x64"),
            (true, "aarch64", "@openai/codex-win32-arm64"),
            (false, "x86_64", "@openai/codex"),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let prefix = tmp.path().join("npm with spaces");
            let modules = prefix.join("node_modules");
            let entry = modules.join("@openai/codex/bin/codex.js");
            std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
            std::fs::write(&entry, "").unwrap();
            let shim = if local { modules.join(".bin/codex.cmd") } else { prefix.join("codex.cmd") };
            std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
            let parent = if local { ".." } else { "node_modules" };
            std::fs::write(&shim, format!(r#""%_prog%" "%dp0%\{parent}\@openai\codex\bin\codex.js" %*"#)).unwrap();
            assert!(npm_executable(&shim, arch).is_none());
            let bin = modules.join(package).join(format!("vendor/{arch}-pc-windows-msvc/bin/codex.exe"));
            std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
            std::fs::write(&bin, "").unwrap();
            let found = npm_executable(&shim, arch).unwrap();
            assert_eq!(found, bin);
            let launch = Codex.launch(&MemberLaunch {
                via_batch_shim: crate::is_batch_shim(&found),
                pre_turn: true,
                conversation: Some(Conversation::TakeUp { name: "existing" }),
                ..crate::tests::member_launch(&[], false)
            });
            assert!(launch.args.iter().any(|arg| arg.starts_with("hooks.SessionStart=")));
            assert!(launch.args.iter().any(|arg| arg.starts_with("hooks.UserPromptSubmit=")));
            assert_eq!(launch.files.len(), 1);
            std::fs::write(&shim, "@echo custom launcher").unwrap();
            assert!(npm_executable(&shim, arch).is_none());
        }
    }

    fn board() -> McpServer {
        McpServer {
            name: "cf-board".to_owned(),
            command: "/app/cf4".to_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![("CF4_MEMBER".to_owned(), "pass".to_owned())],
        }
    }

    fn launch(model: Option<&str>, own: &[String], mcp: Option<&McpServer>) -> LaunchSpec {
        let agent_env = vec![
            ("CF4_MEMBER".to_owned(), "pass".to_owned()),
            ("PATH".to_owned(), "/app:/usr/bin".to_owned()),
            ("GIT_CONFIG_GLOBAL".to_owned(), "/copies/demo/T-1.gitconfig".to_owned()),
        ];
        installed(&MemberLaunch {
            conversation: None,
            model,
            effort: None,
            args: own,
            cwd: Path::new("/Users/me/.consensflow4/copies/demo/T-1"),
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

    /// The value given to `-c <key>=`, when it is given.
    fn config<'a>(spec: &'a LaunchSpec, key: &str) -> Option<&'a str> {
        spec.args
            .windows(2)
            .find_map(|pair| (pair[0] == "-c").then(|| pair[1].strip_prefix(key)?.strip_prefix('=')).flatten())
    }

    fn installed(member: &MemberLaunch<'_>) -> LaunchSpec {
        Codex.launch_on_installed(member, &Default::default(), &|| None, &|_| ProbeOutcome::Supported)
    }

    const MEMORY_OFF: &[&str] = MEMORY_FLAGS.as_flattened();

    /// What came before the memory overrides, excluding any resume or prompt.
    fn before_memory(args: &[String]) -> &[String] {
        let at = args.windows(MEMORY_OFF.len()).position(|args| args == MEMORY_OFF).unwrap();
        &args[..at]
    }

    #[test]
    fn codex_probes_memory_once_and_keeps_the_original_suppressions_on_timeout() {
        use ProbeOutcome::{Supported, Unknown, Unsupported};
        let mut member = crate::tests::member_launch(&[], false);
        let launch = |member: &MemberLaunch<'_>, probe: &dyn Fn(&[&str]) -> ProbeOutcome| {
            Codex.launch_on_installed(member, &Default::default(), &|| None, probe)
        };
        let base = launch(&member, &|_| Unsupported);
        member.native_memory_enabled = true;
        assert_eq!(launch(&member, &|_| panic!("memory is enabled")), base);
        member.native_memory_enabled = false;
        for (result, flags) in [(Supported, MEMORY_OFF), (Unknown, &MEMORY_OFF[..8])] {
            let calls = std::cell::Cell::new(0);
            let spec = launch(&member, &|args| {
                calls.set(calls.get() + 1);
                assert_eq!(args, [MEMORY_OFF, &["features", "list"]].concat());
                result
            });
            assert_eq!(calls.get(), 1);
            assert_eq!(&spec.args[base.args.len()..], flags);
        }
    }

    #[test]
    fn codex_retries_a_rejected_probe_per_flag_and_keeps_unconfirmed_original_flags() {
        let mut args = Vec::new();
        disable_memory(&mut args, &|probe| {
            assert!(probe.ends_with(&["features", "list"]));
            match probe {
                [_, "memories", "features", "list"] => ProbeOutcome::Unknown,
                [_, "memory_tool", "features", "list"] => ProbeOutcome::Unsupported,
                [_, _, "features", "list"] => ProbeOutcome::Supported,
                _ => ProbeOutcome::Unsupported,
            }
        });
        assert_eq!(args, [&MEMORY_OFF[..4], &MEMORY_OFF[6..]].concat());
    }

    #[test]
    fn memory_overrides_come_after_user_config_but_before_prompts_and_resume() {
        for options in [
            "-c features.memories=true -c memories.generate_memories=true",
            "-c features.memory_tool=true",
            "--enable memories",
            "--enable=memories",
            "--enable memory_tool",
            "--enable=memory_tool",
            "--enable external_agent_memory_import",
        ] {
            let own = options.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
            let prompt = [own.as_slice(), &["--".to_owned(), "prompt".to_owned()]].concat();
            for (args, conversation, tail) in [
                (&prompt, None, ["--", "prompt"]),
                (&own, Some(Conversation::TakeUp { name: "kept" }), ["resume", "kept"]),
            ] {
                let mut member = crate::tests::member_launch(args, false);
                member.conversation = conversation;
                let mut off = installed(&member);
                let at = before_memory(&off.args).len();
                assert!(off.args[..at].ends_with(&own), "{options}");
                off.args.drain(at..at + MEMORY_OFF.len());
                assert_eq!(off.args[at..], tail);
                member.native_memory_enabled = true;
                assert_eq!(installed(&member), off);
            }
        }
    }

    #[test]
    fn board_only_ask_overrides_the_members_setting_before_resume() {
        let own = ["-c".to_owned(), "tools.experimental_request_user_input.enabled=true".to_owned()];
        let off = "tools.experimental_request_user_input.enabled=false";
        for conversation in [None, Some(Conversation::TakeUp { name: "thread-1" })] {
            let launch = |board_only_ask| {
                installed(&MemberLaunch { conversation, ..crate::tests::member_launch(&own, board_only_ask) })
            };
            let native = launch(false);
            assert!(!native.args.iter().any(|arg| arg == off));
            let mut board = launch(true);
            let at = board.args.windows(2).position(|pair| pair == ["-c", off]).unwrap();
            assert!(board.args[..at].ends_with(&own));
            assert_eq!(before_memory(&board.args).len(), at + 2);
            board.args.drain(at..at + 2);
            assert_eq!(board, native);
        }
        let prompt = [own[0].clone(), own[1].clone(), "--".to_owned(), "start".to_owned()];
        let board = installed(&crate::tests::member_launch(&prompt, true));
        let options = before_memory(&board.args);
        assert_eq!(&options[options.len() - 4..], ["-c", &own[1], "-c", off]);
        assert_eq!(board.args[board.args.len() - 2..], ["--", "start"]);
    }

    #[test]
    fn capability_config_overrides_follow_member_args_and_precede_separator_and_resume() {
        let mut caps = crate::capabilities::LaunchCapabilities::default();
        caps.codex.config_overrides = vec![
            "plugins.unified-computer-use@openai-bundled.enabled=false".to_owned(),
            "mcp_servers.node_repl.env.NODE_REPL_TRUSTED_SERVICES=\"{}\"".to_owned(),
        ];
        let own = ["-c".to_owned(), "plugins.chrome.enabled=true".to_owned()];
        let mut member = crate::tests::member_launch(&own, false);
        member.conversation = Some(Conversation::TakeUp { name: "thread-9" });
        let spec = Codex.launch_with_capabilities(&member, &caps);
        let member_at = spec.args.windows(2).position(|p| p == ["-c", "plugins.chrome.enabled=true"]).unwrap();
        let cap_at = spec
            .args
            .windows(2)
            .position(|p| p == ["-c", "plugins.unified-computer-use@openai-bundled.enabled=false"])
            .unwrap();
        let resume_at = spec.args.windows(2).position(|p| p == ["resume", "thread-9"]).unwrap();
        assert!(member_at < cap_at && cap_at < resume_at, "{:?}", spec.args);
    }

    #[test]
    fn the_agent_runs_in_the_pane_and_the_update_chooser_is_not_shown() {
        let spec = launch(None, &[], None);
        assert_eq!(spec.program, "codex");
        assert_eq!(spec.args[0], "--no-daemon");
        assert_eq!(config(&spec, "check_for_update_on_startup"), Some("false"));
        // A fresh worker has no role hook or launch file.
        assert!(spec.files.is_empty());
    }

    #[test]
    fn a_member_acts_without_asking_and_outside_codexs_sandbox_unless_the_person_says_otherwise() {
        // As ConsensFlow 3 starts every Codex window, fresh and taken up.
        let bypass = "--dangerously-bypass-approvals-and-sandbox";
        let spec = launch(None, &[], None);
        assert_eq!(spec.args.iter().filter(|arg| *arg == bypass).count(), 1, "{:?}", spec.args);
        let taken_up = installed(&MemberLaunch {
            conversation: Some(Conversation::TakeUp { name: "t-1" }),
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
        let at = taken_up.args.iter().position(|arg| arg == bypass).unwrap();
        assert!(at < taken_up.args.len() - 2, "an option of Codex's, before its resume: {:?}", taken_up.args);
        // A member's own word on approvals or the sandbox is kept as it was given (`m-3434`), and
        // dropped from its launch: it never asks, and runs outside Codex's sandbox.
        for own in [
            &["-a", "never"][..],
            &["--ask-for-approval=on-request"],
            &["-s", "workspace-write"],
            &["--sandbox", "read-only"],
            &["--full-auto"],
            &["--approve-for-me"],
            &[bypass],
            &["-c", "approval_policy=\"on-request\""],
            &["-c", "sandbox_mode=\"read-only\""],
            &["-c", "projects.\"/p\".trust_level=\"untrusted\""],
        ] {
            let mut own: Vec<String> = own.iter().map(|arg| (*arg).to_owned()).collect();
            own.push("--verbose".to_owned());
            assert_eq!(Codex.own_pick(&own).rest, own);
            assert_eq!(Codex.drop_fixed(&own), ["--verbose"], "{own:?}");
        }
    }

    /// `m-3430` L4: the launch's developer instructions are the role brief followed by the
    /// person's own, which they take the place of: the member's own last
    /// `-c developer_instructions` (TOML, else the text as it is), else their config.toml's.
    /// Where the brief is left off (a batch shim, past `ARGV_SAFE_BOUND`, or their config.toml
    /// unread), the launch sets none, and the member's own stays as it was given.
    #[test]
    fn the_persons_own_developer_instructions_follow_the_role_brief() {
        let launched_in = |own: &[&str], file, shim, conversation| {
            let own: Vec<String> = own.iter().map(|arg| (*arg).to_owned()).collect();
            let mut member = crate::tests::member_launch(&own, false);
            member.role_brief = "You are a worker.";
            member.own_settings = file;
            member.via_batch_shim = shim;
            member.conversation = conversation;
            let spec = installed(&member);
            let set: Vec<&String> = spec.args.iter().filter(|arg| arg.starts_with("developer_instructions=")).collect();
            assert!(set.len() <= 1, "{:?}", spec.args);
            (spec.briefed, set.first().map(|setting| setting["developer_instructions=".len()..].to_owned()), spec.args)
        };
        let launched = |own: &[&str], file, shim| launched_in(own, file, shim, None);
        let both = |theirs: &str| Some(toml_string(&format!("You are a worker.\n\n{theirs}")));
        let config = "model = \"gpt-6\"\ndeveloper_instructions = \"\"\"\nUse tabs.\n\"\"\"\n[tools]\nx = 1\n";
        // Theirs, from their config.toml, or their own setting (which Codex reads in its place).
        assert_eq!(launched(&[], crate::OwnSettings::Read(config), false).1, both("Use tabs.\n"));
        for (own, theirs) in [
            (&["-c", "developer_instructions=\"Be brief.\""][..], "Be brief."),
            (&["--config=developer_instructions='Be brief.'"], "Be brief."),
            (&["-c", "developer_instructions=Be brief, always."], "Be brief, always."),
            (&["-c", "developer_instructions=\"first\"", "-c", "developer_instructions=\"Be brief.\""], "Be brief."),
        ] {
            let mut own = own.to_vec();
            own.push("--search");
            // Fresh, and taken up (`resume <thread>` after every option).
            for conversation in [None, Some(Conversation::TakeUp { name: "thread-1" })] {
                let (briefed, set, args) = launched_in(&own, crate::OwnSettings::Read(config), false, conversation);
                assert!(briefed);
                assert_eq!(set, both(theirs), "{own:?}");
                assert_eq!(before_memory(&args).last().unwrap(), "--search");
                if conversation.is_some() {
                    assert_eq!(args[args.len() - 2..], ["resume", "thread-1"]);
                }
            }
        }
        // None of theirs: the brief alone, as before.
        assert_eq!(launched(&[], crate::OwnSettings::None, false).1, Some(toml_string("You are a worker.")));
        // Theirs where they cannot be read: none of the launch's, theirs as they are.
        for file in [
            crate::OwnSettings::Unread,
            crate::OwnSettings::Read("not = [toml"),
            crate::OwnSettings::Read("developer_instructions = 1"),
        ] {
            let (briefed, set, _) = launched(&[], file, false);
            assert_eq!((briefed, set), (false, None), "{file:?}");
        }
        // Left off under a batch shim: the member's own setting is passed on as it was.
        let (briefed, set, args) =
            launched(&["-c", "developer_instructions=\"Be brief.\""], crate::OwnSettings::None, true);
        assert_eq!((briefed, set.as_deref()), (false, Some("\"Be brief.\"")));
        assert!(args.windows(2).any(|pair| pair == ["-c", "developer_instructions=\"Be brief.\""]), "{args:?}");
        // Past the command line's bound with theirs: left off, theirs as they are.
        let huge = format!("developer_instructions=\"{}\"", "a".repeat(crate::ARGV_SAFE_BOUND));
        let (briefed, set, _) = launched(&["-c", &huge], crate::OwnSettings::None, false);
        assert_eq!((briefed, set.as_deref()), (false, Some(&huge["developer_instructions=".len()..])));
    }

    fn launch_in(cwd: &str, own: &[String]) -> LaunchSpec {
        installed(&MemberLaunch {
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
    fn the_projects_folder_is_trusted_for_this_launch_only() {
        // Codex asks to trust a folder it does not know. Told on the command line, by the
        // folder as it resolves it, it trusts it for the launch and saves nothing (the
        // six-harness probes, 2026-11-26); a dotted key does not take.
        let spec = launch(None, &[], None);
        assert_eq!(
            config(&spec, "projects"),
            Some(r#"{"/Users/me/.consensflow4/copies/demo/T-1"={trust_level="trusted"}}"#)
        );
        // A folder on Windows, as TOML reads it.
        assert_eq!(
            config(&launch_in(r"C:\Users\Me\demo", &[]), "projects"),
            Some(r#"{"C:\\Users\\Me\\demo"={trust_level="trusted"}}"#)
        );
        // Before the person's own arguments, which Codex reads later: theirs win.
        let own = vec!["-c".to_owned(), "projects={}".to_owned()];
        let spec = launch_in("/work/demo", &own);
        let options = before_memory(&spec.args);
        let at = options.iter().position(|arg| arg.starts_with("projects={\"")).unwrap();
        assert!(at < options.len() - 2, "{options:?}");
        assert!(options.ends_with(&own));
    }

    #[test]
    fn codex_launch_opts_in() {
        assert!(Codex.board_link());
        // The server the host hands an opted-in adapter, with the same grant in the pane.
        let grant = "synthetic-member-grant";
        let mcp = McpServer {
            args: vec!["mcp".to_owned(), "member".to_owned()],
            env: vec![
                ("CF4_SOCKET".to_owned(), "/cf/host.sock".to_owned()),
                ("CF4_MEMBER".to_owned(), grant.to_owned()),
                ("CF4_ROLE".to_owned(), "worker".to_owned()),
                ("CF4_CHANNEL".to_owned(), "mcp".to_owned()),
            ],
            ..board()
        };
        let spec = installed(&MemberLaunch {
            agent_env: &mcp.env,
            mcp: Some(&mcp),
            ..crate::tests::member_launch(&[], false)
        });
        assert!(spec.args.iter().all(|arg| !arg.contains(grant)));
        assert!(spec.env.contains(&("CF4_MEMBER".to_owned(), grant.to_owned())));
        assert_eq!(
            config(&spec, "mcp_servers.cf-board"),
            Some(
                "{command=\"/app/cf4\",args=[\"mcp\",\"member\"],\
                 env_vars=[\"CF4_SOCKET\",\"CF4_MEMBER\",\"CF4_ROLE\",\"CF4_CHANNEL\",\"CF4_SESSION_META\",\
                 \"CF4_ROOT_SESSION_META\"],\
                 default_tools_approval_mode=\"approve\"}"
            )
        );
    }

    #[test]
    fn the_board_comes_as_tools_approved_and_developer_instructions_carries_the_role_text() {
        let mcp = board();
        let spec = launch(None, &[], Some(&mcp));
        // Its settings by name, from the pane's environment, where each is set.
        assert_eq!(
            config(&spec, "mcp_servers.cf-board"),
            Some(
                "{command=\"/app/cf4\",args=[\"mcp\"],\
                 env_vars=[\"CF4_MEMBER\",\"CF4_SESSION_META\",\"CF4_ROOT_SESSION_META\"],\
                 default_tools_approval_mode=\"approve\"}"
            )
        );
        assert!(spec.env.contains(&("CF4_MEMBER".to_owned(), "pass".to_owned())));
        assert!(spec.env.contains(&("CF4_SESSION_META".to_owned(), "threadId".to_owned())));
        assert!(spec.env.contains(&("CF4_ROOT_SESSION_META".to_owned(), "sessionId".to_owned())));
        assert!(spec.briefed);
        // Role brief is injected directly via `-c developer_instructions=<toml_string(brief)>` (`A2-05`).
        assert_eq!(config(&spec, "developer_instructions"), Some("\"You are a worker.\""));
        assert!(spec.args.windows(2).any(|w| w == ["-c", "developer_instructions=\"You are a worker.\""]));
        // Even without MCP, Codex receives `developer_instructions`.
        assert!(launch(None, &[], None).briefed);
        // A member's own `developer_instructions` follow the brief in the launch's
        // (`instructions_after`): they never take its place.
        assert!(Codex.pick_flags().merged.settings.contains(&"developer_instructions"));
        // Windows `.cmd`/`.bat` batch shims omit CLI brief and fall back to first-inbox delivery (`#14`).
        let shim = installed(&MemberLaunch {
            conversation: None,
            model: None,
            effort: None,
            args: &[],
            cwd: Path::new("C:\\work\\demo"),
            launch_dir: Path::new("C:\\launch\\w1"),
            cf4: Path::new("C:\\bin\\cf4.exe"),
            agent_env: &[],
            mcp: Some(&mcp),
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
        assert!(!shim.briefed);
        assert_eq!(config(&shim, "developer_instructions"), None);
    }

    fn launch_briefed(role_brief: &str, own: &[String]) -> LaunchSpec {
        installed(&MemberLaunch {
            conversation: Some(Conversation::New { name: "ignored" }),
            model: Some("gpt-5.4"),
            effort: None,
            args: own,
            cwd: Path::new("/work/demo"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &[],
            mcp: None,
            role_brief,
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

    /// A brief that would take the whole command line past `ARGV_SAFE_BOUND`, counted after
    /// TOML's escaping, is left off it and comes with the first inbox read; up to it, it is on,
    /// where it always stands (`GR-06`).
    #[test]
    fn a_brief_past_the_command_lines_bound_is_left_off_and_given_with_the_first_inbox() {
        let own = vec!["--search".to_owned()];
        let unbriefed = launch_briefed("", &own);
        assert!(!unbriefed.briefed);
        // `-c developer_instructions="<brief>"`: what the setting adds besides the brief itself.
        let around = "-c".len() + 1 + "developer_instructions=\"\"".len() + 1;
        let room = crate::ARGV_SAFE_BOUND - crate::argv_bytes("codex", &unbriefed.args) - around;
        // Just up to the bound, in multi-byte text: on, in the same place as ever.
        let fits = "é".repeat(room / 2);
        let spec = launch_briefed(&fits, &own);
        assert!(spec.briefed);
        assert_eq!(crate::argv_bytes("codex", &spec.args), crate::ARGV_SAFE_BOUND - room % 2);
        assert_eq!(config(&spec, "developer_instructions"), Some(format!("\"{fits}\"").as_str()));
        let at = spec.args.iter().position(|arg| arg.starts_with("developer_instructions=")).unwrap();
        let hooks = spec.args.iter().position(|arg| arg.starts_with("hooks.")).unwrap();
        assert!(at < hooks && before_memory(&spec.args).last().unwrap() == "--search");
        // One byte past it: left off, and the rest of the command line as it is without one.
        let past = launch_briefed(&"a".repeat(room + 1), &own);
        assert!(!past.briefed);
        assert_eq!(config(&past, "developer_instructions"), None);
        assert_eq!(past.args, unbriefed.args);
        // Quotes and backslashes are counted as TOML escapes them, twice their size.
        let escaped = launch_briefed(&"\"\\".repeat(room / 2), &own);
        assert!(!escaped.briefed, "{} bytes of brief escape to {}", room, room * 2);
        assert!(launch_briefed(&"\"\\".repeat(room / 4), &own).briefed);
    }

    /// Codex takes a conversation up on the instructions it began with. The hook of its start tells the
    /// role, from a file: also one too long for the command line, which is not asked for besides. It is
    /// where the launch has no hooks, and where the role is too long for a hook's answer as well. What
    /// the hook told is gone once the conversation is compacted: only instructions count for after.
    #[test]
    fn a_conversation_taken_up_is_briefed_by_the_hook_of_its_start() {
        const BOOT: &str = "Read your role.";
        // What is left for the role by the hook's answer and, in it, what the host says ahead of it.
        let around = r#"{"hookSpecificOutput":{"additionalContext":"\n\n","hookEventName":"UserPromptSubmit"}}"#.len();
        let most = session_role::ANSWER_MOST - around - Codex::BRIEF_REPLACES_EARLIER.len();
        let (long, too_long) = ("x".repeat(most), "x".repeat(most + 1));
        let launch = |conversation, role_brief, via_batch_shim| {
            Codex.launch(&MemberLaunch {
                conversation: Some(conversation),
                role_brief,
                role_boot: Some(BOOT),
                via_batch_shim,
                ..crate::tests::member_launch(&[], false)
            })
        };
        for (role_brief, briefed) in [("You are the \"Chief\"", true), (&*long, false)] {
            let new = launch(Conversation::New { name: "ignored" }, role_brief, false);
            assert_eq!((new.briefed, Codex.instructs_role(&new, role_brief)), (briefed, briefed));
        }
        let path = "/kept/rollout.jsonl";
        for conversation in
            [Conversation::TakeUp { name: "thread-1" }, Conversation::TakeUpFile { name: "thread-1", path }]
        {
            for (role_brief, via_batch_shim, briefed, instructed) in [
                ("You are the Chief.", false, true, true),
                (&*long, false, true, false),
                (&*too_long, false, false, false),
                ("You are the Chief.", true, false, false),
                ("", false, false, false),
            ] {
                let spec = launch(conversation, role_brief, via_batch_shim);
                let case = format!("{} bytes, batch shim {via_batch_shim}", role_brief.len());
                assert_eq!((spec.briefed, spec.starts_on(BOOT)), (briefed, !briefed), "{case}");
                assert_eq!(Codex.instructs_role(&spec, role_brief), instructed, "{case}");
                let hooked = spec.args.iter().any(|arg| arg.starts_with("hooks.SessionStart="));
                assert_eq!((hooked, spec.files.len()), (!via_batch_shim, usize::from(!via_batch_shim)), "{case}");
            }
        }
    }

    #[test]
    fn the_boards_settings_reach_the_agents_commands_by_codexs_own_policy() {
        let spec = launch(None, &[], None);
        // The member's pass rides in the pane's environment, never on the command line.
        assert_eq!(config(&spec, "shell_environment_policy.set.CF4_MEMBER"), None);
        assert!(spec.env.contains(&("CF4_MEMBER".to_owned(), "pass".to_owned())));
        assert_eq!(
            config(&spec, "shell_environment_policy.set.GIT_CONFIG_GLOBAL"),
            Some("\"/copies/demo/T-1.gitconfig\"")
        );
        assert_eq!(config(&spec, "shell_environment_policy.set.CF4_SESSION_FROM"), Some("\"CODEX_THREAD_ID\""));
        assert_eq!(config(&spec, "shell_environment_policy.set.CF4_ROOT_SESSION_FROM"), Some("\"CODEX_SESSION_ID\""));
        // PATH rides in the pane's own environment, which Codex passes on and adds to.
        assert_eq!(config(&spec, "shell_environment_policy.set.PATH"), None);
        assert!(spec.env.contains(&("PATH".to_owned(), "/app:/usr/bin".to_owned())));
    }

    /// The member's pass is a secret: no process of the machine may read it from Codex's command
    /// line (`ps`, `/proc/<pid>/cmdline`). The server and the agent's commands have it from the
    /// pane's environment; no `include_only` narrows what Codex hands its commands.
    #[test]
    fn the_members_pass_is_never_on_codexs_command_line() {
        let secret = "cf4g-0d6f4f3e-1111-4222-8333-444455556666";
        let agent_env = vec![
            ("CF4_SOCKET".to_owned(), "/cf/host.sock".to_owned()),
            ("CF4_MEMBER".to_owned(), secret.to_owned()),
            ("CF4_ROLE".to_owned(), "worker".to_owned()),
            ("CF4_CHANNEL".to_owned(), "mcp".to_owned()),
            ("PATH".to_owned(), "/app:/usr/bin".to_owned()),
        ];
        let mcp = McpServer {
            name: "cf-board".to_owned(),
            command: "/app/cf4".to_owned(),
            args: vec!["mcp".to_owned()],
            env: agent_env[..4].to_vec(),
        };
        for task in [None, Some("7")] {
            let mut agent_env = agent_env.clone();
            let mut mcp = mcp.clone();
            if let Some(task) = task {
                agent_env.push(("CF4_TASK".to_owned(), task.to_owned()));
                mcp.env.push(("CF4_TASK".to_owned(), task.to_owned()));
            }
            for conversation in [None, Some(Conversation::New { name: "n" }), Some(Conversation::TakeUp { name: "t" })]
            {
                let spec = installed(&MemberLaunch {
                    conversation,
                    model: Some("gpt-6"),
                    effort: Some("high"),
                    args: &[],
                    cwd: Path::new("/work/demo"),
                    launch_dir: Path::new("/launch/w1"),
                    cf4: Path::new("/bin/cf4"),
                    agent_env: &agent_env,
                    mcp: Some(&mcp),
                    role_brief: "You are a worker.",
                    board_only_ask: false,
                    own_settings: crate::OwnSettings::None,
                    global_settings: crate::OwnSettings::None,
                    via_batch_shim: false,
                    pre_turn: false,
                    native_memory_enabled: false,
                    role_boot: None,
                    waiting: None,
                });
                assert!(!spec.args.iter().any(|arg| arg.contains(secret)), "{:?}", spec.args);
                assert!(!spec.args.iter().any(|arg| arg.contains("include_only")), "{:?}", spec.args);
                assert!(spec.env.contains(&("CF4_MEMBER".to_owned(), secret.to_owned())));
                // Each name the server takes is set in the pane, and only those: CF4_TASK where
                // there is a task.
                let server = config(&spec, "mcp_servers.cf-board").unwrap();
                let names = server.split("env_vars=[").nth(1).and_then(|rest| rest.split(']').next()).unwrap();
                let names: Vec<&str> = names.split(',').map(|name| name.trim_matches('"')).collect();
                for name in &names {
                    assert!(spec.env.iter().any(|(set, _)| set == name), "{name} is not set: {:?}", spec.env);
                }
                assert_eq!(names.contains(&"CF4_TASK"), task.is_some(), "{names:?}");
                assert!(!server.contains("env={"), "{server}");
                // The other settings still reach the agent's commands.
                assert_eq!(config(&spec, "shell_environment_policy.set.CF4_SOCKET"), Some("\"/cf/host.sock\""));
            }
        }
    }

    #[test]
    fn a_message_is_typed_until_the_thread_is_known_and_then_queued() {
        let spec = launch(Some("gpt-small"), &["-a".to_owned(), "never".to_owned()], None);
        assert_eq!(
            spec.door,
            DeliveryDoor::Command {
                program: "codex".to_owned(),
                args: vec![
                    "queue".to_owned(),
                    "--thread".to_owned(),
                    "{session}".to_owned(),
                    "--message".to_owned(),
                    "{line}".to_owned()
                ],
                enter_after_ms: 300,
                taken_within_ms: 30_000,
            }
        );
        // The model, then the person's own arguments before the memory overrides.
        let options = before_memory(&spec.args);
        assert_eq!(options[options.len() - 4..], ["-m", "gpt-small", "-a", "never"]);
    }

    #[test]
    fn text_is_written_as_toml_reads_it() {
        assert_eq!(toml_string("plain"), "\"plain\"");
        assert_eq!(toml_string("a \"b\" \\ c\nd"), "\"a \\\"b\\\" \\\\ c\\nd\"");
        assert_eq!(toml_string("bell\u{7}"), "\"bell\\u0007\"");
    }

    /// The person's own `notify` command is theirs: a launch sets none over it, nor beside it.
    #[test]
    fn a_launch_leaves_notify_to_the_person() {
        let own = ["-c".to_owned(), "notify=[\"echo\"]".to_owned()];
        assert_eq!(config(&launch(None, &[], None), "notify"), None);
        assert_eq!(config(&launch(None, &own, None), "notify"), Some("[\"echo\"]"));
    }

    #[test]
    fn the_persons_settings_are_read_in_codexs_own_home() {
        let home = crate::HostEnv::empty(Path::new("/home/me"));
        assert_eq!(Codex.own_settings(&home, &[]), Some("/home/me/.codex/config.toml".into()));
        let lookup = |k: &str| (k == "CODEX_HOME").then(|| Path::new("/custom/codex").to_path_buf());
        let custom = crate::HostEnv::new(Path::new("/home/me"), &lookup);
        assert_eq!(Codex.own_settings(&custom, &[]), Some("/custom/codex/config.toml".into()));
    }

    /// Something waits as the terminal starts: Codex starts on the line for it, told its role or not, in a
    /// new conversation or one taken up. Never beside a prompt of the member's own, and the request to
    /// read its role, which is answered with the same inbox, goes first.
    #[test]
    fn a_launch_starts_on_the_line_for_what_waits() {
        const LINE: &str = "Read your board inbox with inbox_read.";
        const BOOT: &str = "Read your role.";
        let long = "x".repeat(crate::ARGV_SAFE_BOUND);
        let prompt = ["Hi".to_owned()];
        for conversation in [Conversation::New { name: "ignored" }, Conversation::TakeUp { name: "thread-1" }] {
            let starts_on = |args: &[String], role_brief: &str, role_boot| {
                let spec = Codex.launch(&MemberLaunch {
                    conversation: Some(conversation),
                    role_brief,
                    role_boot,
                    waiting: Some(LINE),
                    ..crate::tests::member_launch(args, false)
                });
                spec.args.iter().rposition(|arg| arg == "--").map(|at| spec.args[at + 1..].to_vec())
            };
            assert_eq!(starts_on(&[], "You are a worker.", None), Some(vec![LINE.to_owned()]));
            assert_eq!(starts_on(&[], "You are the Chief.", Some(BOOT)), Some(vec![LINE.to_owned()]));
            assert_eq!(starts_on(&[], &long, Some(BOOT)), Some(vec![BOOT.to_owned()]));
            assert_eq!(starts_on(&prompt, "You are a worker.", None), None);
        }
    }

    /// A Codex thread id is a UUIDv7, and says when the thread began; the rollout of this one is
    /// named `rollout-2026-12-13T11-08-26-…` at UTC+2.
    #[test]
    fn a_thread_id_says_when_the_thread_began() {
        assert_eq!(Codex.session_began_ms("01a26ea9-1d93-70a1-a168-ae49cd30043f"), Some(1_797_152_906_643));
        // Not a UUIDv7: an older Codex's UUIDv4 id, a name of the board's, nothing.
        for other in ["5973b6c0-94b8-487b-a530-2aeb6098ae0e", "thread-1", ""] {
            assert_eq!(Codex.session_began_ms(other), None, "{other}");
        }
        // Harnesses that do not opt in report no start time by default.
        assert_eq!(crate::Claude.session_began_ms("01a26ea9-1d93-70a1-a168-ae49cd30043f"), None);
    }

    #[test]
    fn rollout_filename_and_session_meta_parse_root_threads_and_reject_subagents() {
        assert_eq!(record::rollout_thread_id("rollout-2026-12-06T20-15-00-019b1234-abcd.jsonl"), Some("019b1234-abcd"));
        assert_eq!(record::rollout_thread_id("rollout-2026-12-06T20-15-00-019b1234.jsonl.zst"), None);
        assert_eq!(record::rollout_thread_id("other-2026-12-06T20-15-00-019b1234.jsonl"), None);

        let root = r#"{"timestamp":"2026-12-06T20:15:00.000Z","type":"session_meta","payload":{"id":"t-1","cwd":"/work/demo","source":"cli"}}"#;
        let (id, cwd, ts) = record::session_meta(root).expect("root session_meta");
        assert_eq!((id.as_str(), cwd.as_str()), ("t-1", "/work/demo"));
        assert!(ts.is_some());

        for sub in [
            r#"{"timestamp":"2026-12-06T20:15:00Z","type":"session_meta","payload":{"id":"t-2","cwd":"/work/demo","source":"subagent"}}"#,
            r#"{"timestamp":"2026-12-06T20:15:00Z","type":"session_meta","payload":{"id":"t-2","cwd":"/work/demo","source":{"subagent":{"parent":"t-1"}}}}"#,
            r#"{"timestamp":"2026-12-06T20:15:00Z","type":"session_meta","payload":{"id":"t-2","cwd":"/work/demo","parent_thread_id":"t-1"}}"#,
            r#"{"timestamp":"2026-12-06T20:15:00Z","type":"event_msg","payload":{"id":"t-2","cwd":"/work/demo"}}"#,
        ] {
            assert_eq!(record::session_meta(sub), None, "{sub}");
        }
    }

    mod models {
        use std::path::Path;

        use serde_json::{json, Value};

        use super::super::*;
        use crate::models::testing::{sent, talk};
        use crate::models::{Ended, ReadPlace};

        /// What Codex 0.165.0's app-server answered `model/list` with on 2026-10-28, hidden
        /// models included (ConsensFlow 3's recordings): signed in, the account's list; signed
        /// out, the one it ships.
        const SIGNED_IN: &str = include_str!("../../tests/fixtures/models/codex-model-list.json");
        const BUNDLED: &str = include_str!("../../tests/fixtures/models/codex-model-list-bundled.json");

        fn page(text: &str) -> Value {
            serde_json::from_str(text).unwrap()
        }

        const AT: i64 = 1_793_000_000_000;

        #[test]
        fn the_accounts_list_has_its_models_efforts_and_default_and_no_hidden_one() {
            let models = models_listed(&[page(SIGNED_IN)], Some(AT - 60_000), AT).unwrap();
            let ids: Vec<&str> = models.models.iter().map(|model| &*model.id).collect();
            assert_eq!(
                ids,
                [
                    "gpt-6.1-sol",
                    "gpt-6-astra",
                    "gpt-6.1-terra",
                    "gpt-6-sol",
                    "gpt-6-luna",
                    "gpt-5.6-sol",
                    "gpt-5.6-terra",
                    "gpt-5.6-luna"
                ],
                "gpt-reserve and codex-auto-review are hidden"
            );
            let sol = &models.models[0];
            assert_eq!(sol.label, "GPT-6.1-Sol");
            assert_eq!(sol.efforts, ["low", "medium", "high", "xhigh", "max", "ultra"]);
            assert!(sol.default_effort.is_some());
            assert!(sol.marked_default);
            assert!(!models.is_stale());
            assert_eq!(models.default_model().map(|model| &*model.id), Some("gpt-6.1-sol"));
        }

        #[test]
        fn a_list_from_no_copy_of_the_accounts_or_an_old_copy_is_stale_and_gives_no_default() {
            let bundled = models_listed(&[page(BUNDLED)], None, AT).unwrap();
            assert_eq!(
                bundled.freshness,
                cf_proto::models::Freshness::Stale {
                    why: "the list Codex ships: it holds no copy of the account's".to_owned()
                }
            );
            assert!(bundled.model("gpt-5.5").is_some(), "what Codex ships");
            assert_eq!(bundled.default_model(), None);

            let old = models_listed(&[page(SIGNED_IN)], Some(AT - MODELS_FRESH_MS - 1), AT).unwrap();
            assert_eq!(
                old.freshness,
                cf_proto::models::Freshness::Stale {
                    why: "Codex's copy of the account's list, which it could not fetch again".to_owned()
                }
            );
            // An hour to the millisecond is still fresh.
            let fresh = models_listed(&[page(SIGNED_IN)], Some(AT - MODELS_FRESH_MS), AT).unwrap();
            assert!(!fresh.is_stale());
        }

        #[test]
        fn the_copys_time_is_its_fetched_at() {
            // 2026-10-28T19:52:23.955Z, by Python's own reading of the time.
            let at = 1_793_217_143_955;
            assert_eq!(fetched_at(r#"{"fetched_at":"2026-10-28T19:52:23.955109Z","models":[]}"#), Some(at));
            assert_eq!(fetched_at(r#"{"fetched_at":"2026-10-28T19:52:23.955Z"}"#), Some(at));
            assert_eq!(fetched_at("{}"), None);
            assert_eq!(fetched_at("not json"), None);
            assert_eq!(fetched_at(r#"{"fetched_at":17}"#), None);
        }

        #[test]
        fn an_rfc_3339_time_is_read_to_the_millisecond_whatever_its_fraction_and_offset() {
            // Each against Python's `datetime.fromisoformat`.
            for (text, ms) in [
                ("1970-01-01T00:00:00Z", 0),
                ("2026-10-28T19:52:23Z", 1_793_217_143_000),
                ("2026-10-28T19:52:23.9Z", 1_793_217_143_900),
                ("2026-10-28T19:52:23.95z", 1_793_217_143_950),
                ("2026-10-28T19:52:23.955109123Z", 1_793_217_143_955),
                ("2026-10-28T21:52:23.9+02:00", 1_793_217_143_900),
                ("2000-02-29T23:59:59.999-05:30", 951_888_599_999),
                ("2024-12-31 23:59:59+00:00", 1_735_689_599_000),
                // A leap second counts as the second before it.
                ("2016-12-31T23:59:60Z", 1_483_228_799_000),
            ] {
                assert_eq!(epoch_ms(text), Some(ms), "{text}");
            }
            for wrong in [
                "",
                "2026-10-28",
                "2026-10-28T19:52:23",
                "2026-10-28T19:52:23.Z",
                "2026-13-01T00:00:00Z",
                "2026-02-29T00:00:00Z",
                "2026-10-28T24:00:00Z",
                "2026-10-28T19:52:23+0200",
                "2026-10-28T19:52:23Zjunk",
                "2026/10/28T19:52:23Z",
                "２026-10-28T19:52:23Z",
            ] {
                assert_eq!(epoch_ms(wrong), None, "{wrong}");
            }
        }

        #[test]
        fn every_page_is_read_and_a_list_of_none_is_no_list() {
            let first = json!({ "data": [{ "model": "a", "displayName": "A" }], "nextCursor": "x" });
            let second = json!({ "data": [{ "model": "b", "hidden": true }, { "id": "c" }] });
            let models = models_listed(&[first, second], Some(AT), AT).unwrap();
            let ids: Vec<&str> = models.models.iter().map(|model| &*model.id).collect();
            assert_eq!(ids, ["a", "c"]);
            assert_eq!(models_listed(&[json!({ "data": [] })], Some(AT), AT).unwrap_err(), "Codex lists no model");
        }

        fn line(value: &Value) -> String {
            value.to_string()
        }

        #[test]
        fn a_read_initializes_then_asks_each_page_until_no_cursor() {
            let lookup = |k: &str| (k == "CODEX_HOME").then(|| std::path::PathBuf::from("/me/.codex"));
            let place = ReadPlace {
                home: Path::new("/cf"),
                env: Some(crate::HostEnv::new(Path::new("/me"), &lookup)),
                refresh: false,
            };
            let mut read = Codex.model_read(&place).unwrap();
            assert_eq!((read.program.as_str(), read.args.as_slice()), ("codex", &["app-server".to_owned()][..]));
            assert_eq!(read.post_read_files, vec![Path::new("/me/.codex").join("models_cache.json")]);
            assert!(read.env.is_empty() && read.cwd.is_none() && read.pre_dirs.is_empty() && read.pre_steps.is_empty());
            let talked = talk(
                &mut *read.exchange,
                &[
                    line(&json!({ "id": 1, "result": {} })),
                    line(&json!({ "method": "thread/started" })),
                    "not json".to_owned(),
                    line(&json!({ "id": 2, "result": { "data": [{ "model": "a" }], "nextCursor": "n" } })),
                    line(&json!({ "id": 3, "result": { "data": [{ "model": "b" }], "nextCursor": null } })),
                ],
            )
            .unwrap();
            assert!(talked.done);
            let written = sent(&talked);
            let methods: Vec<&str> = written.iter().map(|line| line["method"].as_str().unwrap()).collect();
            assert_eq!(methods, ["initialize", "initialized", "model/list", "model/list"]);
            assert_eq!(written[0]["params"]["clientInfo"]["name"], "consensflow");
            assert_eq!(written[0]["params"]["capabilities"]["experimentalApi"], true);
            assert!(written[1].get("id").is_none(), "a notification");
            assert_eq!((written[2]["id"].as_u64(), written[3]["id"].as_u64()), (Some(2), Some(3)));
            assert_eq!(written[2]["params"]["cursor"], Value::Null);
            assert_eq!(written[3]["params"]["cursor"], "n");
            assert_eq!(written[2]["params"]["includeHidden"], false);
            // Codex's copy was fetched a minute before the read: the account's list.
            let ended = Ended {
                at: 1_793_217_203_955,
                post_read: vec![Some(r#"{"fetched_at":"2026-10-28T19:52:23.955Z"}"#.to_owned())],
                ..Ended::default()
            };
            let listing = read.exchange.listing(&ended).unwrap();
            let ids: Vec<&str> = listing.models.iter().map(|model| &*model.id).collect();
            assert_eq!(ids, ["a", "b"]);
            assert!(!listing.is_stale());
        }

        /// The recorded pages, each answered as Codex answers `model/list`: the account's with a
        /// copy fetched a minute before the read, and the one it ships with no copy at all.
        #[test]
        fn the_recorded_pages_read_through_the_exchange_are_the_accounts_list_or_a_stale_one() {
            let lookup = |k: &str| (k == "CODEX_HOME").then(|| std::path::PathBuf::from("/me/.codex"));
            let place = ReadPlace {
                home: Path::new("/cf"),
                env: Some(crate::HostEnv::new(Path::new("/me"), &lookup)),
                refresh: false,
            };
            let read_of = |recorded: &str, also: Option<String>| {
                let mut read = Codex.model_read(&place).unwrap();
                let mut answer = json!({ "id": 2 });
                answer["result"] = page(recorded);
                let talked =
                    talk(&mut *read.exchange, &[line(&json!({ "id": 1, "result": {} })), line(&answer)]).unwrap();
                assert!(talked.done, "one page: no next cursor");
                read.exchange
                    .listing(&Ended { at: 1_793_217_203_955, post_read: vec![also], ..Ended::default() })
                    .unwrap()
            };
            let fetched = Some(r#"{"fetched_at":"2026-10-28T19:52:23.955109Z","models":[]}"#.to_owned());
            let account = read_of(SIGNED_IN, fetched);
            assert_eq!(account, models_listed(&[page(SIGNED_IN)], Some(1_793_217_143_955), 1_793_217_203_955).unwrap());
            assert_eq!(account.models.len(), 8, "the hidden ones left out");
            assert_eq!(account.default_model().map(|model| &*model.id), Some("gpt-6.1-sol"));
            let shipped = read_of(BUNDLED, None);
            assert!(shipped.is_stale());
            assert_eq!(shipped.default_model(), None);
        }

        #[test]
        fn at_most_ten_pages_are_read_and_with_no_record_of_a_fetch_the_list_is_stale() {
            let place = ReadPlace { home: Path::new("/cf"), env: None, refresh: false };
            let mut read = Codex.model_read(&place).unwrap();
            assert!(read.post_read_files.is_empty(), "Codex's folder is not known");
            let mut lines = vec![line(&json!({ "id": 1, "result": {} }))];
            lines.extend((2..20).map(|id| {
                line(&json!({ "id": id, "result": { "data": [{ "model": format!("m{id}") }], "nextCursor": "more" } }))
            }));
            let talked = talk(&mut *read.exchange, &lines).unwrap();
            assert!(talked.done);
            assert_eq!(sent(&talked).iter().filter(|line| line["method"] == "model/list").count(), 10);
            let listing = read.exchange.listing(&Ended { at: AT, ..Ended::default() }).unwrap();
            assert_eq!(listing.models.len(), 10);
            assert!(listing.is_stale());
        }

        #[test]
        fn a_refusal_is_a_failure_with_codexs_words() {
            let place = ReadPlace { home: Path::new("/cf"), env: None, refresh: false };
            let mut read = Codex.model_read(&place).unwrap();
            let refused = talk(
                &mut *read.exchange,
                &[
                    line(&json!({ "id": 1, "result": {} })),
                    line(&json!({ "id": 2, "error": { "message": "not now" } })),
                ],
            );
            assert_eq!(refused.unwrap_err(), "codex app-server refused model/list: not now");
            let mut read = Codex.model_read(&place).unwrap();
            let refused = talk(&mut *read.exchange, &[line(&json!({ "id": 1, "error": {} }))]);
            assert_eq!(refused.unwrap_err(), "codex app-server refused initialize: no reason given");
        }

        #[test]
        fn a_codex_that_ends_or_says_nothing_before_its_last_page_is_no_list() {
            let place = ReadPlace { home: Path::new("/cf"), env: None, refresh: false };
            let mut read = Codex.model_read(&place).unwrap();
            let first_page = line(&json!({ "id": 2, "result": { "data": [{ "model": "a" }], "nextCursor": "n" } }));
            talk(&mut *read.exchange, &[line(&json!({ "id": 1, "result": {} })), first_page]).unwrap();
            let ended = Ended { at: AT, code: Some(0), by_itself: true, ..Ended::default() };
            assert_eq!(read.exchange.listing(&ended).unwrap_err(), "codex app-server ended before it answered");
            let read = Codex.model_read(&place).unwrap();
            assert_eq!(
                read.exchange.listing(&Ended::default()).unwrap_err(),
                "codex app-server did not answer within 30 s"
            );
        }
    }
}
