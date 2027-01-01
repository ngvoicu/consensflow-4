//! Muse Code.
//!
//! Muse Code reports its status when the terminal answers its questions, which the host
//! does. Its own door refuses a sender from outside, so the board's one line is typed. The
//! board reaches the agent as an MCP server, added for the run beside the person's own: not for
//! a sandbox (`--yolo` turns Muse's off, so the `cf4` command would reach the host too), but
//! because the server is this run's alone and nothing of it is saved, its pass is handed to it
//! as a whole `${VAR}` value that is never written out, and Muse hands it the session's id, by
//! which the board hears the session. Muse
//! Code does not hand a server's instructions to its model: each session of the terminal is told
//! the member's role as it starts by a hook ([`crate::hook`]), in a file of the launch's own that
//! Muse Code reads beside the person's hooks. Where the person has such a file themselves, the
//! agent reads the role with its first inbox, which a new Chief or Counsel is started on as its
//! initial prompt. It hands the server its session's id, so the board hears the session with the
//! agent's first call, and takes it up with `muse resume`.

use std::path::{Path, PathBuf};

use crate::hook::{self, Asked, Syntax};
use crate::{
    session_role, DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchFile, LaunchSpec,
    MemberLaunch, ProbeOutcome, StatusSource,
};

pub mod record;

const FLAGS: &[Flag] = &[
    Flag {
        flag: "MUSE_EXPERIMENTAL_MEMORY=0",
        why: "disable experimental memory for this launch when native memory is off",
    },
    Flag {
        flag: "-c mcpServers.cf-board={\"command\",\"args\",\"env\":{\"<NAME>\":\"${<NAME>}\"}}",
        why: "the board's MCP server for this run, beside the person's own: this run's alone, \
              and the way Muse Code hands the board its session's id. The team member's pass is \
              handed to it by name, as a whole `${VAR}` value, not written out",
    },
    Flag {
        flag: "--yolo",
        why: "Muse Code's own \"disable approval and sandbox, trust this workspace\", for this run, \
              as ConsensFlow 3 starts every team member, so that none waits on a question nobody \
              watches; nothing is saved (a throwaway home, 2026-12-02). Always: the team member's \
              own word on how it asks or on the folder's trust (--yolo, --approval-mode, \
              --disable-approval, --permission-profile, --trust-workspace) is dropped",
    },
    Flag {
        flag: "-c tui.welcome_shown=true",
        why: "on Muse Code 1.5.5 or later, skip the first-run colour picker, which reports idle \
              and takes the board's first Enter. Set for this launch only, without saving a theme",
    },
    Flag {
        flag: "--disable-request-user-input",
        why: "withholds native questions for task takers, who ask on the board",
    },
    Flag {
        flag: "-c managed_hooks_path=\"<its launch folder>/muse-hooks.json\"",
        why: "the board's hooks for this run, which Muse Code runs beside the person's own and puts \
              first: the member's role as each session of the terminal starts (`cf4 session-role`); \
              `--guard` before a call of the board's own tools, which denies it to Muse Code's \
              sub-agents: they share this terminal's MCP servers, and would otherwise read and write \
              the board as the team member; for the Chief and Counsel, `--turn` as each turn starts, \
              which hands it what changed of the team since its conversation was last told; and \
              `--mid-turn` after a tool call, which says how many messages wait. \
              None is in the person's settings or on the command line. Not where the person's \
              settings or the member's own arguments name such a file, which this would stand in for, \
              nor where those settings cannot be read. The role is not among them where it is past \
              what a hook may print (16,000 bytes, under Muse Code's 16,384). The agent then reads \
              its role with its first inbox",
    },
    Flag {
        flag: "-c managed_hooks_env_vars=[<the names of the board's variables>]",
        why: "Muse Code hands a hook none of the pane's variables but the ones named so (1.5.1): \
              those `cf4` finds its host and the team member by. Names alone, never a value",
    },
    #[cfg(windows)]
    Flag {
        flag: "CF4_HOOK_PROGRAM=\"<cf4>\"",
        why: "the board's hooks name `cf4` by this variable, whose value holds the quotes a path with \
              a space needs: Muse Code on Windows runs no command with a quote in it",
    },
    #[cfg(windows)]
    Flag {
        flag: "CF4_HOOK_ROLE=\"<its launch folder>\\role.md\"",
        why: "the role's file, as CF4_HOOK_PROGRAM names `cf4`",
    },
    Flag {
        flag: "-- <the board's request to read the role>",
        why: "for a Chief or Counsel whose run has no role hook, in a new conversation: Muse Code's \
              initial prompt, run before anything typed meanwhile. Not where the team member's own \
              arguments may hold a prompt, nor with resume, which takes none: the board then types \
              the request once Muse Code is idle",
    },
    Flag { flag: "--model <model>", why: "only when the team member names a model" },
    Flag {
        flag: "-c reasoning_effort=<effort>",
        why: "only when the team member's model was picked at an effort: one setting for this run, \
              its value JSON. Not --reasoning-effort, which Muse Code saves in the person's \
              settings",
    },
    Flag {
        flag: "resume <session>",
        why: "Muse Code's own command for coming back to a session, when the team member comes \
              back to its own: by the id Muse Code gave it, which the board heard from the \
              agent's first call. It takes no prompt: a startup prompt among the person's own \
              arguments, given when the conversation began, is left out then, and every option \
              of theirs stays",
    },
    Flag {
        flag: "CF4_SESSION_FROM=MUSE_SESSION_ID",
        why: "in the pane's environment, handed by name to the board's server: tells it which \
              variable names Muse Code's session, so the board hears it",
    },
    Flag {
        flag: "CF4_ROOT_SESSION_FROM=MUSE_THREAD_ID",
        why: "in the pane's environment, for the commands the agent runs: the two variables hold one \
              id in those of the terminal's own agent and differ in a sub-agent's, whose cf4 command \
              is refused, so that the sub-agent does not use the board as the team member",
    },
];

/// Muse Code's root options that are followed by their value, as `muse --help` lists them
/// (1.4.25).
const TAKES_A_VALUE: &[&str] = &[
    "--agents",
    "--provider",
    "--preset",
    "--model",
    "--contributor-mode",
    "-c",
    "--config",
    "--reasoning-effort",
    "--base-url",
    "--image",
    "--workspace",
    "--worktree-base",
    "--worktree-existing",
    "--approval-mode",
    "--permission-profile",
    "--approval-judge",
    "--echo-delay-ms",
    "--sandbox-network",
];

/// Its options whose value may be left out (`-w, --worktree [<MODE>]`): the word after one is
/// its value when that word is no option.
const MAY_TAKE_A_VALUE: &[&str] = &["-w", "--worktree"];

/// The person's own arguments without their startup prompt: every option, with its value,
/// and no word that is no option's. After a bare `--` all is the prompt. For an unknown flag,
/// a following non-flag word is kept as its value when another flag (or `--`) appears later in
/// the argument list, while a trailing non-flag word is dropped as a startup prompt (`ARCH-16`).
fn options_only(own: &[String]) -> Vec<String> {
    let mut kept = Vec::with_capacity(own.len());
    let mut i = 0;
    while i < own.len() {
        let word = &own[i];
        i += 1;
        if word == "--" {
            break;
        }
        if !word.starts_with('-') {
            continue;
        }
        kept.push(word.clone());
        let written_with_it = word.contains('=') || (word.starts_with("-c") && word.len() > 2);
        if written_with_it {
            continue;
        }
        let takes = TAKES_A_VALUE.contains(&word.as_str());
        let may = MAY_TAKE_A_VALUE.contains(&word.as_str());
        let next_is_value = own.get(i).is_some_and(|next| !next.starts_with('-'));
        let unknown_with_later_option = !takes
            && !may
            && next_is_value
            && own.get(i + 1..).is_some_and(|rest| rest.iter().any(|w| w.starts_with('-')));
        if (takes && i < own.len()) || (may && next_is_value) || unknown_with_later_option {
            kept.push(own[i].clone());
            i += 1;
        }
    }
    kept
}

/// How Muse Code's models are read, as the person could run it: its host, `muse serve`, over
/// its own wire (MSP: JSON-RPC 2.0, one object a line), asked `model/list` after its
/// `initialize`. No turn is asked for, and no allowance is spent.
const MODELS_HOW: &str = "muse serve --no-session-log: model/list";

/// What a failure of the read names the program as.
const MODELS_WHAT: &str = "muse serve";

/// Why a list Muse Code answered from what it ships is stale (ConsensFlow 3's words): it is not
/// the account's, and gives no default.
const MODELS_BUNDLED: &str =
    "Muse listed the models it ships, not the account's: it has no login here, or has not fetched its catalog yet";

/// What `muse serve` is started with: its host with no log of its own session, letting Muse
/// select whichever provider the user's own config chooses (`ARCH-16`).
const SERVE_ARGS: [&str; 2] = ["serve", "--no-session-log"];

/// Whether the model `id` names is a contributor model: `-contributor` ends it, or its
/// description says what Meta does with what it sees.
fn contributor(id: &str, description: Option<&str>) -> bool {
    cf_proto::models::is_contributor(id)
        || description.is_some_and(|said| said.contains("may be used for product improvement"))
}

/// What a `model/list` result read at `at` says, as ConsensFlow 3 reads it. A model Muse Code
/// hides from its pickers (its image model) is left out. `source` says where the list came from:
/// `providerCatalog` is the account's own, fetched with its login; any other is what Muse Code
/// ships, which is stale. A contributor model is marked: Muse Code marks one its default on a
/// fresh config, and the listing's default is then its twin. Fails where it names no model.
fn models_listed(result: &serde_json::Value, at: i64) -> Result<cf_proto::ModelListing, String> {
    use serde_json::Value;
    let rows = result.get("models").and_then(Value::as_array).ok_or("Muse's model list has no models")?;
    let text = |row: &Value, name: &str| row.get(name).and_then(Value::as_str).map(str::to_owned);
    let words = |list: Option<&Value>| -> Vec<String> {
        list.and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|word| word.as_str().map(str::to_owned))
            .collect()
    };
    let models: Vec<cf_proto::ModelChoice> = rows
        .iter()
        .filter(|row| row.get("visibility").and_then(Value::as_str) != Some("hidden"))
        .filter_map(|row| {
            let id = text(row, "modelId").filter(|id| !id.is_empty())?;
            let mut efforts = words(row.get("variants"));
            if efforts.is_empty() {
                efforts = row
                    .get("reasoningEffortVariants")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|variant| variant.get("tier").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect();
            }
            let description = text(row, "description");
            let mut choice = cf_proto::ModelChoice::new(id.clone(), text(row, "displayLabel").unwrap_or(id.clone()));
            choice.contributor = contributor(&id, description.as_deref());
            choice.efforts = efforts;
            choice.default_effort = text(row, "defaultReasoningEffort");
            choice.marked_default = row.get("isDefault") == Some(&Value::Bool(true));
            Some(choice)
        })
        .collect();
    if models.is_empty() {
        return Err("Muse's model list names no model".to_owned());
    }
    let listing = cf_proto::ModelListing::read(models, at, MODELS_HOW);
    Ok(if result.get("source").and_then(Value::as_str) == Some("providerCatalog") {
        listing
    } else {
        listing.stale(MODELS_BUNDLED)
    })
}

/// What the read waits for an answer to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Awaited {
    Initialize,
    List,
    Done,
}

impl Awaited {
    /// The request's id and method.
    fn request(self) -> (u64, &'static str) {
        match self {
            Self::Initialize => (1, "initialize"),
            Self::List | Self::Done => (2, "model/list"),
        }
    }
}

/// The read's conversation, as ConsensFlow 3 holds it with `muse serve`: `initialize`; at its
/// answer the `initialized` notification (the host rejects everything before both) and
/// `model/list`; done at the list. A request is answered by the reply of its own id: the
/// notifications and the replies of other ids that come between are passed over.
struct ModelsAsked {
    awaited: Awaited,
    result: Option<serde_json::Value>,
}

impl crate::models::Exchange for ModelsAsked {
    fn start(&mut self) -> Vec<String> {
        let initialize = serde_json::json!({
            "jsonrpc": "2.0",
            "id": Awaited::Initialize.request().0,
            "method": "initialize",
            "params": {
                "clientInfo": { "name": "consensflow", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": { "experimentalApi": false },
            },
        });
        vec![initialize.to_string()]
    }

    fn line(&mut self, line: &str, _at_ms: u64) -> Result<crate::models::Step, String> {
        use crate::models::Step;
        let Ok(reply) = serde_json::from_str::<serde_json::Value>(line) else {
            return Ok(Step::Read);
        };
        let (id, method) = self.awaited.request();
        if self.awaited == Awaited::Done
            || reply.get("id").and_then(serde_json::Value::as_u64) != Some(id)
            || reply.get("method").is_some()
        {
            return Ok(Step::Read);
        }
        if let Some(error) = reply.get("error") {
            let said = error.get("message").and_then(serde_json::Value::as_str).unwrap_or("no reason given");
            return Err(format!("{MODELS_WHAT} refused {method}: {said}"));
        }
        let result = reply.get("result").cloned().unwrap_or(serde_json::Value::Null);
        if self.awaited == Awaited::Initialize {
            self.awaited = Awaited::List;
            let initialized = serde_json::json!({ "jsonrpc": "2.0", "method": "initialized" });
            let (id, method) = self.awaited.request();
            let list = serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": {} });
            return Ok(Step::Write(vec![initialized.to_string(), list.to_string()]));
        }
        self.awaited = Awaited::Done;
        self.result = Some(result);
        Ok(Step::Done)
    }

    fn listing(self: Box<Self>, ended: &crate::models::Ended) -> Result<cf_proto::ModelListing, String> {
        match (&self.result, ended.by_itself) {
            (Some(result), _) => models_listed(result, ended.at),
            (None, true) => Err(format!("{MODELS_WHAT} ended before it answered {}", self.awaited.request().1)),
            (None, false) => Err(crate::models::unanswered(MODELS_WHAT, ended)),
        }
    }
}

/// The variable Muse Code names the agent's session in, for the MCP servers it starts.
/// In a sub-agent's commands too it is the terminal's own.
const SESSION_IN_ENV: &str = "MUSE_SESSION_ID";

/// The variable Muse Code 1.4.28 names the agent's own thread in, for the commands it runs alone
/// (an MCP server has none): the session's id in those of the terminal's own agent, at its start,
/// after `/new` and `muse resume`; another in a sub-agent's.
const THREAD_IN_ENV: &str = "MUSE_THREAD_ID";

/// The board's tools, as Muse Code 1.4.28 names those of its server (`cf-board`) to a hook's
/// matcher: the server's `-` is a `_` in a tool's name.
const BOARD_MCP_MATCHER: &str = "^mcp__cf_board__";

/// The setting that names a file of hooks Muse Code runs beside those of the person's settings.
const HOOKS_FILE: &str = "managed_hooks_path";

/// The setting that names the variables those hooks are handed.
const HOOKS_ENV: &str = "managed_hooks_env_vars";

pub struct Muse;

impl Harness for Muse {
    fn id(&self) -> &'static str {
        "muse"
    }

    fn resolve_executable(&self, found: PathBuf) -> Result<PathBuf, String> {
        resolved_launcher(found, cfg!(windows))
    }

    /// Its sessions' folders, by the day each began, each with its log and its lock; whose a
    /// session is, by the process of `muse-bin` its log or its lock names ([`record`]).
    fn session_scan(&self) -> Option<crate::scan::SessionScan> {
        Some(crate::scan::SessionScan {
            sessions_dir: record::sessions_dir,
            layout: crate::scan::SessionLayout::Folder { files: &[record::SESSION_LOG, record::SESSION_LOCK] },
            owner: crate::scan::SessionOwner::Pid,
            named: |name| {
                record::uuidv7_ms(name)
                    .map(|began_ms| crate::scan::SessionName { id: name.to_owned(), began_ms: Some(began_ms) })
            },
            facts: |heads| {
                let head = |at: usize| heads.get(at).and_then(Option::as_deref);
                let pid = head(0).and_then(record::route_facts_pid).or_else(|| head(1).and_then(record::lock_pid));
                Some(crate::scan::SessionFacts { pid, ..Default::default() })
            },
        })
    }

    /// On Windows its builds send no status of their own (`1.4.25` and earlier): its session's
    /// log says it ([`record::log_status`]).
    fn status_in_record(&self) -> Option<crate::StatusInRecord> {
        cfg!(windows).then_some(record::log_status as crate::StatusInRecord)
    }

    fn meta(&self) -> HarnessMeta {
        HarnessMeta {
            id: "muse",
            display_name: "Muse Code",
            program: "muse",
            capabilities: HarnessCapabilities {
                can_generate_images: true,
                can_generate_videos: true,
                supports_mcp: true,
            },
            install: InstallPaths {
                home_dirs: &[&[".local", "bin"]],
                windows_local_dir: Some(&["Programs", "muse"]),
                managed_bin_env: None,
            },
            asks_folder_trust: false,
            login_args: &["login"],
        }
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    /// By `muse --help`: its `resume` command says which session it is to be in, and
    /// `--no-session-log` keeps none.
    fn conversation_flags(&self) -> crate::pick::ConversationFlags {
        crate::pick::ConversationFlags {
            flags: &["--no-session-log"],
            commands: &["resume"],
            command_flags: &["--last"],
            valued: TAKES_A_VALUE,
            ..Default::default()
        }
    }

    /// `--model`; `--reasoning-effort` and its alias `--effort`, which save the effort in the
    /// person's settings (so it is passed once, as a setting of the run's: `-c
    /// reasoning_effort`); and that setting itself (`muse --help`). Its `--provider` is a mode
    /// of its own, not the model's.
    fn pick_flags(&self) -> crate::pick::PickFlags {
        crate::pick::PickFlags {
            model: &["--model"],
            effort: &["--reasoning-effort", "--effort"],
            setting: &["-c", "--config"],
            effort_setting: Some("reasoning_effort"),
            fixed: crate::pick::Options {
                valued: &["--approval-mode", "--permission-profile"],
                flags: &["--yolo", "--disable-approval", "--trust-workspace"],
                settings: &["tui.welcome_shown"],
                ..Default::default()
            },
            // Muse Code's hooks and terminal settings stay with this harness.
            merged: crate::pick::Options { settings: &["hooks", HOOKS_FILE, HOOKS_ENV, "tui"], ..Default::default() },
            ..Default::default()
        }
    }
    /// `muse serve`'s `model/list`, with no update check: `muse` is its launcher, which runs
    /// one an hour unless told not to.
    fn model_read(&self, _place: &crate::models::ReadPlace<'_>) -> Option<crate::models::ModelRead> {
        Some(crate::models::ModelRead {
            program: "muse".to_owned(),
            args: SERVE_ARGS.map(str::to_owned).to_vec(),
            env: vec![("MUSE_NO_AUTO_UPDATE".to_owned(), "1".to_owned())],
            cwd: None,
            pre_dirs: Vec::new(),
            pre_steps: Vec::new(),
            post_read_files: Vec::new(),
            bound_ms: cf_proto::models::LISTING_TIMEOUT_MS,
            how: MODELS_HOW,
            exchange: Box::new(ModelsAsked { awaited: Awaited::Initialize, result: None }),
        })
    }

    /// The log of the session it named to the board's server, as ConsensFlow 3 finds and
    /// reads it ([`record`]).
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
    /// `muse/settings.json` in the person's config folder, on Windows too: whether it names a file of
    /// hooks is read at each launch.
    fn own_settings(&self, env: &crate::HostEnv<'_>, _own_args: &[String]) -> Option<PathBuf> {
        Some(env.config_home().join("muse").join("settings.json"))
    }

    fn tells_role_by_hook(&self) -> bool {
        true
    }

    fn launch_warning(&self, member: &MemberLaunch<'_>) -> Option<String> {
        (!may_name_a_hooks_file(member)).then(|| {
            crate::without_hooks(
                "Muse Code runs one file of hooks for a session, and its settings.json or this member's own arguments \
                 name another (managed_hooks_path), or that file cannot be read. Correct it, then restart this \
                 terminal.",
            )
        })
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
        version: &dyn Fn() -> Option<String>,
        _accepts: &dyn Fn(&[&str]) -> ProbeOutcome,
    ) -> LaunchSpec {
        let mut args = Vec::new();
        let mut env = member.agent_env.to_vec();
        for (key, disable) in [
            ("MUSE_EXPERIMENTAL_MEMORY", !member.native_memory_enabled),
            ("MUSE_EXPERIMENTAL_CUA", caps.muse.disable_experimental_cua),
        ] {
            if disable {
                env.retain(|(name, _)| name != key);
                env.push((key.to_owned(), "0".to_owned()));
            }
        }
        // Muse Code names the session, and the board's `cf4` command and server are told which
        // variable holds that name. `cf4` compares it with the thread's, whichever is the root's.
        let from = ("CF4_SESSION_FROM".to_owned(), SESSION_IN_ENV.to_owned());
        env.push(from.clone());
        env.push(("CF4_ROOT_SESSION_FROM".to_owned(), THREAD_IN_ENV.to_owned()));
        if let Some(mcp) = member.mcp {
            // The server's settings ride in the pane's environment and are passed on by
            // name: Muse Code takes a value there only as one whole `${NAME}`.
            let mut by_name = serde_json::Map::new();
            let mut server_env = mcp.env.clone();
            server_env.push(from);
            for pair in &server_env {
                if !env.contains(pair) {
                    env.push(pair.clone());
                }
                by_name.insert(pair.0.clone(), format!("${{{}}}", pair.0).into());
            }
            let server = serde_json::json!({
                "command": mcp.command,
                "args": mcp.args,
                "env": by_name,
            });
            args.push("-c".to_owned());
            args.push(format!("mcpServers.{}={server}", mcp.name));
        }
        let role = LaunchFile::role(member.launch_dir, member.role_brief);
        let mut files = Vec::new();
        let mut briefed = false;
        if may_name_a_hooks_file(member) {
            briefed = session_role::start_tells_the_role(member, self.hook_answer_most());
            let hooks = board_hooks(member, briefed.then_some(&*role.path), cfg!(windows));
            env.extend(hooks.paths);
            let names: Vec<&str> =
                env.iter().map(|(name, _)| name.as_str()).filter(|name| name.starts_with("CF4_")).collect();
            let hooks_file = member.launch_dir.join("muse-hooks.json");
            args.extend([
                "-c".to_owned(),
                format!("{HOOKS_FILE}={}", serde_json::Value::from(hooks_file.to_string_lossy())),
                "-c".to_owned(),
                format!("{HOOKS_ENV}={}", serde_json::Value::from(names)),
            ]);
            files.push(LaunchFile { path: hooks_file, contents: hooks.file.to_string() });
            if briefed {
                files.push(role);
            }
        }
        // The member's own approval mode and welcome option are dropped before launch (`pick_flags`).
        args.push("--yolo".to_owned());
        let own = if version().is_some_and(|said| supports_welcome(&said)) {
            let (welcome, own) = skip_welcome(member.args);
            args.extend(["-c".to_owned(), welcome]);
            own
        } else {
            member.args.to_vec()
        };
        let disable = "--disable-request-user-input";
        if member.board_only_ask && !member.args.iter().take_while(|arg| *arg != "--").any(|arg| arg == disable) {
            args.push(disable.to_owned());
        }
        if let Some(model) = member.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        // Muse Code's effort as one setting for this run: its --reasoning-effort writes the
        // effort into the person's own settings (a throwaway home, 2026-12-02), and this does not.
        if let Some(effort) = member.effort {
            args.extend(["-c".to_owned(), format!("reasoning_effort={}", serde_json::Value::from(effort))]);
        }
        match member.conversation {
            // Root options may stand on either side of `resume`; a prompt may not.
            Some(crate::Conversation::TakeUp { name } | crate::Conversation::TakeUpFile { name, .. }) => {
                args.push("resume".to_owned());
                args.push(name.to_owned());
                args.extend(options_only(&own));
            }
            _ => {
                args.extend(own);
                // Muse Code 1.5.1 runs it once the board's server is up, ahead of a line typed
                // meanwhile. Its `resume` takes no prompt: the board types the request there.
                let boot =
                    member.role_boot.filter(|_| !briefed && !crate::may_hold_a_prompt(member.args, TAKES_A_VALUE));
                if let Some(line) = boot {
                    args.extend(["--".to_owned(), line.to_owned()]);
                }
            }
        }

        LaunchSpec {
            conversation: match member.conversation {
                Some(_) => crate::Named::FromTheAgent,
                None => crate::Named::NotKept,
            },
            program: "muse".to_owned(),
            args,
            env,
            briefed,
            files,
            door: DeliveryDoor::TypedLine { enter_after_ms: 300 },
            status: StatusSource { settle_ms: 500, first_turn_within_ms: 0, passive_permission_block: None },
        }
    }
}

/// Muse exits 2 on unknown settings. 1.5.5 is the earliest version verified to accept
/// `tui.welcome_shown`. Its `--version` prints `Muse Code 1.5.5 (1.5.5-R11585.1)`.
fn supports_welcome(said: &str) -> bool {
    let version = || {
        let release = said.trim().strip_prefix("Muse Code ")?.split_whitespace().next()?;
        let numbers = release.split('.').map(str::parse::<u32>).collect::<Result<Vec<_>, _>>().ok()?;
        <[u32; 3]>::try_from(numbers).ok()
    };
    version().is_some_and(|version| version >= [1, 5, 5])
}

/// Muse refuses both a repeated setting and a setting beside its parent. `drop_fixed` takes
/// out the dotted key. Keep the other keys of a whole `tui` setting, converting an inline
/// TOML table to the JSON object Muse requires.
fn skip_welcome(own: &[String]) -> (String, Vec<String>) {
    let tui = crate::pick::Options { settings: &["tui"], ..Default::default() };
    let (settings, rest) = crate::pick::take_out(&Muse.pick_flags(), &tui, own);
    let welcome = "tui.welcome_shown=true".to_owned();
    let whole = match settings.as_slice() {
        [] => return (welcome, rest),
        [setting] if setting.name == "tui" => setting.value.as_deref(),
        _ => return (welcome, own.to_vec()),
    };
    let parsed = whole.and_then(|value| {
        serde_json::from_str(value).ok().or_else(|| value.trim().parse::<toml::Value>().ok()?.try_into().ok())
    });
    match parsed {
        Some(serde_json::Value::Object(mut object)) => {
            object.insert("welcome_shown".to_owned(), true.into());
            (format!("tui={}", serde_json::Value::Object(object)), rest)
        }
        // Muse accepts both as empty settings, but refuses either alongside a dotted key.
        Some(serde_json::Value::Null) => (welcome, rest),
        Some(serde_json::Value::Array(items)) if items.is_empty() => (welcome, rest),
        _ => (welcome, own.to_vec()),
    }
}

/// Whether the launch may name Muse Code the board's own file of hooks: not where the person's
/// settings or the member's arguments name one, which this would stand in for (or clash with: Muse
/// Code refuses a setting given twice), nor where those settings cannot be read to tell.
fn may_name_a_hooks_file(member: &MemberLaunch<'_>) -> bool {
    let named = crate::pick::Options { settings: &[HOOKS_FILE, HOOKS_ENV], ..Default::default() };
    let (theirs, _) = crate::pick::take_out(&Muse.pick_flags(), &named, member.args);
    let settings = crate::session_role::own_object(member.own_settings, false);
    theirs.is_empty() && settings.is_some_and(|settings| !settings.contains_key(HOOKS_FILE))
}

/// The board's hooks for a run ([`board_hooks`]).
struct BoardHooks {
    /// What their file holds.
    file: serde_json::Value,
    /// On Windows, the variables their commands name each path by.
    paths: Vec<(String, String)>,
}

/// The board's hooks: the role in `role_file` as a session starts (the session's id alone is told
/// to the host where there is none), the guard that keeps the board's tools from sub-agents, which
/// share the terminal's MCP servers (their events alone name an `agent_id`; Muse Code 1.4.28), and
/// the member's of its turns ([`hook::of_turns`]).
fn board_hooks(member: &MemberLaunch<'_>, role_file: Option<&Path>, windows: bool) -> BoardHooks {
    let mut paths = Vec::new();
    let (syntax, cf4, role_file) = if windows {
        let quoted = |path: &Path| format!("\"{}\"", path.display());
        paths.push(("CF4_HOOK_PROGRAM".to_owned(), quoted(member.cf4)));
        paths.extend(role_file.map(|file| ("CF4_HOOK_ROLE".to_owned(), quoted(file))));
        (Syntax::Bare, Path::new("%CF4_HOOK_PROGRAM%"), role_file.map(|_| Path::new("%CF4_HOOK_ROLE%")))
    } else {
        (Syntax::Posix, member.cf4, role_file)
    };
    let start = role_file.map_or(Asked::Quiet, Asked::Role);
    let turns = hook::of_turns(member).iter().map(|&(event, asked)| (event, "", asked));
    let hooks: serde_json::Map<_, _> = [("SessionStart", "", start), ("PreToolUse", BOARD_MCP_MATCHER, Asked::Guard)]
        .into_iter()
        .chain(turns)
        .filter_map(|(event, matcher, asked)| Some((event.to_owned(), vec![syntax.group(matcher, cf4, asked)?].into())))
        .collect();
    BoardHooks { file: serde_json::json!({ "hooks": hooks }), paths }
}

/// Maximum bytes read from `.muse-version` beside the Muse launcher (a version line is ~15 bytes).
const PIN_FILE_MAX_BYTES: u64 = 256;

/// Returns whether `line` strictly matches Muse Code's `.muse-version` format:
/// `<major>.<minor>.<patch>-R<release>[.<patch>]` (ASCII digits only, no path separators).
fn is_valid_pinned_version(line: &str) -> bool {
    let Some((semver, rest)) = line.split_once("-R") else {
        return false;
    };
    let all_digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let mut nums = semver.split('.');
    let semver_ok = nums.next().is_some_and(all_digits)
        && nums.next().is_some_and(all_digits)
        && nums.next().is_some_and(all_digits)
        && nums.next().is_none();
    if !semver_ok {
        return false;
    }
    match rest.split_once('.') {
        Some((rel, sub)) => all_digits(rel) && all_digits(sub),
        None => all_digits(rest),
    }
}

/// Muse Code's launcher as the board runs it: its pinned native binary where there is one
/// ([`pinned_binary`]). On Windows, a batch launcher with none beside it is refused: `cmd.exe`
/// and PowerShell strip the quotes out of the JSON in its `-c` settings.
pub fn resolved_launcher(found: PathBuf, windows: bool) -> Result<PathBuf, String> {
    let program = pinned_binary(&found, windows).unwrap_or(found);
    if windows && crate::is_batch_shim(&program) {
        return Err(format!(
            "Muse Code's Windows launcher ({}) is a batch file with no pinned muse-bin-<version>.exe beside it (cmd.exe/PowerShell strip JSON quotes from -c flags): run `muse --version` once to finish its install or update",
            program.display()
        ));
    }
    Ok(program)
}

/// Resolves Muse Code's launcher (`muse` on Unix, `muse.cmd` on Windows) to the pinned native
/// binary `muse-bin-<version>[.exe]` named by `.muse-version` beside it (following symlinks).
///
/// Running `muse-bin-<version>.exe` directly on Windows bypasses `muse.cmd` -> PowerShell 5.1,
/// which otherwise strips double quotes inside JSON `-c mcpServers.cf-board={...}` arguments and
/// prevents Muse Code from starting. On Unix it also prevents mid-task auto-update races.
pub fn pinned_binary(launcher: &Path, windows: bool) -> Option<PathBuf> {
    use std::io::Read as _;

    let real = std::fs::canonicalize(launcher).unwrap_or_else(|_| launcher.to_path_buf());
    let dir = real.parent()?;
    let pin_path = dir.join(".muse-version");
    // Check regular file before opening so a FIFO/named pipe can never block the host.
    if !std::fs::symlink_metadata(&pin_path).ok()?.file_type().is_file() {
        return None;
    }
    let file = std::fs::File::open(&pin_path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(PIN_FILE_MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > PIN_FILE_MAX_BYTES {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    let version = text.trim_start_matches('\u{feff}').trim();
    if !is_valid_pinned_version(version) {
        return None;
    }
    let suffix = if windows { ".exe" } else { "" };
    let binary = dir.join(format!("muse-bin-{version}{suffix}"));
    binary.is_file().then_some(binary)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn installed(member: &MemberLaunch<'_>) -> LaunchSpec {
        Muse.launch_on_installed(
            member,
            &Default::default(),
            &|| Some("Muse Code 1.5.5 (1.5.5-R11585.1)".to_owned()),
            &|_| ProbeOutcome::Unknown,
        )
    }

    fn launch(model: Option<&str>, own: &[String]) -> LaunchSpec {
        launch_with(model, own, None)
    }

    fn launch_with(model: Option<&str>, own: &[String], mcp: Option<&crate::McpServer>) -> LaunchSpec {
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        installed(&MemberLaunch {
            model,
            cwd: Path::new("/copies/demo/T-1"),
            agent_env: &agent_env,
            mcp,
            role_brief: "You are a worker.",
            ..crate::tests::member_launch(own, false)
        })
    }

    #[test]
    fn board_only_ask_disables_native_questions_once() {
        let disable = "--disable-request-user-input";
        for conversation in [None, Some(crate::Conversation::TakeUp { name: "session" })] {
            let count = |args: &[String], board_only_ask| {
                let member = MemberLaunch { conversation, ..crate::tests::member_launch(args, board_only_ask) };
                Muse.launch(&member).args.iter().take_while(|arg| *arg != "--").filter(|arg| *arg == disable).count()
            };
            assert_eq!(count(&[], false), 0);
            assert_eq!(count(&[], true), 1);
            let own = [disable.to_owned()];
            assert_eq!(count(&own, true), 1);
            assert_eq!(count(&own, false), 1);
            // After -- the same word is a prompt, even if resume later drops it.
            assert_eq!(count(&["--".to_owned(), disable.to_owned()], true), 1);
        }
    }

    #[test]
    fn capability_sets_muse_experimental_cua_zero_without_duplicating() {
        let mut caps = crate::capabilities::LaunchCapabilities::default();
        caps.muse.disable_experimental_cua = true;
        let agent_env = vec![("MUSE_EXPERIMENTAL_CUA".to_owned(), "1".to_owned())];
        let mut member = crate::tests::member_launch(&[], false);
        member.agent_env = &agent_env;
        let spec = Muse.launch_with_capabilities(&member, &caps);
        let vals: Vec<&str> =
            spec.env.iter().filter(|(k, _)| k == "MUSE_EXPERIMENTAL_CUA").map(|(_, v)| v.as_str()).collect();
        assert_eq!(vals, ["0"]);
    }

    #[test]
    fn the_board_comes_as_one_server_added_for_the_run_with_its_settings_passed_by_name() {
        let mcp = crate::McpServer {
            name: "cf-board".to_owned(),
            command: "/app/cf4".to_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![("CF4_MEMBER".to_owned(), "pass".to_owned()), ("CF4_ROLE".to_owned(), "worker".to_owned())],
        };
        let spec = launch_with(None, &[], Some(&mcp));
        assert_eq!(spec.args[0], "-c");
        let (key, value) = spec.args[1].split_once('=').unwrap();
        // One server under its own key: the person's own servers are neither read nor named.
        assert_eq!(key, "mcpServers.cf-board");
        let server: serde_json::Value = serde_json::from_str(value).unwrap();
        assert_eq!(server["command"], "/app/cf4");
        assert_eq!(server["args"][0], "mcp");
        assert_eq!(
            server["env"],
            serde_json::json!({
                "CF4_MEMBER": "${CF4_MEMBER}",
                "CF4_ROLE": "${CF4_ROLE}",
                "CF4_SESSION_FROM": "${CF4_SESSION_FROM}",
            })
        );
        // Muse Code refuses the run for a key it does not know there.
        assert_eq!(server.as_object().unwrap().len(), 3);
        // The pass itself is nowhere on the command line.
        assert!(spec.args.iter().all(|arg| !arg.contains("pass")), "{:?}", spec.args);
        // The pane's environment holds what the server is handed, each once.
        let handed: Vec<_> = spec.env.iter().filter(|(name, _)| !name.starts_with("CF4_HOOK_")).cloned().collect();
        assert_eq!(
            handed,
            [
                ("CF4_MEMBER".to_owned(), "pass".to_owned()),
                ("MUSE_EXPERIMENTAL_MEMORY".to_owned(), "0".to_owned()),
                ("CF4_SESSION_FROM".to_owned(), "MUSE_SESSION_ID".to_owned()),
                ("CF4_ROOT_SESSION_FROM".to_owned(), "MUSE_THREAD_ID".to_owned()),
                ("CF4_ROLE".to_owned(), "worker".to_owned()),
            ]
        );
        // Muse Code does not hand a server's instructions to its model: the role comes by the
        // board's hooks.
        assert!(spec.briefed);
    }

    /// The arguments with the board's hooks (tested on their own) left aside.
    fn but_hooks(args: &[String]) -> Vec<String> {
        let hooks = crate::pick::Options { settings: &[HOOKS_FILE, HOOKS_ENV], ..Default::default() };
        crate::pick::take_out(&Muse.pick_flags(), &hooks, args).1
    }

    fn taken_up(own: &[&str]) -> Vec<String> {
        let own: Vec<String> = own.iter().map(|arg| (*arg).to_owned()).collect();
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        let spec = installed(&MemberLaunch {
            conversation: Some(crate::Conversation::TakeUp { name: "4f1c2d3e-0000-4000-8000-000000000001" }),
            model: Some("small"),
            cwd: Path::new("/projects/demo"),
            agent_env: &agent_env,
            role_brief: "You are a worker.",
            ..crate::tests::member_launch(&own, false)
        });
        but_hooks(&spec.args)
    }

    /// `muse resume <session>` takes the session and the root options, and no prompt: with a
    /// startup prompt beside it, Muse Code refuses the whole line ("unknown argument
    /// `resume`") and ends, and the team member would be started on a new conversation. The
    /// prompt was given when the conversation began; taken up, it is left out, and every
    /// option of the person's stays, with its value.
    #[test]
    fn a_conversation_taken_up_keeps_the_persons_options_and_leaves_out_their_startup_prompt() {
        // Not asking, which trusts the folder too (--yolo), always.
        let with = |rest: &[&str]| -> Vec<String> {
            let session = [
                "--yolo",
                "-c",
                "tui.welcome_shown=true",
                "--model",
                "small",
                "resume",
                "4f1c2d3e-0000-4000-8000-000000000001",
            ];
            session.iter().chain(rest).map(|arg| (*arg).to_owned()).collect()
        };
        assert_eq!(taken_up(&["--echo-delay-ms", "5", "Start by reading README.md"]), with(&["--echo-delay-ms", "5"]));
        // Options written with their value after an equals sign, or stuck to `-c`; a value
        // that is not an option's own is the prompt.
        assert_eq!(
            taken_up(&["-c", "a.b=1", "-cx=2", "--provider=auto", "go on", "--echo-delay-ms", "5"]),
            with(&["-c", "a.b=1", "-cx=2", "--provider=auto", "--echo-delay-ms", "5"])
        );
        // `--worktree` takes the word after it when that is no option, as Muse Code reads it.
        assert_eq!(taken_up(&["-w", "auto", "--provider=auto"]), with(&["-w", "auto", "--provider=auto"]));
        assert_eq!(taken_up(&["--worktree", "--provider=auto", "hi"]), with(&["--worktree", "--provider=auto"]));
        // After a bare `--`, everything is the prompt.
        assert_eq!(taken_up(&["--provider=auto", "--", "--not-an-option"]), with(&["--provider=auto"]));
        // Nothing of the person's is left out where there is no prompt.
        assert_eq!(taken_up(&["--echo-delay-ms", "5"]), with(&["--echo-delay-ms", "5"]));
        // Unknown value-taking flags followed by another option retain their value (`ARCH-16`).
        assert_eq!(
            taken_up(&["--future-flag", "custom-value", "--verbose", "trailing prompt"]),
            with(&["--future-flag", "custom-value", "--verbose"])
        );
    }

    /// A first launch keeps the person's startup prompt: it begins the conversation.
    #[test]
    fn a_first_launch_keeps_the_persons_startup_prompt() {
        let spec =
            launch(None, &["--echo-delay-ms".to_owned(), "5".to_owned(), "Start by reading README.md".to_owned()]);
        assert_eq!(
            but_hooks(&spec.args),
            ["--yolo", "-c", "tui.welcome_shown=true", "--echo-delay-ms", "5", "Start by reading README.md"]
        );
    }

    #[test]
    fn only_a_known_compatible_version_gets_the_welcome_setting() {
        let own = ["-c", r#"tui.theme="dark""#].map(str::to_owned);
        for conversation in [None, Some(crate::Conversation::TakeUp { name: "s-1" })] {
            let member = MemberLaunch { conversation, ..crate::tests::member_launch(&own, false) };
            for (version, supported) in [
                (Some("Muse Code 1.5.5 (1.5.5-R11585.1)"), true),
                (Some("Muse Code 1.5.10"), true),
                (Some("Muse Code 2.0.0"), true),
                (Some("Muse Code 1.5.4"), false),
                (Some("Muse Code 1.4.28 (1.4.28-R9500)"), false),
                (Some("Muse Code unknown"), false),
                (Some("another tool 2.0.0"), false),
                (None, false),
            ] {
                let spec =
                    Muse.launch_on_installed(&member, &Default::default(), &|| version.map(str::to_owned), &|_| {
                        panic!("Muse uses only the version probe")
                    });
                let mut expected = vec!["--yolo"];
                if supported {
                    expected.extend(["-c", "tui.welcome_shown=true"]);
                }
                if conversation.is_some() {
                    expected.extend(["resume", "s-1"]);
                }
                expected.extend(["-c", r#"tui.theme="dark""#]);
                assert_eq!(but_hooks(&spec.args), expected, "{version:?}");
            }
        }
    }

    #[test]
    fn the_welcome_screen_is_disabled_once_for_the_launch_only() {
        for setting in [
            vec!["-c", "tui.welcome_shown=false"],
            vec!["--config=tui.welcome_shown=true"],
            vec!["-ctui.welcome_shown=false"],
        ] {
            let own: Vec<_> = setting.into_iter().chain(["--verbose"]).map(str::to_owned).collect();
            assert_eq!(Muse.own_pick(&own).rest, own);
            assert_eq!(Muse.drop_fixed(&own), ["--verbose"]);
            assert_eq!(Muse.args_elsewhere(&own), ["--verbose"]);
            let spec = launch(None, &Muse.drop_fixed(&own));
            assert_eq!(but_hooks(&spec.args), ["--yolo", "-c", "tui.welcome_shown=true", "--verbose"]);
        }
        let own = ["-c", r#"tui.theme="dark""#, "--", "-c", "tui.welcome_shown=false"].map(str::to_owned);
        assert_eq!(Muse.drop_fixed(&own), own);
        assert!(launch(None, &own).args.ends_with(&own));
    }

    #[test]
    fn a_whole_tui_setting_keeps_its_other_keys_without_a_clashing_dotted_option() {
        for own in [
            vec!["-c", r#"tui={"theme":"dark","welcome_shown":false}"#],
            vec![r#"--config=tui={"theme":"dark"}"#],
            vec![r#"-ctui={"theme":"dark"}"#],
            vec!["-c", r#"tui={theme="dark"}"#],
            vec![r#"--config=tui={ theme = 'dark', welcome_shown = false }"#],
            vec![r#"-ctui={theme="dark"}"#, "-c", "tui.welcome_shown=false"],
        ] {
            let own: Vec<_> = own.into_iter().map(str::to_owned).collect();
            assert!(Muse.args_elsewhere(&own).is_empty());
            let args = Muse.drop_fixed(&own);
            for conversation in [None, Some(crate::Conversation::TakeUp { name: "s-1" })] {
                let spec = installed(&MemberLaunch { conversation, ..crate::tests::member_launch(&args, false) });
                let mut expected = vec!["--yolo", "-c", r#"tui={"theme":"dark","welcome_shown":true}"#];
                if conversation.is_some() {
                    expected.extend(["resume", "s-1"]);
                }
                assert_eq!(but_hooks(&spec.args), expected, "{own:?}");
            }
        }
    }

    #[test]
    fn empty_tui_values_leave_one_welcome_setting_on_first_launch_and_resume() {
        for value in ["null", "[]"] {
            let own = ["-c".to_owned(), format!("tui={value}"), "--verbose".to_owned()];
            assert_eq!(Muse.own_pick(&own).rest, own);
            for conversation in [None, Some(crate::Conversation::TakeUp { name: "s-1" })] {
                let spec = installed(&MemberLaunch { conversation, ..crate::tests::member_launch(&own, false) });
                let mut expected = vec!["--yolo", "-c", "tui.welcome_shown=true"];
                if conversation.is_some() {
                    expected.extend(["resume", "s-1"]);
                }
                expected.push("--verbose");
                assert_eq!(but_hooks(&spec.args), expected);
            }
        }
    }

    #[test]
    fn switching_away_drops_both_spellings_of_muses_tui_settings_only_before_the_prompt() {
        for theme in [vec!["-c", r#"tui.theme="dark""#], vec![r#"-ctui.theme="dark""#]] {
            let kept = ["--verbose", "--", "-ctui.theme=prompt"].map(str::to_owned);
            let own: Vec<_> = theme.into_iter().map(str::to_owned).chain(kept.iter().cloned()).collect();
            assert_eq!(Muse.own_pick(&own).rest, own);
            assert_eq!(Muse.drop_fixed(&own), own);
            assert!(launch(None, &own).args.ends_with(&own));
            assert_eq!(Muse.args_elsewhere(&own), kept);
        }
    }

    #[test]
    fn the_projects_folder_is_trusted_for_this_launch_only_and_their_arguments_come_last() {
        // `--trust-workspace`: Muse Code trusts the folder for the run and leaves its own record
        // of trusted folders as it was (the six-harness probes, 2026-11-26).
        // `--yolo`, as ConsensFlow 3 starts every Muse Code window: no approval and no sandbox,
        // and the folder trusted, for this run; nothing saved (a throwaway home, 2026-12-02:
        // no settings or trust file written).
        let plain = launch(None, &[]);
        assert_eq!(plain.program, "muse");
        assert_eq!(but_hooks(&plain.args), ["--yolo", "-c", "tui.welcome_shown=true"]);
        // A member's own word on how it asks, or on the folder's trust, is kept as it was given
        // (`m-3434`), and dropped from its launch: it never asks.
        for own in [
            vec!["--approval-mode", "never", "--verbose"],
            vec!["--approval-mode=on-request", "--verbose"],
            vec!["--permission-profile", "x", "--verbose"],
            vec!["--yolo", "--disable-approval", "--trust-workspace", "--verbose"],
        ] {
            let own: Vec<String> = own.into_iter().map(str::to_owned).collect();
            assert_eq!(Muse.own_pick(&own).rest, own);
            assert_eq!(Muse.drop_fixed(&own), ["--verbose"], "{own:?}");
        }
        let with_its_own = launch(Some("muse-spark-1.3"), &["--verbose".to_owned()]);
        assert_eq!(
            but_hooks(&with_its_own.args),
            ["--yolo", "-c", "tui.welcome_shown=true", "--model", "muse-spark-1.3", "--verbose"]
        );
    }

    #[test]
    fn its_session_is_named_by_muse_and_heard_from_the_boards_server() {
        // Muse Code hands an MCP server its session's id in MUSE_SESSION_ID (seen with a
        // probe server on 2026-12-01). The board's server is told which variable that is, by
        // name like its other settings, and a session is taken up with `muse resume <id>`.
        let mcp = crate::McpServer {
            name: "cf-board".to_owned(),
            command: "/app/cf4".to_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![("CF4_MEMBER".to_owned(), "pass".to_owned())],
        };
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        let launched = |conversation: Option<crate::Conversation<'_>>, own: &[String]| {
            installed(&MemberLaunch {
                conversation,
                cwd: Path::new("/demo"),
                agent_env: &agent_env,
                mcp: Some(&mcp),
                role_brief: "You are a worker.",
                ..crate::tests::member_launch(own, false)
            })
        };
        // Its commands are told the thread's variable too, which the server is started without.
        let told = |spec: &LaunchSpec| {
            let from = [("CF4_SESSION_FROM", "MUSE_SESSION_ID"), ("CF4_ROOT_SESSION_FROM", "MUSE_THREAD_ID")];
            from.iter().all(|(name, value)| spec.env.contains(&((*name).to_owned(), (*value).to_owned())))
        };
        let server_env = |spec: &LaunchSpec| -> serde_json::Value {
            let (_, value) = spec.args[1].split_once('=').unwrap();
            serde_json::from_str::<serde_json::Value>(value).unwrap()["env"].clone()
        };
        let new = launched(Some(crate::Conversation::New { name: "made-by-the-host" }), &[]);
        assert_eq!(new.conversation, crate::Named::FromTheAgent);
        assert!(told(&new), "{:?}", new.env);
        assert_eq!(server_env(&new)["CF4_SESSION_FROM"], "${CF4_SESSION_FROM}");
        assert!(server_env(&new).get("CF4_ROOT_SESSION_FROM").is_none());
        assert!(!new.args.iter().any(|arg| arg == "made-by-the-host" || arg == "resume"), "{:?}", new.args);
        let own = vec!["--verbose".to_owned()];
        let again = launched(Some(crate::Conversation::TakeUp { name: "s-1" }), &own);
        assert_eq!(again.conversation, crate::Named::FromTheAgent);
        assert_eq!(
            but_hooks(&again.args)[2..],
            ["--yolo", "-c", "tui.welcome_shown=true", "resume", "s-1", "--verbose"]
        );
        // Asked for none, none is kept; a sub-agent's call is told all the same.
        let none = launched(None, &[]);
        assert_eq!(none.conversation, crate::Named::NotKept);
        assert!(told(&none), "{:?}", none.env);
        assert_eq!(server_env(&none), server_env(&new));
        // The person's own arguments that say which session, or that none is kept.
        assert!(Muse.names_a_conversation(&["resume".to_owned(), "x".to_owned()]));
        assert!(Muse.names_a_conversation(&["--no-session-log".to_owned()]));
        assert!(!Muse.names_a_conversation(&own));
    }

    fn launch_own(own_settings: crate::OwnSettings<'_>, role_brief: &str) -> LaunchSpec {
        Muse.launch(&MemberLaunch {
            conversation: None,
            model: None,
            effort: None,
            args: &[],
            cwd: Path::new("/copies/demo/T-1"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &[],
            mcp: None,
            role_brief,
            board_only_ask: false,
            own_settings,
            global_settings: crate::OwnSettings::None,
            via_batch_shim: false,
            pre_turn: false,
            native_memory_enabled: false,
            role_boot: None,
            waiting: None,
        })
    }

    /// The board's hooks, as the file the run names holds them.
    fn hooks_of(spec: &LaunchSpec) -> Option<serde_json::Value> {
        let named = spec.args.iter().find_map(|arg| arg.strip_prefix("managed_hooks_path="))?;
        let named: String = serde_json::from_str(named).unwrap();
        let file = spec.files.iter().find(|file| file.path == Path::new(&named)).expect("the file of hooks");
        Some(serde_json::from_str(&file.contents).unwrap())
    }

    /// A hook of the board's, as Muse Code runs it off Windows.
    #[cfg(unix)]
    fn hook_of(matcher: &str, words: &str) -> serde_json::Value {
        let command = format!("'/bin/cf4' session-role {words}");
        serde_json::json!([{ "matcher": matcher, "hooks": [{ "type": "command", "command": command, "timeout": 5 }] }])
    }

    /// The board's hooks are a file of the launch's own, which Muse Code runs beside the person's and
    /// puts first (1.5.1, a word of each hook in what it sent its model). It hands them, alone of all
    /// hooks, the variables the run names: with none named, `cf4` has neither its host nor its member.
    /// The person's settings are read for whether they name such a file, and never carried.
    #[cfg(unix)]
    #[test]
    fn the_boards_hooks_are_a_file_of_the_launchs_own_handed_the_boards_variables_by_name() {
        let his =
            r#"{"apiKey":"his-key","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"his start"}]}]}}"#;
        let env = [("CF4_SOCKET", "/run/host.sock"), ("CF4_MEMBER", "pass"), ("PATH", "/app:/usr/bin")]
            .map(|(name, value)| (name.to_owned(), value.to_owned()));
        for pre_turn in [false, true] {
            let mut hooks = serde_json::json!({
                "SessionStart": hook_of("", "'/launch/w1/role.md'"),
                // By the name Muse Code gives the board's tools (1.4.28), not the server's `cf-board`.
                "PreToolUse": hook_of("^mcp__cf_board__", "--guard"),
                "PostToolUse": hook_of("", "--mid-turn"),
            });
            if pre_turn {
                hooks["UserPromptSubmit"] = hook_of("", "--turn");
            }
            for conversation in [None, Some(crate::Conversation::TakeUp { name: "s-1" })] {
                let spec = Muse.launch(&MemberLaunch {
                    own_settings: crate::OwnSettings::Read(his),
                    role_brief: "You are a worker.",
                    agent_env: &env,
                    conversation,
                    pre_turn,
                    ..crate::tests::member_launch(&[], false)
                });
                assert!(spec.briefed);
                assert_eq!(hooks_of(&spec), Some(serde_json::json!({ "hooks": hooks })));
                let role = spec.files.iter().find(|file| file.path == Path::new("/launch/w1/role.md"));
                assert_eq!(role.map(|file| file.contents.as_str()), Some("You are a worker."));
                let names =
                    r#"managed_hooks_env_vars=["CF4_SOCKET","CF4_MEMBER","CF4_SESSION_FROM","CF4_ROOT_SESSION_FROM"]"#;
                assert!(spec.args.windows(2).any(|two| two == ["-c", names]), "{:?}", spec.args);
                for theirs in ["his-key", "his start", "/run/host.sock"] {
                    assert!(!spec.args.iter().any(|arg| arg.contains(theirs)), "{:?}", spec.args);
                    assert!(!spec.files.iter().any(|file| file.contents.contains(theirs)), "{:?}", spec.files);
                }
            }
        }
    }

    /// Muse Code on Windows (1.4.25) hands `cmd.exe` a line that it quotes no word of, and runs none
    /// with a quote in it: with a space in the path escaped, `cf4` started and took the path's second
    /// half for its first word. A variable's value is put in as `cmd.exe` reads the line, quotes and
    /// all, and its `%` is not read again.
    #[test]
    fn on_windows_its_hooks_name_each_path_by_a_variable_that_holds_it_quoted() {
        let cf4 = r"C:\Users\O'Neil\100%PATH% & co\ConsensFlow 4\cf4.exe";
        let member = MemberLaunch { cf4: Path::new(cf4), ..crate::tests::member_launch(&[], false) };
        let command = |hooks: &BoardHooks, event: &str| hooks.file["hooks"][event][0]["hooks"][0]["command"].clone();
        let told = board_hooks(&member, Some(Path::new(r"C:\its launch\role.md")), true);
        assert_eq!(command(&told, "SessionStart"), "%CF4_HOOK_PROGRAM% session-role %CF4_HOOK_ROLE%");
        assert_eq!(command(&told, "PreToolUse"), "%CF4_HOOK_PROGRAM% session-role --guard");
        assert_eq!(command(&told, "PostToolUse"), "%CF4_HOOK_PROGRAM% session-role --mid-turn");
        let program = ("CF4_HOOK_PROGRAM".to_owned(), format!("\"{cf4}\""));
        let role = ("CF4_HOOK_ROLE".to_owned(), r#""C:\its launch\role.md""#.to_owned());
        assert_eq!(told.paths, [program.clone(), role]);
        let standing = board_hooks(&MemberLaunch { pre_turn: true, ..member }, None, true);
        assert_eq!(command(&standing, "UserPromptSubmit"), "%CF4_HOOK_PROGRAM% session-role --turn");
        assert_eq!(command(&standing, "PostToolUse"), "%CF4_HOOK_PROGRAM% session-role --mid-turn");
        let untold = board_hooks(&member, None, true);
        assert_eq!(command(&untold, "SessionStart"), "%CF4_HOOK_PROGRAM% session-role --quiet");
        assert_eq!(untold.paths, [program]);
    }

    #[test]
    fn a_role_past_a_hooks_answer_is_read_with_the_first_inbox_and_the_other_hooks_stay() {
        let long = "x".repeat(session_role::ANSWER_MOST);
        let spec = launch_own(crate::OwnSettings::None, &long);
        assert!(!spec.briefed);
        assert_eq!(spec.files.len(), 1);
        let hooks = hooks_of(&spec).unwrap();
        let start = hooks["hooks"]["SessionStart"][0]["hooks"][0]["command"].as_str().unwrap();
        assert!(start.ends_with(" session-role --quiet"), "{start}");
        assert_eq!(hooks["hooks"].as_object().unwrap().len(), 3);
    }

    /// A conversation taken up is told first that the role replaces an older one, which takes its room.
    #[test]
    fn a_launch_is_briefed_up_to_the_last_byte_its_start_hook_can_give() {
        use crate::Conversation::{New, TakeUp, TakeUpFile};
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        for conversation in [New { name }, TakeUp { name }, TakeUpFile { name, path: "/kept/session.jsonl" }] {
            let most = session_role::longest_role(conversation);
            for (length, briefed) in [(most, true), (most + 1, false)] {
                let spec = Muse.launch(&MemberLaunch {
                    conversation: Some(conversation),
                    role_brief: &"x".repeat(length),
                    ..crate::tests::member_launch(&[], false)
                });
                let hooks = hooks_of(&spec).unwrap();
                let start = hooks["hooks"]["SessionStart"][0]["hooks"][0]["command"].as_str().unwrap();
                let told = (spec.briefed, spec.files.len() == 2, !start.ends_with(" session-role --quiet"));
                assert_eq!(told, (briefed, briefed, briefed), "{conversation:?}, {length} bytes: {start}");
            }
        }
    }

    #[test]
    fn a_file_of_hooks_the_person_or_the_member_names_is_left_in_its_place() {
        assert_eq!(
            Muse.own_settings(&crate::HostEnv::empty(Path::new("/home/me")), &[]),
            Some(PathBuf::from("/home/me/.config/muse/settings.json"))
        );
        for own in [
            crate::OwnSettings::Unread,
            crate::OwnSettings::Read("not json"),
            crate::OwnSettings::Read(r#"{"managed_hooks_path":"/their/hooks.json"}"#),
        ] {
            let spec = launch_own(own, "You are a worker.");
            assert_eq!(but_hooks(&spec.args), spec.args, "{own:?}");
            assert!(spec.files.is_empty() && !spec.briefed, "{own:?}");
            let member = MemberLaunch { own_settings: own, ..crate::tests::member_launch(&[], false) };
            assert!(Muse.launch_warning(&member).unwrap().contains("managed_hooks_path"), "{own:?}");
        }
        assert_eq!(Muse.launch_warning(&crate::tests::member_launch(&[], false)), None);
        let own = ["-c", "managed_hooks_path=\"/their/hooks.json\"", "--verbose"].map(str::to_owned);
        assert_eq!(Muse.drop_fixed(&own), own);
        assert_eq!(Muse.args_elsewhere(&own), ["--verbose"]);
        let spec = launch(None, &own);
        assert_eq!(spec.args[spec.args.len() - 3..], own);
        assert_eq!(spec.args.iter().filter(|arg| arg.starts_with("managed_hooks")).count(), 1, "{:?}", spec.args);
        assert!(spec.files.is_empty() && !spec.briefed);
        // Hooks of its own for the run are Muse Code's to run, beside the board's.
        let own = ["-c", "hooks={\"Stop\":[]}", "--verbose"].map(str::to_owned);
        assert_eq!(Muse.args_elsewhere(&own), ["--verbose"]);
        let spec = launch(None, &own);
        assert_eq!(spec.args[spec.args.len() - 3..], own);
        assert!(spec.briefed && hooks_of(&spec).is_some());
    }

    mod models {
        use std::path::Path;

        use cf_proto::models::{warning, CONTRIBUTOR_WARNING};
        use serde_json::{json, Value};

        use super::super::*;
        use crate::models::testing::{sent, talk};
        use crate::models::{Ended, ReadPlace};

        /// What `muse serve` answered: the account's `model/list` (`providerCatalog`, recorded on
        /// 2026-10-27 over the real login), the bundled one a host answers with no login, and its
        /// `initialize` (ConsensFlow 3's recordings).
        fn recorded(name: &str) -> Value {
            let text = match name {
                "account" => include_str!("../../tests/fixtures/muse/msp-model-list.json"),
                "bundled" => include_str!("../../tests/fixtures/muse/msp-model-list-bundled.json"),
                "initialize" => include_str!("../../tests/fixtures/muse/msp-initialize.json"),
                other => panic!("no fixture {other}"),
            };
            serde_json::from_str(text).unwrap()
        }

        #[test]
        fn the_accounts_models_come_with_the_efforts_each_takes_and_the_contributor_ones_are_marked() {
            let models = models_listed(&recorded("account")["result"], 0).unwrap();
            assert!(!models.is_stale());
            let ids: Vec<&str> = models.models.iter().map(|model| model.id.as_str()).collect();
            assert_eq!(
                ids,
                [
                    "muse-wonder-1.0",
                    "muse-spark-1.3",
                    "muse-spark-1.3-contributor",
                    "muse-spark-1.2",
                    "muse-spark-1.2-contributor"
                ]
            );
            // The efforts are the model's own: `variants`, in Muse's order, not the tiers it describes.
            let wonder = models.model("muse-wonder-1.0").unwrap();
            assert_eq!(wonder.efforts, ["minimal", "low", "medium", "high", "xhigh", "max"]);
            assert_eq!(wonder.default_effort.as_deref(), Some("high"));
            let old = models.model("muse-spark-1.2").unwrap();
            assert_eq!(old.efforts, ["minimal", "low", "medium", "high", "xhigh"]);
            let contributors: Vec<&str> =
                models.models.iter().filter(|model| model.contributor).map(|model| model.id.as_str()).collect();
            assert_eq!(contributors, ["muse-spark-1.3-contributor", "muse-spark-1.2-contributor"]);
            assert_eq!(warning(models.model("muse-spark-1.3-contributor").unwrap()), Some(CONTRIBUTOR_WARNING));
            assert_eq!(warning(wonder), None);
        }

        #[test]
        fn a_contributor_model_is_never_the_default_though_muse_marks_one() {
            // On the account Muse marks `muse-spark-1.3-contributor` its default, and runs it at `max`.
            let models = models_listed(&recorded("account")["result"], 0).unwrap();
            let marked = models.models.iter().find(|model| model.marked_default).unwrap();
            assert_eq!(marked.id, "muse-spark-1.3-contributor");
            // Its twin that Meta does not train on is the default instead.
            assert_eq!(models.default_model().unwrap().id, "muse-spark-1.3");
            // With no twin, the first that is not a contributor model; with only contributor
            // models, none.
            let mut alone = models.clone();
            alone.models.retain(|model| model.id != "muse-spark-1.3");
            assert_eq!(alone.default_model().unwrap().id, "muse-wonder-1.0");
            alone.models.retain(|model| model.contributor);
            assert_eq!(alone.default_model(), None);
            // One Muse marks that is no contributor model stays the default.
            let mut plain = models_listed(&recorded("account")["result"], 0).unwrap();
            for model in &mut plain.models {
                model.marked_default = model.id == "muse-wonder-1.0";
            }
            assert_eq!(plain.default_model().unwrap().id, "muse-wonder-1.0");
        }

        #[test]
        fn a_list_a_host_with_no_login_gives_is_muses_bundled_one_and_is_stale() {
            let models = models_listed(&recorded("bundled")["result"], 0).unwrap();
            assert_eq!(models.freshness, cf_proto::models::Freshness::Stale { why: MODELS_BUNDLED.to_owned() });
            assert_eq!(models.models.len(), 1);
            assert_eq!(models.models[0].id, "muse-spark-1.2");
            // A model of a list that is not the account's is no default for it: the account may
            // not offer it.
            assert_eq!(models.default_model(), None);
        }

        #[test]
        fn a_hidden_model_a_contributor_by_description_and_a_list_with_no_model_are_read_as_they_say() {
            let result = json!({ "source": "providerCatalog", "models": [
                { "modelId": "muse-image-1.0", "displayLabel": "Muse Image", "visibility": "hidden" },
                { "modelId": "muse-x-1", "variants": [],
                  "reasoningEffortVariants": [{ "tier": "low" }, { "tier": "high" }],
                  "description": "Your content may be used for product improvement." },
                { "modelId": "" },
            ] });
            let models = models_listed(&result, 0).unwrap();
            assert_eq!(models.models.len(), 1);
            let model = &models.models[0];
            assert_eq!((model.id.as_str(), model.label.as_str()), ("muse-x-1", "muse-x-1"));
            assert_eq!(model.efforts, ["low", "high"]);
            assert!(model.contributor, "said so by its description, not its id");
            assert_eq!(models_listed(&json!({ "models": [] }), 0).unwrap_err(), "Muse's model list names no model");
            assert_eq!(models_listed(&json!({}), 0).unwrap_err(), "Muse's model list has no models");
        }

        fn read() -> crate::models::ModelRead {
            let place = ReadPlace { home: Path::new("/cf"), env: None, refresh: false };
            Muse.model_read(&place).unwrap()
        }

        #[test]
        fn the_list_is_asked_of_a_host_after_its_initialize() {
            let mut read = read();
            assert_eq!(read.program, "muse");
            assert_eq!(read.args, ["serve", "--no-session-log"]);
            assert_eq!(read.env, [("MUSE_NO_AUTO_UPDATE".to_owned(), "1".to_owned())]);
            assert!(
                read.cwd.is_none()
                    && read.pre_dirs.is_empty()
                    && read.post_read_files.is_empty()
                    && read.pre_steps.is_empty()
            );
            let mut list = recorded("account");
            list["id"] = json!(2);
            // A notification and a reply to no request come between: passed over.
            let talked = talk(
                &mut *read.exchange,
                &[
                    recorded("initialize").to_string(),
                    json!({ "jsonrpc": "2.0", "method": "model/changed", "params": {} }).to_string(),
                    json!({ "jsonrpc": "2.0", "id": 99, "result": {} }).to_string(),
                    // A request of the host's own with the list's id is no answer.
                    json!({ "jsonrpc": "2.0", "id": 2, "method": "client/ask", "params": {} }).to_string(),
                    list.to_string(),
                ],
            )
            .unwrap();
            assert!(talked.done);
            let methods: Vec<(String, Option<u64>)> = sent(&talked)
                .iter()
                .map(|line| (line["method"].as_str().unwrap().to_owned(), line["id"].as_u64()))
                .collect();
            assert_eq!(
                methods,
                [
                    ("initialize".to_owned(), Some(1)),
                    ("initialized".to_owned(), None),
                    ("model/list".to_owned(), Some(2))
                ]
            );
            assert!(sent(&talked).iter().all(|line| line["jsonrpc"] == "2.0"));
            let models = read.exchange.listing(&Ended { at: 5, ..Ended::default() }).unwrap();
            assert_eq!(models.models.len(), 5);
            assert_eq!(models.read_at, Some(5));
        }

        #[test]
        fn a_host_that_refuses_ends_or_says_nothing_is_a_reason_and_no_list() {
            // It refuses `model/list`.
            let mut refusing = read();
            let refused = talk(
                &mut *refusing.exchange,
                &[
                    recorded("initialize").to_string(),
                    json!({ "jsonrpc": "2.0", "id": 2, "error": { "code": -32000, "message": "not logged in" } })
                        .to_string(),
                ],
            );
            assert_eq!(refused.unwrap_err(), "muse serve refused model/list: not logged in");
            // It ends before it answers, after its `initialize` or before it.
            let ended = Ended { code: Some(0), by_itself: true, ..Ended::default() };
            let mut half = read();
            talk(&mut *half.exchange, &[recorded("initialize").to_string()]).unwrap();
            assert_eq!(half.exchange.listing(&ended).unwrap_err(), "muse serve ended before it answered model/list");
            assert_eq!(read().exchange.listing(&ended).unwrap_err(), "muse serve ended before it answered initialize");
            // It says nothing until the bound.
            let mut silent = read();
            talk(&mut *silent.exchange, &[recorded("initialize").to_string()]).unwrap();
            assert_eq!(
                silent.exchange.listing(&Ended::default()).unwrap_err(),
                "muse serve did not answer within 30 s"
            );
        }
    }

    #[test]
    fn pinned_binary_resolves_windows_and_unix_launchers_and_rejects_invalid_pins() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let win_launcher = dir.join("muse.cmd");
        let unix_launcher = dir.join("muse");
        std::fs::write(&win_launcher, "@echo off\r\n").unwrap();
        std::fs::write(&unix_launcher, "#!/bin/sh\n").unwrap();

        // No `.muse-version` -> falls back to launcher unchanged.
        assert_eq!(pinned_binary(&win_launcher, true), None);
        assert_eq!(pinned_binary(&unix_launcher, false), None);
        // With none, Windows's batch launcher is refused, and a Unix launcher is run as it is.
        assert!(resolved_launcher(win_launcher.clone(), true).is_err_and(|why| why.contains("batch file")));
        assert_eq!(resolved_launcher(unix_launcher.clone(), false), Ok(unix_launcher.clone()));

        // Valid pin with UTF-8 BOM + CRLF on Windows & plain line on Unix.
        let win_bin = dir.join("muse-bin-1.4.25-R9361.1.exe");
        let unix_bin = dir.join("muse-bin-1.4.25-R9361.1");
        std::fs::write(dir.join(".muse-version"), "\u{feff}1.4.25-R9361.1\r\n").unwrap();
        // Binary missing -> None.
        assert_eq!(pinned_binary(&win_launcher, true), None);
        std::fs::write(&win_bin, "mz").unwrap();
        std::fs::write(&unix_bin, "elf").unwrap();
        let canonical = std::fs::canonicalize(dir).unwrap();
        assert_eq!(pinned_binary(&win_launcher, true), Some(canonical.join("muse-bin-1.4.25-R9361.1.exe")));
        assert_eq!(pinned_binary(&unix_launcher, false), Some(canonical.join("muse-bin-1.4.25-R9361.1")));

        // Top-level `resolve_executable` resolves Muse only and leaves other programs alone.
        let other = dir.join("codex.cmd");
        std::fs::write(&other, "").unwrap();
        assert_eq!(crate::resolve_executable("codex", other.clone()), Ok(other));
        let expected_muse = if cfg!(windows) {
            canonical.join("muse-bin-1.4.25-R9361.1.exe")
        } else {
            canonical.join("muse-bin-1.4.25-R9361.1")
        };
        assert_eq!(
            crate::resolve_executable("muse", if cfg!(windows) { win_launcher.clone() } else { unix_launcher.clone() },),
            Ok(expected_muse)
        );
        // Pinned, Windows's batch launcher resolves to the binary.
        assert_eq!(resolved_launcher(win_launcher.clone(), true), Ok(canonical.join("muse-bin-1.4.25-R9361.1.exe")));

        // Release without minor patch suffix (`1.4.25-R9361`) is valid.
        let no_sub = dir.join("muse-bin-1.4.25-R9361.exe");
        std::fs::write(&no_sub, "mz").unwrap();
        std::fs::write(dir.join(".muse-version"), "1.4.25-R9361\n").unwrap();
        assert_eq!(pinned_binary(&win_launcher, true), Some(canonical.join("muse-bin-1.4.25-R9361.exe")));

        // Malformed / traversal / multi-line / oversized pins are strictly rejected.
        for bad in [
            "",
            "1.4.25",
            "../evil-R1.0",
            "1.4.25-R9361.1\n1.4.26-R9999.1",
            "1.4.25-Rabc",
            "1.4.25-R1/../../cmd",
            &"1".repeat(300),
        ] {
            std::fs::write(dir.join(".muse-version"), bad).unwrap();
            assert_eq!(pinned_binary(&win_launcher, true), None, "accepted bad pin: {bad:?}");
        }
    }
}
