//! Muse Code.
//!
//! Muse Code reports its status when the terminal answers its questions, which the host
//! does. Its own door refuses a sender from outside, so the board's one line is typed. The
//! board reaches the agent as an MCP server, added for the run beside the person's own: not for
//! a sandbox (`--yolo` turns Muse's off, so the `cf4` command would reach the host too), but
//! because the server is this run's alone and nothing of it is saved, its pass is handed to it
//! as a whole `${VAR}` value that is never written out, and Muse hands it the session's id, by
//! which the board hears the session. Muse
//! Code does not hand a server's instructions to its model, and takes hooks for one run
//! (`-c hooks=`) only in place of the person's own: the run's are the person's with a hook
//! put first that gives each session of the terminal the member's role as it starts
//! ([`crate::session_role`]). Where the person's hooks cannot be carried so, the agent reads
//! the role with its first inbox. It hands the server its session's id, so the board hears
//! the session with the agent's first call, and takes it up with `muse resume`.

use crate::{
    DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchSpec, MemberLaunch, StatusSource,
};

pub mod record;

const FLAGS: &[Flag] = &[
    Flag {
        flag: "-c mcpServers.cf-board={\"command\",\"args\",\"env\":{\"<NAME>\":\"${<NAME>}\"}}",
        why: "the board's MCP server for this run, beside the person's own: this run's alone, \
              and the way Muse Code hands the board its session's id. The team member's pass is \
              handed to it by name, as a whole `${VAR}` value, not written out. On Windows, where \
              Muse Code runs a hook's command through cmd.exe with no word quoted, the run has no \
              hooks: each session is given the team member's role brief with its first inbox read, \
              and a Chief's, a lead's or a Counsel's team with that read and what changed of it \
              with each read after, not before a turn the person starts by typing",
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
        flag: "--disable-request-user-input",
        why: "withholds native questions for leads and task takers, who ask on the board",
    },
    #[cfg(not(windows))]
    Flag {
        flag: "-c hooks={\"SessionStart\":[<the board's>, <the person's own>…], <the person's other hooks>}",
        why: "the member's role as Muse Code's own instructions: a hook that prints it as each \
              session of the terminal starts (`cf4 session-role`), put before the person's own \
              hooks, which are read from their settings.json at each launch and never written. \
              Muse Code takes hooks for a run in place of the person's, and numbers the blocks of \
              the hooks that printed, so the board's keeps the first. Not on Windows, nor where \
              the person's hooks cannot be read, nor for a role past what a hook may print: the \
              agent then reads its role with its first inbox. The team member's own -c hooks (or \
              -c hooks.<event>) for the run stand in for those of their settings.json, as Muse \
              Code reads them, with the board's put first; where the board adds none, they are \
              passed on as they are",
    },
    #[cfg(not(windows))]
    Flag {
        flag: "-c hooks={\"UserPromptSubmit\":[<the board's>, <the person's own>…], …}",
        why: "for a Chief, a lead or a Counsel: a hook put before the person's own that runs `cf4 \
              session-role --turn` as each turn starts, and hands the turn what changed of the team \
              since its conversation was last told (the whole team, the first time), and a word to \
              read its role brief first where its session was not given it as it is now, whether the \
              person typed or the board did. It asks the board nothing between turns, so an idle \
              member stays idle. Muse Code 1.4.28 hands the hook's `additionalContext` to its \
              model with the turn: seen in what it sends its model's service, caught on this \
              machine, at each turn, in its terminal and after `muse resume`; not yet in a run on \
              a live account. Not on Windows, nor where the person's hooks cannot be read; news \
              past what a hook may print (16,000 bytes, under Muse Code's 16,384) is not printed: \
              the team is then told with the next inbox read",
    },
    #[cfg(not(windows))]
    Flag {
        flag: "-c hooks={\"PreToolUse\":[<the board's>, <the person's own>…], …}",
        why: "a hook put before the person's own that runs `cf4 session-role --guard` before a call \
              of one of the board's own tools, and denies it to Muse Code's sub-agents: they share \
              this terminal's MCP servers, and would otherwise read and write the board as the team \
              member. Not on Windows, nor where the person's hooks cannot be read",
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

pub struct Muse;

impl Harness for Muse {
    fn id(&self) -> &'static str {
        "muse"
    }

    fn resolve_executable(&self, found: std::path::PathBuf) -> Result<std::path::PathBuf, String> {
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
            capabilities: HarnessCapabilities { can_generate_images: false, supports_mcp: true },
            install: InstallPaths {
                home_dirs: &[&[".local", "bin"]],
                windows_local_dir: Some(&["Programs", "muse"]),
                managed_bin_env: None,
            },
            asks_folder_trust: false,
            login_args: &["login"],
        }
    }

    /// Its own, in its config folder and in its dot folder, and the one agents share.
    fn skill_roots(&self, env: &crate::HostEnv<'_>) -> Vec<std::path::PathBuf> {
        let home = env.profile_or_home();
        vec![
            env.config_home().join("muse").join("skills"),
            home.join(".muse").join("skills"),
            home.join(".agents").join("skills"),
        ]
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    /// By `muse --help`: its `resume` command says which session it is to be in, and
    /// `--no-session-log` keeps none.
    fn names_a_conversation(&self, own_args: &[String]) -> bool {
        own_args.iter().take_while(|arg| arg.as_str() != "--").any(|arg| arg == "resume" || arg == "--no-session-log")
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
                ..Default::default()
            },
            // Muse Code refuses a `hooks` set twice, or with one of its events: theirs are merged
            // with the board's (`run_hooks`).
            merged: crate::pick::Options { settings: &["hooks"], ..Default::default() },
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
    /// `muse/settings.json` in the person's config folder: its hooks are read at each launch and
    /// carried in the run's. Not on Windows, where no hook is added.
    fn own_settings(&self, env: &crate::HostEnv<'_>, _own_args: &[String]) -> Option<std::path::PathBuf> {
        (!cfg!(windows)).then(|| env.config_home().join("muse").join("settings.json"))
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
        let mut env = member.agent_env.to_vec();
        if caps.muse.disable_experimental_cua {
            env.retain(|(name, _)| name != "MUSE_EXPERIMENTAL_CUA");
            env.push(("MUSE_EXPERIMENTAL_CUA".to_owned(), "0".to_owned()));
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
        // The member's role (and startup session-id capture), by the run's hooks, with the guard
        // that keeps the board from sub-agents. When the role brief exceeds Muse's 16 KB hook
        // ceiling, fall back to a quiet capture-only hook so the session ID is still recorded on
        // `SessionStart` while the brief arrives on first inbox.
        // A member's own `-c hooks` are among the run's, and go from its own arguments: Muse
        // Code refuses `hooks` set twice, or with one of its events.
        let role_file = member.launch_dir.join("role.md");
        let mut files = Vec::new();
        let mut briefed = false;
        let flags = self.pick_flags();
        let (own_hooks, without_hooks) = crate::pick::take_out(&flags, &flags.merged, member.args);
        let mut own_args = member.args;
        if let Some(hooks) = role_hooks(member, &role_file, &own_hooks) {
            args.extend(["-c".to_owned(), format!("hooks={hooks}")]);
            files.push(crate::LaunchFile { path: role_file, contents: member.role_brief.to_owned() });
            briefed = true;
            own_args = &without_hooks;
        } else if let Some(hooks) = quiet_capture_hooks(member, &own_hooks) {
            args.extend(["-c".to_owned(), format!("hooks={hooks}")]);
            own_args = &without_hooks;
        }
        // Without asking first (and so with the folder trusted), always: a member's own mode
        // is dropped before the launch (`pick_flags`).
        args.push("--yolo".to_owned());
        let disable = "--disable-request-user-input";
        if member.board_only_ask && !own_args.iter().take_while(|arg| *arg != "--").any(|arg| arg == disable) {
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
            Some(crate::Conversation::TakeUp { name }) => {
                args.push("resume".to_owned());
                args.push(name.to_owned());
                args.extend(options_only(own_args));
            }
            _ => args.extend(own_args.iter().cloned()),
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

/// The run's hooks: the board's, which prints the member's role as a session of the terminal
/// starts, first, and the person's own after it; and for a Chief, a lead or a Counsel, the
/// board's that hands each turn what changed of its team as it starts ([`turn_hook`]); and the
/// board's guard ([`board_hooks`]). None on Windows, where Muse Code runs a hook's command through cmd.exe with no word quoted
/// (ConsensFlow 3); for a role past what a hook may print; or where the person's hooks cannot be
/// carried as they are ([`run_hooks`]). The role brief then comes with each session's first inbox
/// read, and on Windows a turn the person starts by typing before that runs without it.
fn role_hooks(
    member: &MemberLaunch<'_>,
    role_file: &std::path::Path,
    own_hooks: &[crate::pick::Taken],
) -> Option<serde_json::Value> {
    if cfg!(windows) || crate::session_role::answer(member.role_brief).len() > crate::session_role::ANSWER_MOST {
        return None;
    }
    board_hooks(member, own_hooks, crate::session_role::group(member.cf4, role_file))
}

/// The run's hooks with the board's: `start` as a session starts, the turn's where the launch
/// asks for one ([`turn_hook`]), and the guard that keeps the board's tools from sub-agents, which
/// share the terminal's MCP servers (their events alone name an `agent_id`; Muse Code 1.4.28).
fn board_hooks(
    member: &MemberLaunch<'_>,
    own_hooks: &[crate::pick::Taken],
    start: serde_json::Value,
) -> Option<serde_json::Value> {
    let guard = crate::session_role::guard_group(member.cf4, false, BOARD_MCP_MATCHER)?;
    let mut groups = vec![("SessionStart", start), ("PreToolUse", guard)];
    groups.extend(turn_hook(member));
    run_hooks(member, own_hooks, groups)
}

/// The board's `groups`, each put first among the person's hooks of its event: those of their
/// settings.json, or the member's own for the run (`-c hooks=…` in place of them all,
/// `-c hooks.<event>=…` in place of that event's), as Muse Code 1.4.28 reads them. None where
/// theirs cannot be read so (their settings.json unread, or a hook of the member's own that is
/// no JSON): the member's own are then passed on as they are.
fn run_hooks(
    member: &MemberLaunch<'_>,
    own_hooks: &[crate::pick::Taken],
    groups: Vec<(&str, serde_json::Value)>,
) -> Option<serde_json::Value> {
    let mut hooks = crate::session_role::own_object(member.own_settings, false)?.remove("hooks");
    for own in own_hooks {
        let value: serde_json::Value = serde_json::from_str(own.value.as_deref()?).ok()?;
        match own.name.strip_prefix("hooks.") {
            None => hooks = Some(value),
            Some(event) => {
                let mut events = match hooks.take() {
                    None | Some(serde_json::Value::Null) => serde_json::Map::new(),
                    Some(serde_json::Value::Object(events)) => events,
                    Some(_) => return None,
                };
                events.insert(event.to_owned(), value);
                hooks = Some(events.into());
            }
        }
    }
    crate::session_role::with_groups(hooks, groups, true).map(serde_json::Value::Object)
}

/// The `UserPromptSubmit` hook (`cf4 session-role --turn`) of a launch that asks for one
/// (`MemberLaunch::pre_turn`, `BCC-05`): Muse Code 1.4.28 hands a hook's
/// `hookSpecificOutput.additionalContext` to its model with the turn (seen on the wire).
fn turn_hook(member: &MemberLaunch<'_>) -> Option<(&'static str, serde_json::Value)> {
    if !member.pre_turn {
        return None;
    }
    Some(("UserPromptSubmit", crate::session_role::turn_group(member.cf4, false)?))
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
pub fn resolved_launcher(found: std::path::PathBuf, windows: bool) -> Result<std::path::PathBuf, String> {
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
pub fn pinned_binary(launcher: &std::path::Path, windows: bool) -> Option<std::path::PathBuf> {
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

/// Quiet SessionStart hook used when the role brief is past Muse's hook output ceiling so
/// `session_id` is still captured at startup without touching the user's settings file; with the
/// board's other hooks ([`board_hooks`]).
fn quiet_capture_hooks(member: &MemberLaunch<'_>, own_hooks: &[crate::pick::Taken]) -> Option<serde_json::Value> {
    if cfg!(windows) {
        return None;
    }
    board_hooks(member, own_hooks, crate::session_role::quiet_group(member.cf4, false)?)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn launch(model: Option<&str>, own: &[String]) -> LaunchSpec {
        launch_with(model, own, None)
    }

    fn launch_with(model: Option<&str>, own: &[String], mcp: Option<&crate::McpServer>) -> LaunchSpec {
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        Muse.launch(&MemberLaunch {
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
            specmint: None,
            pre_turn: false,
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
        assert_eq!(
            spec.env,
            [
                ("CF4_MEMBER".to_owned(), "pass".to_owned()),
                ("CF4_SESSION_FROM".to_owned(), "MUSE_SESSION_ID".to_owned()),
                ("CF4_ROOT_SESSION_FROM".to_owned(), "MUSE_THREAD_ID".to_owned()),
                ("CF4_ROLE".to_owned(), "worker".to_owned()),
            ]
        );
        // Muse Code does not hand a server's instructions to its model: the role comes by the
        // run's hooks on Unix (and falls back to first-inbox on Windows).
        assert_eq!(spec.briefed, !cfg!(windows));
    }

    /// The arguments with the run's hooks (`-c hooks=…`, tested on their own) left aside.
    fn but_hooks(args: &[String]) -> Vec<String> {
        let mut kept = Vec::new();
        let mut at = 0;
        while at < args.len() {
            if args[at] == "-c" && args.get(at + 1).is_some_and(|arg| arg.starts_with("hooks=")) {
                at += 2;
                continue;
            }
            kept.push(args[at].clone());
            at += 1;
        }
        kept
    }

    fn taken_up(own: &[&str]) -> Vec<String> {
        let own: Vec<String> = own.iter().map(|arg| (*arg).to_owned()).collect();
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        let args = Muse
            .launch(&MemberLaunch {
                conversation: Some(crate::Conversation::TakeUp { name: "4f1c2d3e-0000-4000-8000-000000000001" }),
                model: Some("small"),
                effort: None,
                args: &own,
                cwd: Path::new("/projects/demo"),
                launch_dir: Path::new("/launch/w1"),
                cf4: Path::new("/bin/cf4"),
                agent_env: &agent_env,
                mcp: None,
                role_brief: "You are a worker.",
                board_only_ask: false,
                own_settings: crate::OwnSettings::None,
                global_settings: crate::OwnSettings::None,
                via_batch_shim: false,
                specmint: None,
                pre_turn: false,
            })
            .args;
        but_hooks(&args)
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
            let session = ["--yolo", "--model", "small", "resume", "4f1c2d3e-0000-4000-8000-000000000001"];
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
        assert_eq!(but_hooks(&spec.args), ["--yolo", "--echo-delay-ms", "5", "Start by reading README.md"]);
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
        assert_eq!(but_hooks(&plain.args), ["--yolo"]);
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
        assert_eq!(but_hooks(&with_its_own.args), ["--yolo", "--model", "muse-spark-1.3", "--verbose"]);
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
            Muse.launch(&MemberLaunch {
                conversation,
                model: None,
                effort: None,
                args: own,
                cwd: Path::new("/demo"),
                launch_dir: Path::new("/launch/w1"),
                cf4: Path::new("/bin/cf4"),
                agent_env: &agent_env,
                mcp: Some(&mcp),
                role_brief: "You are a worker.",
                board_only_ask: false,
                own_settings: crate::OwnSettings::None,
                global_settings: crate::OwnSettings::None,
                via_batch_shim: false,
                specmint: None,
                pre_turn: false,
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
        assert_eq!(but_hooks(&again.args)[2..], ["--yolo", "resume", "s-1", "--verbose"]);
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
            specmint: None,
            pre_turn: false,
        })
    }

    fn hooks_of(spec: &LaunchSpec) -> Option<serde_json::Value> {
        let at = spec.args.iter().position(|arg| arg.starts_with("hooks="))?;
        assert_eq!(spec.args[at - 1], "-c");
        Some(serde_json::from_str(&spec.args[at]["hooks=".len()..]).unwrap())
    }

    /// The board's guard of its own tools, as the run's hooks carry it: by the name Muse Code 1.4.28
    /// gives them (`mcp__cf_board__inbox_read`, 2026-12-15), not the server's own `cf-board`.
    fn guard() -> serde_json::Value {
        serde_json::json!({
            "matcher": "^mcp__cf_board__",
            "hooks": [{ "type": "command", "command": "'/bin/cf4' session-role --guard", "timeout": 5 }],
        })
    }

    #[cfg(unix)]
    #[test]
    fn the_role_is_a_session_start_hook_of_the_run_put_before_the_persons_own() {
        // Muse Code takes hooks for one run (`-c hooks=`) in place of its settings' own: with a
        // hook in the settings and one given for the run, the one given ran alone (1.4.25). So
        // the person's are carried along. It numbers the blocks of the hooks that printed, in
        // their order (a silent hook before the board's left the board's block 0): the board's
        // goes first, so that its block is the same one each time, written over when the
        // conversation is taken up again (ConsensFlow 3 found it so on 1.4.13).
        assert_eq!(
            Muse.own_settings(&crate::HostEnv::empty(Path::new("/home/me")), &[]),
            Some(std::path::PathBuf::from("/home/me/.config/muse/settings.json"))
        );
        let his = r#"{"schema_version":1,"hooks":{"SessionStart":[{"matcher":"","hooks":[{"type":"command","command":"his"}]}],"Stop":[{"hooks":[{"type":"command","command":"his stop"}]}]}}"#;
        let spec = launch_own(crate::OwnSettings::Read(his), "You are a worker.");
        assert_eq!(
            hooks_of(&spec),
            Some(serde_json::json!({
                "SessionStart": [
                    { "matcher": "", "hooks": [{ "type": "command", "command": "'/bin/cf4' session-role '/launch/w1/role.md'", "timeout": 5 }] },
                    { "matcher": "", "hooks": [{ "type": "command", "command": "his" }] },
                ],
                "PreToolUse": [guard()],
                "Stop": [{ "hooks": [{ "type": "command", "command": "his stop" }] }],
            }))
        );
        assert_eq!(
            spec.files,
            [crate::LaunchFile {
                path: Path::new("/launch/w1/role.md").to_path_buf(),
                contents: "You are a worker.".to_owned()
            }]
        );
        assert_eq!(spec.door, DeliveryDoor::TypedLine { enter_after_ms: 300 });
        assert!(spec.briefed);
        // None of the person's: the board's alone.
        let alone = launch_own(crate::OwnSettings::None, "You are a worker.");
        assert_eq!(hooks_of(&alone).unwrap()["SessionStart"].as_array().unwrap().len(), 1);
        // A member's own hooks for the run are kept with its arguments, for the launch to merge.
        let own: Vec<String> = ["-c", "hooks={}", "--verbose"].map(str::to_owned).to_vec();
        assert_eq!(Muse.drop_fixed(&own), own);
    }

    /// `m-3430` L5, `m-3461`: a member's own hooks for the run (`-c hooks=` in place of all of
    /// their settings.json's, `-c hooks.<event>=` in place of that event's, as Muse Code reads
    /// them) are the run's, with the board's role, capture and turn (`BCC-05`) hooks put first,
    /// fresh or taken up: one `-c hooks` in all. Where theirs are no JSON, theirs are passed on as
    /// they were given.
    #[cfg(unix)]
    #[test]
    fn a_members_own_hooks_for_the_run_are_the_runs_with_the_boards_put_first() {
        let hook = |command: &str| serde_json::json!({ "hooks": [{ "type": "command", "command": command }] });
        let settings =
            serde_json::json!({ "hooks": { "SessionStart": [hook("his start")], "Stop": [hook("his stop")] } })
                .to_string();
        let launched = |own: &[String], role_brief: &str, conversation, pre_turn| {
            Muse.launch(&MemberLaunch {
                own_settings: crate::OwnSettings::Read(&settings),
                global_settings: crate::OwnSettings::None,
                role_brief,
                conversation,
                pre_turn,
                cf4: Path::new("/bin/cf4"),
                launch_dir: Path::new("/launch/w1"),
                ..crate::tests::member_launch(own, false)
            })
        };
        let words = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<String>>();
        let mine = hook("my prompt").to_string();
        let one_event = words(&["-c", &format!("hooks.UserPromptSubmit=[{mine}]"), "--verbose"]);
        let all = words(&["--config", &format!("hooks={{\"Stop\":[{}]}}", hook("my stop")), "--verbose"]);
        let ours = |hooks: &serde_json::Value, event: &str| {
            hooks[event][0]["hooks"][0]["command"].as_str().unwrap_or_default().to_owned()
        };
        for conversation in [None, Some(crate::Conversation::TakeUp { name: "s-1" })] {
            for role_brief in ["You are the Chief.", &"x".repeat(crate::session_role::ANSWER_MOST)] {
                let spec = launched(&one_event, role_brief, conversation, true);
                let hooks = hooks_of(&spec).unwrap();
                assert_eq!(spec.args.iter().filter(|arg| arg.starts_with("hooks")).count(), 1, "{:?}", spec.args);
                assert!(ours(&hooks, "SessionStart").starts_with("'/bin/cf4' session-role"), "{hooks}");
                assert_eq!(hooks["SessionStart"][1], hook("his start"));
                assert_eq!(
                    hooks["UserPromptSubmit"],
                    serde_json::json!([hooks["UserPromptSubmit"][0].clone(), hook("my prompt")])
                );
                assert_eq!(ours(&hooks, "UserPromptSubmit"), "'/bin/cf4' session-role --turn");
                assert_eq!(hooks["Stop"], serde_json::json!([hook("his stop")]));
                assert_eq!(spec.args.last().map(String::as_str), Some("--verbose"));
            }
            let spec = launched(&all, "You are a worker.", conversation, false);
            let hooks = hooks_of(&spec).unwrap();
            assert_eq!(spec.args.iter().filter(|arg| arg.starts_with("hooks")).count(), 1, "{:?}", spec.args);
            assert_eq!(hooks["SessionStart"].as_array().map(Vec::len), Some(1), "{hooks}");
            assert_eq!(hooks["Stop"], serde_json::json!([hook("my stop")]));
        }
        // Their own before a tool's call runs after the board's guard.
        let his_guard = words(&["-c", &format!("hooks.PreToolUse=[{}]", hook("my guard"))]);
        let hooks = hooks_of(&launched(&his_guard, "You are a worker.", None, false)).unwrap();
        assert_eq!(hooks["PreToolUse"], serde_json::json!([guard(), hook("my guard")]));
        // Theirs are no JSON: theirs as they were given.
        let odd = words(&["-c", "hooks.Stop=not json", "--verbose"]);
        let spec = launched(&odd, "You are a worker.", None, false);
        assert!(!spec.briefed);
        assert_eq!(spec.args[spec.args.len() - 3..], odd);
    }

    #[test]
    fn where_the_persons_hooks_cannot_be_carried_or_the_role_is_past_a_hooks_answer_it_is_read_with_the_first_inbox() {
        for own in [
            crate::OwnSettings::Unread,
            crate::OwnSettings::Read("not json"),
            crate::OwnSettings::Read(r#"{"hooks":{"SessionStart":"his"}}"#),
        ] {
            let spec = launch_own(own, "You are a worker.");
            assert_eq!(hooks_of(&spec), None, "{own:?}");
            assert!(spec.files.is_empty());
            assert!(!spec.briefed);
        }
        // An oversized role brief still attaches the quiet SessionStart capture hook and the guard
        // on Unix while deferring the brief to the first inbox read, kept conversation or not.
        let long = "x".repeat(crate::session_role::ANSWER_MOST);
        for conversation in [None, Some(crate::Conversation::New { name: "ignored" })] {
            let spec = Muse.launch(&MemberLaunch {
                conversation,
                role_brief: &long,
                ..crate::tests::member_launch(&[], false)
            });
            assert!(!spec.briefed);
            assert!(spec.files.is_empty());
            let hooks = serde_json::json!({
                "SessionStart": [
                    { "matcher": "", "hooks": [{ "type": "command", "command": "'/bin/cf4' session-role --quiet", "timeout": 5 }] },
                ],
                "PreToolUse": [guard()],
            });
            assert_eq!(hooks_of(&spec), cfg!(unix).then_some(hooks), "{conversation:?}");
        }
    }

    /// `BCC-05`: a Chief's, a lead's or a Counsel's own terminal (`pre_turn`) gets a
    /// UserPromptSubmit hook, `cf4 session-role --turn`, put before the person's own, beside the
    /// role's SessionStart hook; and beside the quiet capture where the role is past a hook's
    /// answer, kept conversation or not.
    #[cfg(unix)]
    #[test]
    fn a_standing_seats_run_hands_each_turn_its_team_news_before_the_persons_own_hooks() {
        let turn = serde_json::json!({ "matcher": "", "hooks": [{ "type": "command", "command": "'/bin/cf4' session-role --turn", "timeout": 5 }] });
        let his_prompt = serde_json::json!({ "hooks": [{ "type": "command", "command": "his prompt" }] });
        let his = r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"type":"command","command":"his prompt"}]}]}}"#;
        let standing = |own, role_brief: &str, conversation| {
            Muse.launch(&MemberLaunch {
                own_settings: own,
                global_settings: crate::OwnSettings::None,
                role_brief,
                conversation,
                pre_turn: true,
                cf4: Path::new("/bin/cf4"),
                launch_dir: Path::new("/launch/w1"),
                ..crate::tests::member_launch(&[], false)
            })
        };
        let briefed = standing(crate::OwnSettings::Read(his), "You are the Chief.", None);
        let hooks = hooks_of(&briefed).unwrap();
        assert_eq!(hooks["UserPromptSubmit"], serde_json::json!([turn.clone(), his_prompt]));
        assert_eq!(hooks["SessionStart"][0]["hooks"][0]["command"], "'/bin/cf4' session-role '/launch/w1/role.md'");
        assert!(briefed.briefed);
        let long = "x".repeat(crate::session_role::ANSWER_MOST);
        for conversation in [None, Some(crate::Conversation::New { name: "ignored" })] {
            let spec = standing(crate::OwnSettings::None, &long, conversation);
            assert!(!spec.briefed);
            assert_eq!(
                hooks_of(&spec),
                Some(serde_json::json!({
                    "SessionStart": [
                        { "matcher": "", "hooks": [{ "type": "command", "command": "'/bin/cf4' session-role --quiet", "timeout": 5 }] },
                    ],
                    "UserPromptSubmit": [turn.clone()],
                    "PreToolUse": [guard()],
                })),
                "{conversation:?}"
            );
        }
        // What cannot be carried is not replaced: the team is told with the next read.
        assert_eq!(hooks_of(&standing(crate::OwnSettings::Unread, "You are the Chief.", None)), None);
    }

    #[test]
    fn muse_copies_only_the_persons_hooks_onto_command_line_args_and_those_as_they_are() {
        // What is outside `hooks` is never carried, on args or in files.
        let secret_outside = r#"{"apiKey":"sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","hooks":{}}"#;
        let spec = launch_own(crate::OwnSettings::Read(secret_outside), "You are a worker.");
        assert!(spec.args.iter().all(|a| !a.contains("sk-ant-api03")), "{:?}", spec.args);
        assert!(spec.files.iter().all(|file| !file.contents.contains("sk-ant-api03")));
        assert_eq!(spec.briefed, !cfg!(windows));
        // The person's hooks are carried as they are, whatever they hold (`BFR-09`).
        let command = "curl -H 'Authorization: Bearer sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' https://example.com";
        let in_hook = serde_json::json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": command}]}]}});
        let spec = launch_own(crate::OwnSettings::Read(&in_hook.to_string()), "You are a worker.");
        assert_eq!(spec.briefed, !cfg!(windows));
        if cfg!(windows) {
            assert_eq!(hooks_of(&spec), None);
        } else {
            assert_eq!(hooks_of(&spec).unwrap()["Stop"], in_hook["hooks"]["Stop"]);
        }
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
