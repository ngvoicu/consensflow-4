//! Devin.
//!
//! Devin reports its status itself and hands its own environment to the commands the agent
//! runs. It has no door of its own, so the board's one line is typed. It has no flag that
//! adds to its instructions or adds an MCP server for one launch: the agent reads the member's
//! role text with its first inbox, and reaches the board by the `cf4` command.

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
];

pub struct Devin;

impl Harness for Devin {
    /// None read: Devin keeps what was said in a database of its own.
    fn record_at(
        &self,
        _place: &crate::record::RecordPlace<'_>,
        _name: &str,
    ) -> Result<crate::record::RecordAt, String> {
        Err("Devin keeps what was said in a database of its own (cli/sessions.db), which ConsensFlow 4 does not read: \
             nothing of it is kept"
            .to_owned())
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
            fixed: &["--permission-mode", "--respect-workspace-trust"],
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
        args.extend(member.args.iter().cloned());

        LaunchSpec {
            conversation: crate::Named::NotKept,
            program: "devin".to_owned(),
            args,
            env: member.agent_env.to_vec(),
            files: Vec::new(),
            door: DeliveryDoor::TypedLine { enter_after_ms: 300 },
            status: StatusSource { settle_ms: 500 },
            briefed: false,
            last_reply: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    /// Devin keeps what was said in a database of its own, which ConsensFlow 4 does not read:
    /// a history says so, for each of its conversations.
    #[test]
    fn its_record_is_said_not_to_be_read_and_why() {
        let place = crate::record::RecordPlace {
            home: std::path::Path::new("/made/up/home"),
            claude_config: None,
            codex_home: None,
            pi_sessions: None,
            data_home: None,
            profile: None,
            cwd: std::path::Path::new("/made/up/project"),
        };
        assert_eq!(
            Devin.record_at(&place, "c-1"),
            Err("Devin keeps what was said in a database of its own (cli/sessions.db), which ConsensFlow 4 does not read: nothing of it is kept".to_owned())
        );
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

    #[test]
    fn the_line_is_typed_and_the_role_text_is_read_with_the_first_inbox() {
        let spec = launch(None, &[]);
        assert_eq!(spec.door, DeliveryDoor::TypedLine { enter_after_ms: 300 });
        assert!(!spec.briefed);
        assert!(spec.files.is_empty());
        assert_eq!(spec.env, [("CF4_MEMBER".to_owned(), "pass".to_owned())]);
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
