//! Devin.
//!
//! Devin reports its status itself and hands its own environment to the commands the agent
//! runs. It has no door of its own, so the board's one line is typed, and it reaches the board by
//! the `cf4` command. Its role is told by a hook, in a config of the launch's own ([`config`]).
//! Where there is none, it reads its role with its first inbox. A Chief or Counsel is then started
//! on that read as its initial prompt: Devin 3000.18.2 runs it before anything typed meanwhile,
//! and stays open after it. A session imported from outside the board is not started without that
//! hook: the host refuses a launch of one that is not briefed.
//!
//! Its conversation is kept by its export. Devin names each session itself and hands the name
//! to no command; with `--export <file>` it writes the conversation it is in to that file,
//! under the session's id, at each turn's end, whichever conversation that is (a `/new` typed
//! in its terminal writes the new one there). The board reads the id there and takes the
//! conversation up with `--resume <id>`, and reads what was said there for the history: Devin's
//! own store (`cli/sessions.db`) is never opened. Seen on Devin 3000.16.11, 2026-12-03: the
//! export is written by the time Devin reports the turn ended; a resumed launch exports the
//! earlier turns too, and comes back in the mode it was started with.

pub(crate) mod config;
mod prompts;
mod record;

use std::path::{Path, PathBuf};

use cf_proto::models::{ModelChoice, ModelListing};
use serde_json::Value;

/// Devin 3000.18.2 runs a terminal's hooks for the tool calls of its sub-agents too, one in the
/// background among them, and nothing it hands a hook tells whose a call is: its wire log does.
pub use record::{own_agents_call, WIRE_LOG_IN_ENV};

use crate::pick::Options;
use crate::{
    DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchSpec, MemberLaunch,
    PromptSignal, StatusSource,
};

/// How Devin's models are read, as the person could run it: the account's list, fetched from
/// Devin's server with its login. Signed out, or with no network, it fails in its own words: it
/// keeps no copy. In this process (`--process-model in-process`, taken by every subcommand), so
/// that a refresh never starts Devin's shared background daemon, which would outlive it.
const MODELS_HOW: &str = "devin models --process-model in-process list --format json";

/// The most `devin models list` may print: its list is about 500 KB.
const MODELS_LIMIT: usize = 8 << 20;

/// Devin's efforts, from the lowest: `none` is no thinking.
const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// What may follow the effort in a variant's id: another price or another context.
const SUFFIXES: [&str; 5] = ["fast", "priority", "lightning", "1m", "thinking"];

/// A variant's model and effort: `claude-opus-5-5-fast` and `medium` for
/// `claude-opus-5-5-medium-fast`; the id itself and none where it names no effort.
///
/// Devin's effort is part of each variant's id, before any suffix that changes the price, and
/// is no field of its own. So the id is read from its end, as ConsensFlow 3 reads it: past the
/// suffixes, a word of [`EFFORTS`] is the effort, and the id without it is the model. A suffix
/// Devin adds later reads as no effort, never as a wrong id.
fn split(uid: &str) -> (String, Option<&'static str>) {
    let words: Vec<&str> = uid.split('-').collect();
    let suffixes = words.iter().rev().take_while(|word| SUFFIXES.contains(word)).count();
    let at = words.len() - suffixes;
    let effort = at
        .checked_sub(1)
        .filter(|&before| before > 0)
        .and_then(|before| EFFORTS.into_iter().find(|effort| *effort == words[before]));
    match effort {
        Some(effort) => {
            let mut model = words[..at - 1].to_vec();
            model.extend_from_slice(&words[at..]);
            (model.join("-"), Some(effort))
        }
        None => (uid.to_owned(), None),
    }
}

/// A variant's label with its effort's words taken out: `Claude Opus 5.5 Fast` for
/// `Claude Opus 5.5 Medium Fast`, `GPT-6 Sol` for `GPT-6 Sol No Thinking`.
fn label_without(label: &str, effort: &str) -> String {
    let said = if effort == "none" { "no" } else { effort };
    let words: Vec<&str> = label.split(' ').collect();
    let Some(at) = words.iter().rposition(|word| word.eq_ignore_ascii_case(said)) else {
        return label.to_owned();
    };
    let thinking = words.get(at + 1).is_some_and(|word| word.eq_ignore_ascii_case("thinking"));
    let mut kept = words[..at].to_vec();
    kept.extend_from_slice(&words[at + 1 + usize::from(thinking)..]);
    kept.join(" ")
}

/// What Devin's list says, read at `at`: its models in the order Devin lists them, each with its
/// efforts from the lowest and the exact id of each, which a launch passes: the two are never
/// joined, for the effort may sit before a suffix. The `fusion` families (a model and a
/// sidekick, each with its effort) are left out, as ConsensFlow 3 leaves them. Fails where it
/// lists no model.
fn parse(listed: &Value, at: i64) -> Result<ModelListing, String> {
    let families = listed.get("families").and_then(Value::as_array).ok_or("Devin's model list has no families")?;
    let text = |row: &Value, name: &str| row.get(name).and_then(Value::as_str).map(str::to_owned);
    let fusion = |family: &&Value| {
        ["family_uid", "slug"].iter().any(|name| text(family, name).is_some_and(|uid| uid.starts_with("fusion")))
    };
    let mut models: Vec<ModelChoice> = Vec::new();
    for family in families.iter().filter(|family| !fusion(family)) {
        for variant in family.get("variants").and_then(Value::as_array).into_iter().flatten() {
            let Some(uid) = text(variant, "model_uid").filter(|uid| !uid.is_empty()) else {
                continue;
            };
            let label = text(variant, "label").unwrap_or_else(|| uid.clone());
            let (id, effort) = split(&uid);
            let at = match models.iter().position(|model| model.id == id) {
                Some(at) => at,
                None => {
                    let label = effort.map_or(label.clone(), |effort| label_without(&label, effort));
                    models.push(ModelChoice::new(id, label));
                    models.len() - 1
                }
            };
            if let Some(effort) = effort {
                models[at].launch_ids.insert(effort.to_owned(), uid);
            }
        }
    }
    for model in &mut models {
        model.efforts =
            EFFORTS.into_iter().filter(|effort| model.launch_ids.contains_key(*effort)).map(str::to_owned).collect();
    }
    if models.is_empty() {
        return Err("Devin lists no model".to_owned());
    }
    Ok(ModelListing::read(models, at, MODELS_HOW))
}

/// The models `text`, what `devin models list --format json` printed, lists.
fn models_listed(text: &str, at: i64) -> Result<ModelListing, String> {
    let listed: Value = serde_json::from_str(text).map_err(|error| format!("{MODELS_HOW} said no JSON: {error}"))?;
    parse(&listed, at)
}

const FLAGS: &[Flag] = &[
    Flag {
        flag: "--process-model in-process",
        why: "the agent runs inside this pane and not in Devin's shared background daemon, so \
              closing the pane ends it and the team member's pass reaches its commands",
    },
    Flag {
        flag: "--permission-mode dangerous",
        why: "Devin's own mode that approves every tool, as ConsensFlow 3 starts every team \
              member, so that none waits on a question nobody watches (in its default mode Devin \
              asks before each of the board's own commands). Always: a mode among the team \
              member's own arguments is dropped",
    },
    Flag {
        flag: "--respect-workspace-trust false",
        why: "Devin does not stop to ask whether to trust the project's folder, for this launch; \
              nothing is saved. Always: the team member's own word on it is dropped",
    },
    Flag { flag: "--model <model>", why: "only when the team member names a model" },
    Flag {
        flag: "--export <its launch folder>.devin-conversation.json",
        why: "Devin writes the conversation it is in there, under the session's id, at each turn's \
              end: the board reads the id to come back to it, and what was said for the history, \
              and never opens Devin's own store. Beside the launch folder, which is made fresh at \
              each start. Only where the board keeps the conversation: the team member's own \
              --export is dropped then, as Devin refuses a second, and passed on where not",
    },
    Flag {
        flag: "--config <its launch folder>/devin-config.json",
        why: "a private copy of the person's config, made for this launch and deleted as its \
              terminal ends, with the board's hooks after the person's own: one tells each session \
              the team member's role, one the Chief and Counsel what changed of the team as a turn \
              starts, one the board that a session of theirs was compacted (its next turn then tells \
              the whole team, and to read the role), and one says how many messages wait after a tool call. \
              It disables ask_user_question for everyone except the Chief. \
              Where Browser Use is ConsensFlow's, it switches off Devin's browser_preview, \
              close_browser_preview and browser_tab tools too, and where Computer Use is, its \
              computer tool. The person's own file is never written, and a team member's own --config \
              is the one copied. If that file cannot be read or still holds MCP servers, Devin \
              uses the original config and moves any servers to mcp_config.json. The role is then \
              read with the first inbox. Devin keeps its own browser and computer tools, and \
              ask_user_question stays enabled even for Counsels and task takers",
    },
    Flag {
        flag: "-- <the board's request to read the role>",
        why: "for the Chief and Counsel whose role no hook tells, in a new conversation: Devin's \
              initial prompt, run before anything typed meanwhile. Not where the team member's own \
              arguments hold a prompt: the board then types the request once Devin is idle",
    },
    Flag { flag: "--resume <the id its export named>", why: "when the team member comes back to its conversation" },
    Flag {
        flag: "CHISEL_PURE_ACP_WIRE_LOG=<its launch folder>/devin-wire.jsonl",
        why: "Devin logs what it does there, naming the session it is in from the moment it is in \
              it, and each question it asks in its terminal: where the board keeps the \
              conversation, it reads the name as each turn begins, so that a terminal stopped in \
              the middle of its first turn comes back to it (as ConsensFlow 3 learns it); always, \
              it reads there the question its add_workspace_directory tool asks, and answers it, and \
              the hook that says how many messages wait reads there whether the team member or a \
              sub-agent of it made the tool call",
    },
];

/// A member's own options that a launch with its own of them takes the place of.
const OWN_CONFIG: Options = Options { valued: &["--config"], optional: &[], flags: &[], settings: &[] };
const OWN_EXPORT: Options = Options { valued: &[], optional: &["--export"], flags: &[], settings: &[] };

/// The config a member's own `--config` names, the last where there is more than one.
pub(crate) fn own_config(own_args: &[String]) -> Option<PathBuf> {
    let (theirs, _) = crate::pick::take_out(&Devin.pick_flags(), &OWN_CONFIG, own_args);
    theirs.into_iter().filter_map(|option| option.value).next_back().map(PathBuf::from)
}

pub struct Devin;

impl Harness for Devin {
    /// Its export, beside the terminal's launch folder: one file, whichever conversation it is
    /// of ([`Harness::record_names`] says which).
    fn record_at(
        &self,
        place: &crate::record::RecordPlace<'_>,
        _name: &str,
    ) -> Result<crate::record::RecordAt, String> {
        record::at(place)
    }

    fn record_entries(&self, text: &str) -> Vec<crate::record::Entry> {
        record::entries(text)
    }

    fn record_names(&self, text: &str) -> Result<Option<String>, String> {
        record::exported(text).map(|(name, _)| Some(name))
    }

    fn record_refusal(&self, text: &str) -> Option<crate::record::Refusal> {
        record::refusal(text)
    }
    fn record_turn_error(&self, text: &str) -> Option<crate::record::TurnError> {
        record::turn_error(text)
    }
    /// By its `SessionStart` hook, which Devin 3000.18.2 does not run as it compacts; what a hook it
    /// does run then prints is not given to the model.
    fn tells_role_by_hook(&self) -> bool {
        true
    }

    fn launch_warning(&self, member: &MemberLaunch<'_>) -> Option<String> {
        (!config::can_be_carried(member.own_settings)).then(|| {
            let warning = crate::without_hooks(
                "Devin's config.json could not be copied for it: it cannot be read, or still holds MCP servers. Start \
                 Devin once by itself, which moves them, or correct the file. Then restart this terminal.",
            );
            // An import that cannot start keeps only the reason after the inbox notice.
            if member.board_only_ask {
                format!("Devin's native ask_user_question tool stays enabled until you fix the config and restart. {warning}")
            } else {
                warning
            }
        })
    }
    fn session_log(&self, launch_dir: &Path) -> Option<PathBuf> {
        Some(launch_dir.join(record::WIRE_LOG))
    }

    fn session_in_log(&self, end: &str) -> Option<String> {
        record::last_session(end)
    }

    /// Its `add_workspace_directory` tool's question, which it asks even in its mode that
    /// approves every tool (Devin 3000.17.16), as its wire log shows it open.
    fn pending_auto_answer(&self, log_tail: &str) -> Option<PromptSignal> {
        prompts::pending_auto_answer(log_tail)
    }

    fn supports_auto_answer(&self) -> bool {
        true
    }

    /// By `devin --help` (3000.16.11): the options that say which conversation it is to be in.
    fn conversation_flags(&self) -> crate::pick::ConversationFlags {
        crate::pick::ConversationFlags {
            named: &["-r", "--resume"],
            flags: &["-c", "--continue"],
            ..Default::default()
        }
    }

    fn id(&self) -> &'static str {
        "devin"
    }

    fn meta(&self) -> HarnessMeta {
        HarnessMeta {
            id: "devin",
            display_name: "Devin",
            program: "devin",
            capabilities: HarnessCapabilities {
                can_generate_images: false,
                can_generate_videos: false,
                supports_mcp: false,
            },
            install: InstallPaths {
                home_dirs: &[&[".local", "bin"]],
                windows_local_dir: Some(&["devin", "cli", "bin"]),
                managed_bin_env: None,
            },
            asks_folder_trust: false,
            login_args: &["--process-model", "in-process", "auth", "login"],
        }
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    /// `--model`, whose id carries the effort (`devin --help`).
    fn pick_flags(&self) -> crate::pick::PickFlags {
        crate::pick::PickFlags {
            model: &["--model"],
            // `--respect-workspace-trust [<BOOL>]` and `--export [<PATH>]` take their value only
            // where one follows (`devin --help`).
            fixed: Options {
                valued: &["--permission-mode", "--process-model"],
                optional: &["--respect-workspace-trust"],
                ..Default::default()
            },
            // Theirs is dropped only where the launch has its own: Devin refuses a second.
            merged: Options { valued: OWN_CONFIG.valued, optional: OWN_EXPORT.optional, ..Default::default() },
            ..Default::default()
        }
    }

    /// The config a member's own `--config` names, or `config.json` in Devin's folder.
    fn own_settings(&self, env: &crate::HostEnv<'_>, own_args: &[String]) -> Option<PathBuf> {
        Some(own_config(own_args).unwrap_or_else(|| config::persons(env)))
    }

    fn settings_copy(&self, launch_dir: &Path) -> Option<PathBuf> {
        Some(config::copy_in(launch_dir))
    }

    /// `devin models --process-model in-process list --format json` ([`MODELS_HOW`]): printed
    /// whole, then parsed. Signed out it fails in its own words ("Not logged in. Run `devin auth
    /// login` to authenticate.").
    fn model_read(&self, _place: &crate::models::ReadPlace<'_>) -> Option<crate::models::ModelRead> {
        Some(crate::models::ModelRead {
            program: "devin".to_owned(),
            args: MODELS_HOW.split(' ').skip(1).map(str::to_owned).collect(),
            env: Vec::new(),
            cwd: None,
            pre_dirs: Vec::new(),
            pre_steps: Vec::new(),
            post_read_files: Vec::new(),
            bound_ms: cf_proto::models::LISTING_TIMEOUT_MS,
            how: MODELS_HOW,
            exchange: Box::new(crate::models::Whole::new(MODELS_LIMIT, MODELS_HOW, models_listed)),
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
        let mut args = vec!["--process-model".to_owned(), "in-process".to_owned()];
        // Without asking first, the folder trusted, always: a member's own mode or trust is
        // dropped before the launch (`pick_flags`).
        args.extend(["--permission-mode".to_owned(), "dangerous".to_owned()]);
        args.extend(["--respect-workspace-trust".to_owned(), "false".to_owned()]);
        if let Some(model) = member.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        // Its wire log, in the launch folder, always: the board reads there the questions Devin
        // asks in its terminal, and, where it keeps the conversation, the session's name.
        let mut env = member.agent_env.to_vec();
        env.push((
            record::WIRE_LOG_IN_ENV.to_owned(),
            member.launch_dir.join(record::WIRE_LOG).to_string_lossy().into_owned(),
        ));
        // The conversation: exported beside the launch folder, where the board reads Devin's
        // own name for it; taken up by that name.
        let conversation = match (member.conversation, record::export_beside(member.launch_dir)) {
            (Some(conversation), Some(export)) => {
                if let crate::Conversation::TakeUp { name } | crate::Conversation::TakeUpFile { name, .. } =
                    conversation
                {
                    args.extend(["--resume".to_owned(), name.to_owned()]);
                }
                args.extend(["--export".to_owned(), export.to_string_lossy().into_owned()]);
                crate::Named::FromItsRecord
            }
            _ => crate::Named::NotKept,
        };
        let flags = self.pick_flags();
        let mut own_args = member.args.to_vec();
        if conversation == crate::Named::FromItsRecord {
            own_args = crate::pick::take_out(&flags, &OWN_EXPORT, &own_args).1;
        }
        let tools_off = config::tools_off(caps, member.board_only_ask);
        let (files, briefed) = match config::of_launch(member, cfg!(windows), &tools_off) {
            Some(own) => {
                own_args = crate::pick::take_out(&flags, &OWN_CONFIG, &own_args).1;
                let file = config::copy_in(member.launch_dir);
                args.extend(["--config".to_owned(), file.to_string_lossy().into_owned()]);
                (own.files, own.briefed)
            }
            None => (Vec::new(), false),
        };
        args.extend(own_args);
        // Not briefed: the person's config cannot be carried, or the role's answer is past what a
        // hook may give (16,000 bytes, `session_role::ANSWER_MOST`). A role that grows past that while
        // the terminal runs is not given cut: its hook then gives a short pointer to where the agent
        // reads it (`session_role::answer_to`).
        let own_prompt = member.args.iter().any(|arg| arg == "--")
            || crate::any_option(member.args, &["-p", "--print", "--prompt-file"]);
        if let Some(line) = member.role_boot.filter(|_| !briefed && !own_prompt) {
            args.extend(["--".to_owned(), line.to_owned()]);
        }

        LaunchSpec {
            conversation,
            program: "devin".to_owned(),
            args,
            env,
            briefed,
            files,
            door: DeliveryDoor::TypedLine { enter_after_ms: 300 },
            status: StatusSource { settle_ms: 500, first_turn_within_ms: 0, passive_permission_block: None },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn place(launch_dir: Option<&Path>) -> crate::record::RecordPlace<'_> {
        crate::record::RecordPlace {
            env: crate::HostEnv::empty(Path::new("/made/up/home")),
            cwd: Path::new("/made/up/project"),
            launch_dir,
        }
    }

    /// Devin writes the conversation it is in to the file `--export` names, whichever it is:
    /// its record is that file, beside the terminal's launch folder (which is made fresh at
    /// each start), and is found by the launch, not by the conversation's name.
    #[test]
    fn its_record_is_its_export_beside_the_launch_folder() {
        assert_eq!(
            Devin.record_at(&place(Some(Path::new("/launch/demo/w1"))), "four-fall"),
            Ok(crate::record::RecordAt::File(PathBuf::from("/launch/demo/w1.devin-conversation.json")))
        );
        assert_eq!(
            Devin.record_at(&place(Some(Path::new("/launch/demo/w1.T-7"))), "four-fall"),
            Ok(crate::record::RecordAt::File(PathBuf::from("/launch/demo/w1.T-7.devin-conversation.json")))
        );
        let why = Devin.record_at(&place(None), "four-fall").unwrap_err();
        assert!(why.contains("beside its terminal's launch folder"), "{why}");
    }

    /// What Devin 3000.16.11 exported of a conversation taken up once (the probe of 2026-12-03,
    /// in a scratch folder; Devin's own instructions left out, the home folder masked).
    const EXPORTED: &str = include_str!("../../tests/fixtures/records/devin-export.json");

    #[test]
    fn its_export_tells_what_was_said_its_reasoning_and_its_tool_calls_and_none_of_devins_own_text() {
        use crate::record::{Entry, Who};
        let at = |time: &str| crate::record::iso_ms(time);
        let command = "env | cut -d= -f1 | grep -i -E 'devin|session|chisel|conv|thread|agent' | sort";
        let listed = "```\nAI_AGENT\nCHISEL_SESSION_DB\nCLAUDE_CODE_CHILD_SESSION\nCLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS\n\
                      CLAUDE_CODE_SESSION_ATTENDED\nCLAUDE_CODE_SESSION_ID\nCLAUDE_CODE_SUBAGENT_MODEL\nDEVIN_TRACEPARENT\n```";
        let entry = |who, text: &str, time: &str| Entry { who, text: text.to_owned(), at_ms: at(time) };
        assert_eq!(
            Devin.record_entries(EXPORTED),
            [
                entry(
                    Who::Person,
                    &format!("Run exactly this shell command once: {command}. Then reply with its output exactly, nothing else."),
                    "2026-12-03T13:59:09.500386+00:00"
                ),
                entry(
                    Who::Reasoning,
                    "I need to execute a shell command precisely as given and return only its output.",
                    "2026-12-03T13:59:09.509632334+00:00"
                ),
                entry(
                    Who::Tool,
                    &crate::record::tool_call("exec", Some(&serde_json::json!({ "command": command }))),
                    "2026-12-03T13:59:09.509632334+00:00"
                ),
                entry(
                    Who::Reasoning,
                    "The user wants the output to be exact, with no extraneous information. This means I need to ensure my \
                     response is precisely what they're asking for and nothing more.",
                    "2026-12-03T13:59:12.901880209+00:00"
                ),
                entry(Who::Agent, listed, "2026-12-03T13:59:12.901880209+00:00"),
                entry(Who::Person, "Reply with exactly: SECOND", "2026-12-03T13:59:37.221256+00:00"),
                entry(
                    Who::Reasoning,
                    "The user's request is straightforward: reply with the exact string \"SECOND.\" This seems like a simple, \
                     harmless instruction.",
                    "2026-12-03T13:59:37.226066833+00:00"
                ),
                entry(Who::Agent, "SECOND", "2026-12-03T13:59:37.226066833+00:00"),
            ]
        );
        assert!(at("2026-12-03T13:59:09.500386+00:00").is_some());
    }

    /// The export names the conversation it is of. Read whole or not at all: it is one document,
    /// written again at each turn's end, so its end alone, or it half written, is not read.
    #[test]
    fn its_export_names_its_conversation_and_one_not_read_whole_is_not_read() {
        assert_eq!(Devin.record_names(EXPORTED), Ok(Some("busy-crayfish".to_owned())));
        let half = &EXPORTED[..EXPORTED.len() / 2];
        let back_half = &EXPORTED[EXPORTED.len() / 2..];
        for text in [half, back_half, "", "[]", "{\"steps\": []}"] {
            let why = Devin.record_names(text).unwrap_err();
            assert!(why.contains("Devin's export"), "{why}");
            assert_eq!(Devin.record_entries(text), [], "{text:?}");
        }
    }

    fn launched(conversation: Option<crate::Conversation<'_>>, own: &[String]) -> LaunchSpec {
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        Devin.launch(&MemberLaunch {
            conversation,
            model: None,
            effort: None,
            args: own,
            cwd: Path::new("/work/demo"),
            launch_dir: Path::new("/launch/demo/w1"),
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

    /// A conversation the board keeps: Devin is told where to export it, beside the launch
    /// folder; a new one is named by Devin, and the board reads the name there; one to come
    /// back to is taken up by it with `--resume`. Asked for none, it adds neither. Its wire log
    /// is in the launch folder either way.
    #[test]
    fn a_kept_conversation_is_exported_beside_the_launch_folder_and_taken_up_by_its_id() {
        let export_path = Path::new("/launch/demo").join("w1.devin-conversation.json");
        let export = ["--export".to_owned(), export_path.to_string_lossy().into_owned()];
        let new = launched(Some(crate::Conversation::New { name: "0d6f4f3e-1111-4222-8333-444455556666" }), &[]);
        assert_eq!(new.conversation, crate::Named::FromItsRecord);
        assert!(new.args.windows(2).any(|pair| pair == export), "{:?}", new.args);
        assert!(!new.args.iter().any(|arg| arg == "--resume" || arg.contains("0d6f4f3e")), "{:?}", new.args);
        let again = launched(Some(crate::Conversation::TakeUp { name: "four-fall" }), &["--verbose".to_owned()]);
        assert_eq!(again.conversation, crate::Named::FromItsRecord);
        assert!(again.args.windows(2).any(|pair| pair == export), "{:?}", again.args);
        assert!(again.args.windows(2).any(|pair| pair == ["--resume", "four-fall"]), "{:?}", again.args);
        // The person's own arguments stay last.
        assert_eq!(again.args.last().map(String::as_str), Some("--verbose"));
        let none = launched(None, &[]);
        assert_eq!(none.conversation, crate::Named::NotKept);
        assert!(!none.args.iter().any(|arg| arg == "--export" || arg == "--resume"), "{:?}", none.args);
        // Its wire log, in the launch folder, names the session from the moment it is in it, and
        // shows the questions Devin asks in its terminal: there with no conversation kept too.
        let log_path = Path::new("/launch/demo/w1").join("devin-wire.jsonl");
        let log = ("CHISEL_PURE_ACP_WIRE_LOG".to_owned(), log_path.to_string_lossy().into_owned());
        for spec in [&new, &again, &none] {
            assert!(spec.env.contains(&log), "{:?}", spec.env);
            assert_eq!(spec.env.iter().filter(|(name, _)| name == "CHISEL_PURE_ACP_WIRE_LOG").count(), 1);
        }
    }

    /// Devin's wire log names the session it is in from the moment it is in it, and again with
    /// each of its lines: a `/new` typed in its terminal names the new one at once (Devin
    /// 3000.16.11, 2026-12-03). The last name at its end is the session it is in now. Its lines
    /// are long (one of Devin's own is 160 KB), so the end read may begin inside one.
    #[test]
    fn its_wire_log_names_the_session_it_is_in_last() {
        assert_eq!(
            Devin.session_log(Path::new("/launch/demo/w1")),
            Some(PathBuf::from("/launch/demo/w1/devin-wire.jsonl"))
        );
        let line = |session: &str| format!("{{\"sessionId\":\"{session}\",\"update\":{{\"sessionUpdate\":\"x\"}}}}\n");
        let cut = "ionId\":\"partial\",\"steps\":[]}\n";
        let end = format!("{cut}{}{}{}", line("square-cattle"), line("square-cattle"), line("iron-topaz"));
        assert_eq!(Devin.session_in_log(&end).as_deref(), Some("iron-topaz"));
        let spaced = "{\"sessionId\" : \"four-fall\"}\n";
        assert_eq!(Devin.session_in_log(spaced).as_deref(), Some("four-fall"));
        // A name Devin does not give (empty, a path) is none; the one before it stands.
        for odd in ["", "../x", "a b"] {
            let text = format!("{}{}", line("four-fall"), line(odd));
            assert_eq!(Devin.session_in_log(&text).as_deref(), Some("four-fall"), "{odd:?}");
        }
        assert_eq!(Devin.session_in_log(""), None);
        assert_eq!(Devin.session_in_log(cut), None);
    }

    /// A member's own `--export` would take the board's record away from it, and Devin refuses
    /// a second: it is dropped where the board exports, and passed on where not (`m-3430` L7),
    /// its path only where one follows. Its own `--resume`, `-r`, `--continue` or `-c` says which
    /// conversation Devin is to be in: the board then adds none of its own, and keeps none.
    #[test]
    fn a_members_own_export_is_dropped_where_the_board_exports_and_its_own_resume_names_the_conversation() {
        let own = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<String>>();
        let ours = Path::new("/launch/demo").join("w1.devin-conversation.json").to_string_lossy().into_owned();
        for words in [
            &["--export", "/tmp/mine.json", "--verbose"][..],
            &["--export=/tmp/mine.json", "--verbose"],
            &["--export", "--verbose"],
        ] {
            let own = own(words);
            assert_eq!(Devin.own_pick(&own).rest, own);
            assert_eq!(Devin.drop_fixed(&own), own);
            for conversation in
                [crate::Conversation::New { name: "n" }, crate::Conversation::TakeUp { name: "four-fall" }]
            {
                let kept = launched(Some(conversation), &own);
                let exports: Vec<&String> = kept.args.iter().filter(|arg| arg.starts_with("--export")).collect();
                assert_eq!(exports, ["--export"], "{:?}", kept.args);
                assert!(kept.args.windows(2).any(|pair| pair == ["--export", ours.as_str()]), "{:?}", kept.args);
                assert_eq!(kept.args.last().map(String::as_str), Some("--verbose"));
            }
            let unkept = launched(None, &own);
            assert_eq!(unkept.args[unkept.args.len() - own.len()..], own, "{words:?}");
        }
        for words in
            [&["--resume", "four-fall"][..], &["--resume=four-fall"], &["-r", "four-fall"], &["-c"], &["--continue"]]
        {
            assert!(Devin.names_a_conversation(&own(words)), "{words:?}");
        }
        for words in [&["--verbose"][..], &[], &["--", "--resume"], &["--resumed"]] {
            assert!(!Devin.names_a_conversation(&own(words)), "{words:?}");
        }
    }

    fn launch(model: Option<&str>, own: &[String]) -> LaunchSpec {
        let agent_env = vec![("CF4_MEMBER".to_owned(), "pass".to_owned())];
        Devin.launch(&MemberLaunch {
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
    fn the_agent_runs_in_the_pane_and_the_projects_folder_is_trusted_for_this_launch_only() {
        // `--respect-workspace-trust false`: Devin does not ask to trust the folder, for this
        // launch, and saves nothing (the six-harness probes, 2026-11-26).
        let plain = launch(None, &[]);
        assert_eq!(plain.program, "devin");
        let config = config::copy_in(Path::new("/launch/w1")).to_string_lossy().into_owned();
        assert_eq!(
            plain.args,
            [
                "--process-model",
                "in-process",
                "--permission-mode",
                "dangerous",
                "--respect-workspace-trust",
                "false",
                "--config",
                config.as_str(),
            ]
        );
        // A member's own mode or trust is kept as it was given (`m-3434`), and dropped from its
        // launch: it never asks. The trust's value is its own only where one follows (`m-3430`
        // L6): the mode after it is not taken for it, nor its word left as a stray path.
        for own in [
            vec!["--permission-mode", "smart", "--verbose"],
            vec!["--permission-mode=smart", "--verbose"],
            vec!["--respect-workspace-trust", "true", "--verbose"],
            vec!["--respect-workspace-trust=false", "--verbose"],
            vec!["--respect-workspace-trust", "--verbose"],
            vec!["--respect-workspace-trust", "--permission-mode", "normal", "--verbose"],
            vec!["--process-model", "server", "--verbose"],
        ] {
            let own: Vec<String> = own.into_iter().map(str::to_owned).collect();
            assert_eq!(Devin.own_pick(&own).rest, own);
            assert_eq!(Devin.drop_fixed(&own), ["--verbose"], "{own:?}");
        }
        let with_its_own = launch(Some("swe-2-1"), &["--verbose".to_owned()]);
        assert_eq!(
            with_its_own.args,
            [
                "--process-model",
                "in-process",
                "--permission-mode",
                "dangerous",
                "--respect-workspace-trust",
                "false",
                "--model",
                "swe-2-1",
                "--config",
                config.as_str(),
                "--verbose"
            ]
        );
    }

    /// `m-3465`: every local Devin launch is in bypass mode, fresh or taken up, whatever the
    /// member's own arguments say of its mode or trust, kept with them: one `--permission-mode`,
    /// `dangerous`, one `--respect-workspace-trust`, `false`, and no word of theirs left alone.
    #[test]
    fn every_launch_is_in_bypass_mode_whatever_its_own_arguments_say() {
        let mode_words = |args: &[String], option: &str| -> Vec<String> {
            let mut said = Vec::new();
            for (at, arg) in args.iter().enumerate() {
                if arg == option {
                    said.push(args.get(at + 1).cloned().unwrap_or_default());
                } else if let Some(value) = arg.strip_prefix(option).and_then(|rest| rest.strip_prefix('=')) {
                    said.push(value.to_owned());
                }
            }
            said
        };
        for own in [
            &["--verbose"][..],
            &["--permission-mode", "normal", "--verbose"],
            &["--permission-mode=normal", "--verbose"],
            &["--respect-workspace-trust", "--permission-mode", "normal", "--verbose"],
            &["--respect-workspace-trust=true", "--export", "--permission-mode", "auto", "--verbose"],
        ] {
            let own: Vec<String> = own.iter().map(|word| (*word).to_owned()).collect();
            let kept = Devin.own_pick(&own).rest;
            assert_eq!(kept, own);
            for conversation in [
                None,
                Some(crate::Conversation::New { name: "n" }),
                Some(crate::Conversation::TakeUp { name: "four-fall" }),
            ] {
                let spec = launched(conversation, &Devin.drop_fixed(&kept));
                assert_eq!(mode_words(&spec.args, "--permission-mode"), ["dangerous"], "{own:?}: {:?}", spec.args);
                assert_eq!(mode_words(&spec.args, "--respect-workspace-trust"), ["false"], "{:?}", spec.args);
                assert!(!spec.args.iter().any(|arg| arg == "normal" || arg == "auto"), "{:?}", spec.args);
                assert_eq!(spec.args.last().map(String::as_str), Some("--verbose"));
            }
        }
    }

    fn launch_own(own_settings: crate::OwnSettings<'_>, own: &[String]) -> LaunchSpec {
        Devin.launch(&MemberLaunch {
            conversation: None,
            model: None,
            effort: None,
            args: own,
            cwd: Path::new("/copies/demo/T-1"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &[],
            mcp: None,
            role_brief: "You are a worker.",
            board_only_ask: true,
            own_settings,
            global_settings: crate::OwnSettings::None,
            via_batch_shim: false,
            pre_turn: false,
            native_memory_enabled: false,
            role_boot: None,
            waiting: None,
        })
    }

    /// The launch's copy may hold what the person signs in with: in its file alone, never on the
    /// command line or in the environment. A member's own `--config` is the one copied.
    #[test]
    fn it_runs_on_a_private_copy_of_the_persons_config_that_tells_the_role() {
        let env = crate::HostEnv::empty(Path::new("/home/me")).with_windows(false);
        let own: Vec<String> = ["--config", "/x.json", "--verbose"].map(str::to_owned).to_vec();
        assert_eq!(Devin.own_settings(&env, &[]), Some(PathBuf::from("/home/me/.config/devin/config.json")));
        assert_eq!(Devin.own_settings(&env, &own), Some(PathBuf::from("/x.json")));
        assert_eq!(Devin.own_pick(&own).rest, own);

        let copy = Devin.settings_copy(Path::new("/launch/w1")).unwrap();
        let theirs = crate::OwnSettings::Read(r#"{"api_key":"sk-secret"}"#);
        let spec = launch_own(theirs, &own);
        assert!(spec.briefed);
        let ours = ["--config".to_owned(), copy.to_string_lossy().into_owned()];
        assert!(spec.args.windows(2).any(|pair| pair == ours), "{:?}", spec.args);
        assert_eq!(spec.args.iter().filter(|arg| *arg == "--config").count(), 1);
        assert!(spec.files.iter().any(|file| file.path == copy && file.contents.contains("sk-secret")));
        assert!(!format!("{:?} {:?}", spec.args, spec.env).contains("sk-secret"));

        // Not read as a config: nothing is copied, and theirs is passed on as it was given.
        let spec = launch_own(crate::OwnSettings::Read("not json"), &own);
        assert!(!spec.briefed && spec.files.is_empty());
        assert_eq!(spec.args[spec.args.len() - own.len()..], own);
    }

    /// The host starts no imported session on a launch that is not briefed, and tells the person the
    /// harness's own reason where there is one.
    #[test]
    fn a_session_taken_up_says_when_no_hook_can_tell_its_role_and_is_given_no_prompt_unasked() {
        use crate::OwnSettings::{Read, Unread};
        let (short, long) = ("You are the Chief.", "x".repeat(crate::session_role::ANSWER_MOST));
        for (own_settings, role_brief, briefed, warned) in [
            (Read("{}"), short, true, false),
            (Read(r#"{"mcpServers":{"mine":{}}}"#), short, false, true),
            (Read("not json"), short, false, true),
            (Unread, short, false, true),
            (Read("{}"), &*long, false, false),
        ] {
            let member = crate::MemberLaunch {
                conversation: Some(crate::Conversation::TakeUp { name: "quiet-heron" }),
                own_settings,
                role_brief,
                ..crate::tests::member_launch(&[], false)
            };
            let spec = Devin.launch(&member);
            assert_eq!((spec.briefed, Devin.launch_warning(&member).is_some()), (briefed, warned), "{own_settings:?}");
            assert!(spec.args.windows(2).any(|pair| pair == ["--resume", "quiet-heron"]));
            assert!(!spec.args.iter().any(|arg| arg == "--"), "{:?}", spec.args);
        }
    }

    #[test]
    fn board_only_ask_warns_when_devin_cannot_disable_native_questions() {
        use crate::OwnSettings::{Read, Unread};

        for board_only_ask in [false, true] {
            let mut member = crate::tests::member_launch(&[], board_only_ask);
            assert_eq!(Devin.launch_warning(&member), None);
            for settings in [Unread, Read("not json"), Read(r#"{"mcpServers":{"mine":{}}}"#)] {
                member.own_settings = settings;
                let warning = Devin.launch_warning(&member).unwrap();
                assert_eq!(warning.contains("ask_user_question"), board_only_ask, "{warning}");
            }
        }
    }

    #[test]
    fn board_only_ask_and_managed_tools_merge_with_devins_disabled_tools_once() {
        use cf_proto::HarnessEffectiveIntegration::{ConsensFlow, Native};
        use serde_json::json;

        let pages = ["browser_preview", "close_browser_preview", "browser_tab"];
        let theirs = r#"{"disabled_tools":["webfetch","ask_user_question"]}"#;
        for (browser_effective, computer_effective, board_only_ask, settings, off) in [
            (Native, Native, false, "{}", Value::Null),
            (Native, Native, true, "{}", json!(["ask_user_question"])),
            (ConsensFlow, Native, false, "{}", json!(pages)),
            (Native, ConsensFlow, false, "{}", json!(["computer"])),
            (ConsensFlow, ConsensFlow, false, "{}", json!([pages[0], pages[1], pages[2], "computer"])),
            (
                ConsensFlow,
                ConsensFlow,
                true,
                theirs,
                json!(["webfetch", "ask_user_question", pages[0], pages[1], pages[2], "computer"]),
            ),
        ] {
            let caps =
                crate::capabilities::LaunchCapabilities { browser_effective, computer_effective, ..Default::default() };
            let mut member = crate::tests::member_launch(&[], board_only_ask);
            member.own_settings = crate::OwnSettings::Read(settings);
            let spec = Devin.launch_with_capabilities(&member, &caps);
            let config: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
            assert_eq!(config["disabled_tools"], off);
        }
    }

    /// When a test's list is read.
    const AT: i64 = 1_793_000_000_000;

    /// What Devin 3000.11.228 listed on 2026-10-28 for a Pro login, six families of 45 kept, and
    /// what it said signed out (ConsensFlow 3's recordings).
    const RECORDED: &str = include_str!("../../tests/fixtures/models/devin-models-list.json");
    const SIGNED_OUT: &str = include_str!("../../tests/fixtures/models/devin-models-list-signed-out.json");

    fn recorded() -> ModelListing {
        parse(&serde_json::from_str(RECORDED).unwrap(), AT).unwrap()
    }

    #[test]
    fn a_variants_effort_is_read_past_the_suffixes_from_its_end() {
        assert_eq!(split("swe-2-high"), ("swe-2".to_owned(), Some("high")));
        assert_eq!(split("claude-opus-5-5-medium-fast"), ("claude-opus-5-5-fast".to_owned(), Some("medium")));
        assert_eq!(split("gpt-6-sol-none-priority"), ("gpt-6-sol-priority".to_owned(), Some("none")));
        assert_eq!(split("adaptive"), ("adaptive".to_owned(), None));
        assert_eq!(split("max"), ("max".to_owned(), None), "an effort alone is no model");
        assert_eq!(
            split("swe-2-high-turbo"),
            ("swe-2-high-turbo".to_owned(), None),
            "a suffix it does not know reads as no effort, never a wrong id"
        );
    }

    #[test]
    fn each_model_keeps_the_exact_id_of_each_effort_its_efforts_from_the_lowest() {
        let models = recorded();
        let fast = models.model("claude-opus-5-5-fast").unwrap();
        assert_eq!(fast.efforts, ["low", "medium", "high", "xhigh", "max"]);
        assert_eq!(fast.launch_model(Some("medium")), "claude-opus-5-5-medium-fast");
        assert_eq!(fast.label, "Claude Opus 5.5 Fast");
        let sol = models.model("gpt-6-sol").unwrap();
        assert_eq!(sol.efforts, ["none", "low", "medium", "high", "xhigh", "max"]);
        assert_eq!(sol.label, "GPT-6 Sol");
        assert_eq!(sol.launch_model(Some("none")), "gpt-6-sol-none");
        let swe = models.model("swe-2").unwrap();
        assert_eq!(swe.efforts, ["medium", "high", "max"]);
        assert_eq!(swe.label, "SWE-2");
        assert_eq!(models.model("gpt-6-sol-priority").unwrap().label, "GPT-6 Sol Fast");
    }

    #[test]
    fn a_model_with_no_effort_is_its_variant_and_fusion_is_left_out() {
        let models = recorded();
        let adaptive = models.model("adaptive").unwrap();
        assert!(adaptive.efforts.is_empty());
        assert_eq!(adaptive.launch_model(Some("high")), "adaptive");
        assert!(models.models.iter().all(|model| !model.id.starts_with("fusion")));
        let ids: Vec<&str> = models.models.iter().map(|model| &*model.id).collect();
        assert_eq!(
            ids,
            [
                "adaptive",
                "swe-2",
                "swe-2-lightning",
                "claude-opus-5-5",
                "claude-opus-5-5-fast",
                "gpt-6-sol",
                "gpt-6-sol-priority",
                "kimi-k3"
            ]
        );
        assert!(!models.is_stale());
        assert_eq!(models.default_model().map(|model| &*model.id), Some("adaptive"));
    }

    /// What the read made of a `devin` that printed `printed` and ended as `ended` says.
    fn read_of(printed: &str, ended: crate::models::Ended) -> Result<ModelListing, String> {
        let place = crate::models::ReadPlace { home: Path::new("/cf"), env: None, refresh: false };
        let mut read = Devin.model_read(&place).unwrap();
        for line in printed.lines() {
            assert_eq!(read.exchange.line(line, 0)?, crate::models::Step::Read, "it reads until Devin ends");
        }
        read.exchange.listing(&ended)
    }

    #[test]
    fn a_read_runs_the_list_and_a_signed_out_devins_words_are_the_reason() {
        let place = crate::models::ReadPlace { home: Path::new("/cf"), env: None, refresh: true };
        let mut read = Devin.model_read(&place).unwrap();
        // In this process: a refresh never starts Devin's shared background daemon.
        assert_eq!(
            (read.program.as_str(), read.args.join(" ").as_str()),
            ("devin", "models --process-model in-process list --format json")
        );
        assert_eq!(read.how, MODELS_HOW);
        assert!(read.exchange.start().is_empty() && read.pre_steps.is_empty() && read.env.is_empty());

        let ended =
            |code: i32| crate::models::Ended { at: AT, code: Some(code), by_itself: true, ..Default::default() };
        assert_eq!(read_of(RECORDED, ended(0)).unwrap(), recorded());
        let said: Value = serde_json::from_str(SIGNED_OUT).unwrap();
        let signed_out = crate::models::Ended { stderr: said["stderr"].as_str().unwrap().to_owned(), ..ended(1) };
        assert_eq!(
            read_of("", signed_out).unwrap_err(),
            "devin models --process-model in-process list --format json: Not logged in. Run `devin auth login` to authenticate."
        );
        assert!(read_of("{", ended(0)).unwrap_err().starts_with(&format!("{MODELS_HOW} said no JSON: ")));
        assert_eq!(
            read_of(&serde_json::json!({ "families": [] }).to_string(), ended(0)).unwrap_err(),
            "Devin lists no model"
        );
        // Given up on at the bound, half a list is no list.
        let half = &RECORDED[..RECORDED.len() / 2];
        let given_up = crate::models::Ended { at: AT, ..Default::default() };
        assert_eq!(read_of(half, given_up).unwrap_err(), format!("{MODELS_HOW} did not answer within 30 s"));
    }
}
