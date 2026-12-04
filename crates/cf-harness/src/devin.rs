//! Devin.
//!
//! Devin reports its status itself and hands its own environment to the commands the agent
//! runs. It has no door of its own, so the board's one line is typed. It has no additive flag
//! for per-launch instructions, hooks, or MCP servers (its `--config` replaces the person's
//! whole `config.json`, which may contain user secrets and must never be copied), so Devin
//! reads its role with its first inbox and reaches the board by the `cf4` command.
//!
//! Its conversation is kept by its export. Devin names each session itself and hands the name
//! to no command; with `--export <file>` it writes the conversation it is in to that file,
//! under the session's id, at each turn's end, whichever conversation that is (a `/new` typed
//! in its terminal writes the new one there). The board reads the id there and takes the
//! conversation up with `--resume <id>`, and reads what was said there for the history: Devin's
//! own store (`cli/sessions.db`) is never opened. Seen on Devin 3000.16.11, 2026-12-03: the
//! export is written by the time Devin reports the turn ended; a resumed launch exports the
//! earlier turns too, and comes back in the mode it was started with.

use std::path::{Path, PathBuf};

use cf_proto::models::{ModelChoice, ModelListing};
use serde_json::Value;

use crate::{DeliveryDoor, Flag, Harness, LaunchSpec, MemberLaunch, StatusSource};

/// How Devin's models are read, as the person could run it: the account's list, fetched from
/// Devin's server with its login. Signed out, or with no network, it fails in its own words: it
/// keeps no copy.
const MODELS_HOW: &str = "devin models list --format json";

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

/// Where Devin is told to export the conversation of the terminal whose launch folder is
/// `launch_dir`: beside the folder, which is made fresh at each start, so that what was said
/// is there to read until the next turn writes it again.
fn export_beside(launch_dir: &Path) -> Option<PathBuf> {
    let name = launch_dir.file_name()?.to_string_lossy();
    Some(launch_dir.parent()?.join(format!("{name}{EXPORT_AFTER}")))
}

/// What follows the launch folder's name in its export's.
const EXPORT_AFTER: &str = ".devin-conversation.json";

/// Devin's wire log, in the launch folder: it is read only while the terminal runs.
const WIRE_LOG: &str = "devin-wire.jsonl";

/// The variable Devin writes its wire log to the file of (ConsensFlow 3's way of learning the
/// session; still so on 3000.16.11).
const WIRE_LOG_IN_ENV: &str = "CHISEL_PURE_ACP_WIRE_LOG";

/// The last session `text`, the end of Devin's wire log, names: `"sessionId": "<name>"`, a name
/// Devin gives (letters, digits, `-` and `_`).
fn last_session(text: &str) -> Option<String> {
    const KEY: &str = "\"sessionId\"";
    let mut before = text.len();
    while let Some(at) = text[..before].rfind(KEY) {
        before = at;
        let rest = text[at + KEY.len()..].trim_start();
        let Some(rest) = rest.strip_prefix(':').map(str::trim_start).and_then(|rest| rest.strip_prefix('"')) else {
            continue;
        };
        let Some(end) = rest.find('"') else { continue };
        let name = &rest[..end];
        let plain = name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        if !name.is_empty() && name.len() <= 200 && plain {
            return Some(name.to_owned());
        }
    }
    None
}

/// Devin's export, read whole: what it calls the conversation, and its steps.
fn exported(text: &str) -> Result<(String, Vec<Value>), String> {
    let not_whole =
        |why: &str| format!("Devin's export could not be read whole ({why}): it is written again at each turn's end");
    let mut read: Value = serde_json::from_str(text).map_err(|error| not_whole(&error.to_string()))?;
    let name = read.get("session_id").and_then(Value::as_str).filter(|name| !name.is_empty()).map(str::to_owned);
    match (name, read.get_mut("steps").map(Value::take)) {
        (Some(name), Some(Value::Array(steps))) => Ok((name, steps)),
        _ => Err(not_whole("it names no session, or has no steps")),
    }
}

/// What a step of Devin's export says, in its order: the person's words; or the agent's
/// reasoning, its words, then each tool it called (its name and what was asked of it, never
/// what the tool gave back). Devin's own text (its instructions, its rules, its skills, the
/// session's details: the `system` steps) is left out.
fn step_entries(step: &Value, entries: &mut Vec<crate::record::Entry>) {
    use crate::record::{Entry, Who};
    let at_ms = step.get("timestamp").and_then(Value::as_str).and_then(crate::record::iso_ms);
    let text = |name: &str| step.get(name).and_then(Value::as_str).filter(|text| !text.trim().is_empty());
    let mut add = |who, text: &str| entries.push(Entry { who, text: text.to_owned(), at_ms });
    match step.get("source").and_then(Value::as_str) {
        Some("user") => {
            if let Some(said) = text("message") {
                add(Who::Person, said);
            }
        }
        Some("agent") => {
            if let Some(reasoning) = text("reasoning_content") {
                add(Who::Reasoning, reasoning);
            }
            if let Some(said) = text("message") {
                add(Who::Agent, said);
            }
            for call in step.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
                if let Some(name) = call.get("function_name").and_then(Value::as_str) {
                    add(Who::Tool, &crate::record::tool_call(name, call.get("arguments")));
                }
            }
        }
        _ => {}
    }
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
              --export is dropped",
    },
    Flag { flag: "--resume <the id its export named>", why: "when the team member comes back to its conversation" },
    Flag {
        flag: "CHISEL_PURE_ACP_WIRE_LOG=<its launch folder>/devin-wire.jsonl",
        why: "Devin logs what it does there, naming the session it is in from the moment it is in \
              it: the board reads the name as each turn begins, so that a terminal stopped in the \
              middle of its first turn comes back to it (as ConsensFlow 3 learns it). Only where \
              the board keeps the conversation",
    },
];

pub struct Devin;

impl Harness for Devin {
    /// Its export, beside the terminal's launch folder: one file, whichever conversation it is
    /// of ([`Harness::record_names`] says which).
    fn record_at(
        &self,
        place: &crate::record::RecordPlace<'_>,
        _name: &str,
    ) -> Result<crate::record::RecordAt, String> {
        place.launch_dir.and_then(export_beside).map(crate::record::RecordAt::File).ok_or_else(|| {
            "Devin's record is the export it writes beside its terminal's launch folder, and no launch folder was \
             named"
                .to_owned()
        })
    }

    fn record_entries(&self, text: &str) -> Vec<crate::record::Entry> {
        let mut entries = Vec::new();
        if let Ok((_, steps)) = exported(text) {
            for step in &steps {
                step_entries(step, &mut entries);
            }
        }
        entries
    }

    fn record_names(&self, text: &str) -> Result<Option<String>, String> {
        exported(text).map(|(name, _)| Some(name))
    }

    fn session_log(&self, launch_dir: &Path) -> Option<PathBuf> {
        Some(launch_dir.join(WIRE_LOG))
    }

    fn session_in_log(&self, end: &str) -> Option<String> {
        last_session(end)
    }

    /// By `devin --help` (3000.16.11): the options that say which conversation it is to be in.
    fn names_a_conversation(&self, own_args: &[String]) -> bool {
        crate::any_option(own_args, &["-r", "--resume", "-c", "--continue"])
    }

    fn id(&self) -> &'static str {
        "devin"
    }

    fn flags(&self) -> &'static [Flag] {
        FLAGS
    }

    /// `--model`, whose id carries the effort (`devin --help`).
    fn pick_flags(&self) -> crate::pick::PickFlags {
        crate::pick::PickFlags {
            model: &["--model"],
            fixed: &["--permission-mode", "--respect-workspace-trust", "--export"],
            ..Default::default()
        }
    }
    /// `devin models list --format json`: printed whole, then parsed. Signed out it fails in
    /// its own words ("Not logged in. Run `devin auth login` to authenticate.").
    fn model_read(&self, _place: &crate::models::ReadPlace<'_>) -> Option<crate::models::ModelRead> {
        Some(crate::models::ModelRead {
            program: "devin".to_owned(),
            args: MODELS_HOW.split(' ').skip(1).map(str::to_owned).collect(),
            env: Vec::new(),
            cwd: None,
            make: None,
            also_read: None,
            first: None,
            bound_ms: cf_proto::models::LISTING_TIMEOUT_MS,
            how: MODELS_HOW,
            exchange: Box::new(crate::models::Whole::new(MODELS_LIMIT, MODELS_HOW, models_listed)),
        })
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let mut args = vec!["--process-model".to_owned(), "in-process".to_owned()];
        // Without asking first, the folder trusted, always: a member's own mode or trust is
        // dropped before the launch (`pick_flags`).
        args.extend(["--permission-mode".to_owned(), "dangerous".to_owned()]);
        args.extend(["--respect-workspace-trust".to_owned(), "false".to_owned()]);
        if let Some(model) = member.model {
            args.push("--model".to_owned());
            args.push(model.to_owned());
        }
        // The conversation: exported beside the launch folder, where the board reads Devin's
        // own name for it; taken up by that name.
        let mut env = member.agent_env.to_vec();
        let conversation = match (member.conversation, export_beside(member.launch_dir)) {
            (Some(conversation), Some(export)) => {
                if let crate::Conversation::TakeUp { name } = conversation {
                    args.extend(["--resume".to_owned(), name.to_owned()]);
                }
                args.extend(["--export".to_owned(), export.to_string_lossy().into_owned()]);
                env.push((WIRE_LOG_IN_ENV.to_owned(), member.launch_dir.join(WIRE_LOG).to_string_lossy().into_owned()));
                crate::Named::FromItsRecord
            }
            _ => crate::Named::NotKept,
        };
        args.extend(member.args.iter().cloned());

        LaunchSpec {
            conversation,
            program: "devin".to_owned(),
            args,
            env,
            // Devin has no additive per-launch instruction or hook flag (its `--config` replaces
            // the whole `~/.config/devin/config.json`, which must never be copied because it may
            // hold user credentials). Role text is therefore delivered cleanly with the first inbox.
            briefed: false,
            files: Vec::new(),
            door: DeliveryDoor::TypedLine { enter_after_ms: 300 },
            status: StatusSource { settle_ms: 500 },
            last_reply: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn place(launch_dir: Option<&Path>) -> crate::record::RecordPlace<'_> {
        crate::record::RecordPlace {
            home: Path::new("/made/up/home"),
            claude_config: None,
            codex_home: None,
            pi_sessions: None,
            data_home: None,
            profile: None,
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
            Devin.record_at(&place(Some(Path::new("/launch/demo/lead1"))), "four-fall"),
            Ok(crate::record::RecordAt::File(PathBuf::from("/launch/demo/lead1.devin-conversation.json")))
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
    const EXPORTED: &str = include_str!("../tests/fixtures/records/devin-export.json");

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
            launch_dir: Path::new("/launch/demo/lead1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &agent_env,
            mcp: None,
            role_brief: "You are a lead.",
            own_settings: crate::OwnSettings::None,
        })
    }

    /// A conversation the board keeps: Devin is told where to export it, beside the launch
    /// folder; a new one is named by Devin, and the board reads the name there; one to come
    /// back to is taken up by it with `--resume`. Asked for none, it adds neither.
    #[test]
    fn a_kept_conversation_is_exported_beside_the_launch_folder_and_taken_up_by_its_id() {
        let export = ["--export".to_owned(), "/launch/demo/lead1.devin-conversation.json".to_owned()];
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
        // Its wire log, in the launch folder, names the session from the moment it is in it.
        let log = ("CHISEL_PURE_ACP_WIRE_LOG".to_owned(), "/launch/demo/lead1/devin-wire.jsonl".to_owned());
        assert!(new.env.contains(&log) && again.env.contains(&log), "{:?}", new.env);
        assert!(!none.env.iter().any(|(name, _)| name == "CHISEL_PURE_ACP_WIRE_LOG"), "{:?}", none.env);
    }

    /// Devin's wire log names the session it is in from the moment it is in it, and again with
    /// each of its lines: a `/new` typed in its terminal names the new one at once (Devin
    /// 3000.16.11, 2026-12-03). The last name at its end is the session it is in now. Its lines
    /// are long (one of Devin's own is 160 KB), so the end read may begin inside one.
    #[test]
    fn its_wire_log_names_the_session_it_is_in_last() {
        assert_eq!(
            Devin.session_log(Path::new("/launch/demo/lead1")),
            Some(PathBuf::from("/launch/demo/lead1/devin-wire.jsonl"))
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

    /// A member's own `--export` would take the board's record away from it: it is dropped. Its
    /// own `--resume`, `-r`, `--continue` or `-c` says which conversation Devin is to be in: the
    /// board then adds none of its own, and keeps none.
    #[test]
    fn a_members_own_export_is_dropped_and_its_own_resume_names_the_conversation() {
        let own = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<String>>();
        for words in [&["--export", "/tmp/mine.json", "--verbose"][..], &["--export=/tmp/mine.json", "--verbose"]] {
            assert_eq!(Devin.own_pick(&own(words)).rest, ["--verbose"], "{words:?}");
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
            own_settings: crate::OwnSettings::None,
        })
    }

    #[test]
    fn the_agent_runs_in_the_pane_and_the_projects_folder_is_trusted_for_this_launch_only() {
        // `--respect-workspace-trust false`: Devin does not ask to trust the folder, for this
        // launch, and saves nothing (the six-harness probes, 2026-11-26).
        let plain = launch(None, &[]);
        assert_eq!(plain.program, "devin");
        assert_eq!(
            plain.args,
            ["--process-model", "in-process", "--permission-mode", "dangerous", "--respect-workspace-trust", "false"]
        );
        // A member's own mode or trust is dropped before the launch: it never asks.
        for own in [
            vec!["--permission-mode", "smart", "--verbose"],
            vec!["--permission-mode=smart", "--verbose"],
            vec!["--respect-workspace-trust", "true", "--verbose"],
            vec!["--respect-workspace-trust=false", "--verbose"],
        ] {
            let own: Vec<String> = own.into_iter().map(str::to_owned).collect();
            assert_eq!(Devin.own_pick(&own).rest, ["--verbose"], "{own:?}");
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
                "--verbose"
            ]
        );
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
            own_settings,
        })
    }

    #[test]
    fn devin_never_reads_or_copies_the_persons_config_even_if_it_holds_credentials() {
        assert_eq!(Devin.own_settings(Path::new("/home/me/.config")), None);
        let secret_config = r#"{"api_key":"sk-ant-api03-secret-token-value-1234567890","model":"m"}"#;
        let spec = launch_own(crate::OwnSettings::Read(secret_config), &[]);
        assert!(!spec.args.iter().any(|arg| arg == "--config"), "{:?}", spec.args);
        assert!(spec.files.is_empty(), "Devin must not copy user config into launch files: {:?}", spec.files);
        assert!(spec.args.iter().all(|arg| !arg.contains("sk-ant-api03")), "{:?}", spec.args);
        assert!(!spec.briefed, "Devin falls back cleanly to first-inbox role delivery");
        assert_eq!(spec.door, DeliveryDoor::TypedLine { enter_after_ms: 300 });
        // A user's own --config is preserved untouched since ConsensFlow does not pass --config.
        let own: Vec<String> = ["--config", "/x.json", "--verbose"].map(str::to_owned).to_vec();
        assert_eq!(Devin.own_pick(&own).rest, ["--config", "/x.json", "--verbose"]);
    }

    /// When a test's list is read.
    const AT: i64 = 1_793_000_000_000;

    /// What Devin 3000.11.228 listed on 2026-10-28 for a Pro login, six families of 45 kept, and
    /// what it said signed out (ConsensFlow 3's recordings).
    const RECORDED: &str = include_str!("../tests/fixtures/models/devin-models-list.json");
    const SIGNED_OUT: &str = include_str!("../tests/fixtures/models/devin-models-list-signed-out.json");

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
        let place = crate::models::ReadPlace { home: Path::new("/cf"), codex_home: None, refresh: false };
        let mut read = Devin.model_read(&place).unwrap();
        for line in printed.lines() {
            assert_eq!(read.exchange.line(line, 0)?, crate::models::Step::Read, "it reads until Devin ends");
        }
        read.exchange.listing(&ended)
    }

    #[test]
    fn a_read_runs_the_list_and_a_signed_out_devins_words_are_the_reason() {
        let place = crate::models::ReadPlace { home: Path::new("/cf"), codex_home: None, refresh: true };
        let mut read = Devin.model_read(&place).unwrap();
        assert_eq!((read.program.as_str(), read.args.join(" ").as_str()), ("devin", "models list --format json"));
        assert_eq!(read.how, MODELS_HOW);
        assert!(read.exchange.start().is_empty() && read.first.is_none() && read.env.is_empty());

        let ended =
            |code: i32| crate::models::Ended { at: AT, code: Some(code), by_itself: true, ..Default::default() };
        assert_eq!(read_of(RECORDED, ended(0)).unwrap(), recorded());
        let said: Value = serde_json::from_str(SIGNED_OUT).unwrap();
        let signed_out = crate::models::Ended { stderr: said["stderr"].as_str().unwrap().to_owned(), ..ended(1) };
        assert_eq!(
            read_of("", signed_out).unwrap_err(),
            "devin models list --format json: Not logged in. Run `devin auth login` to authenticate."
        );
        assert!(read_of("{", ended(0)).unwrap_err().starts_with("devin models list --format json said no JSON: "));
        assert_eq!(
            read_of(&serde_json::json!({ "families": [] }).to_string(), ended(0)).unwrap_err(),
            "Devin lists no model"
        );
        // Given up on at the bound, half a list is no list.
        let half = &RECORDED[..RECORDED.len() / 2];
        let given_up = crate::models::Ended { at: AT, ..Default::default() };
        assert_eq!(read_of(half, given_up).unwrap_err(), "devin models list --format json did not answer within 30 s");
    }
}
