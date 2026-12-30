//! The CLI lists the models the account can use. The cache supplies details
//! for those models only, keyed by position rather than by model id.

use std::collections::BTreeMap;

use cf_proto::{ModelChoice, ModelListing};
use serde_json::Value;

use crate::models::{Ended, Exchange, ModelRead, ReadPlace, Step, Whole};

const HOW: &str = "grok --no-auto-update --no-leader models";

pub(super) fn read(place: &ReadPlace<'_>) -> ModelRead {
    ModelRead {
        program: "grok".to_owned(),
        args: vec!["--no-auto-update".to_owned(), "--no-leader".to_owned(), "models".to_owned()],
        env: Vec::new(),
        cwd: None,
        pre_dirs: Vec::new(),
        pre_steps: Vec::new(),
        post_read_files: place
            .env
            .map(|env| super::home(&env).join("agent-host/models_cache.json"))
            .into_iter()
            .collect(),
        bound_ms: cf_proto::models::LISTING_TIMEOUT_MS,
        how: HOW,
        exchange: Box::new(Models(Whole::new(1 << 20, HOW, printed))),
    }
}

fn printed(text: &str, at: i64) -> Result<ModelListing, String> {
    let mut models = Vec::<ModelChoice>::new();
    let mut lines = text.lines().map(str::trim);
    let mut default = None;
    for line in lines.by_ref() {
        if line == "Available models:" {
            break;
        }
        if let Some(id) = line.strip_prefix("Default model: ") {
            default = Some(id.trim());
        }
    }
    for line in lines {
        let Some(row) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) else { continue };
        let id = row.strip_suffix(" (default)").unwrap_or(row).trim();
        if id.is_empty() || id.contains(char::is_whitespace) || models.iter().any(|m| m.id == id) {
            continue;
        }
        let mut model = ModelChoice::new(id, id);
        model.marked_default = line.starts_with('*') || row.ends_with(" (default)") || default == Some(id);
        models.push(model);
    }
    if models.is_empty() {
        return Err("Grok Build listed no models".to_owned());
    }
    Ok(ModelListing::read(models, at, HOW))
}

struct Models(Whole);

impl Exchange for Models {
    fn line(&mut self, line: &str, at_ms: u64) -> Result<Step, String> {
        self.0.line(line, at_ms)
    }

    fn listing(self: Box<Self>, ended: &Ended) -> Result<ModelListing, String> {
        let mut listing = Box::new(self.0).listing(ended)?;
        let cache =
            ended.post_read.first().and_then(Option::as_deref).and_then(|s| serde_json::from_str::<Value>(s).ok());
        let by_name: BTreeMap<_, _> = cache
            .as_ref()
            .and_then(|doc| doc.get("models")?.as_object())
            .into_iter()
            .flat_map(|models| models.values())
            .filter_map(|model| Some((model.get("name")?.as_str()?, model)))
            .collect();
        if by_name.is_empty() {
            return Ok(listing.stale("Grok Build's model cache could not be read. Efforts are unavailable."));
        }
        listing.models.retain_mut(|model| {
            let Some(details) = by_name.get(model.id.as_str()) else { return true };
            if details["supportsAgent"] == false {
                return false;
            }
            if let Some(label) = details["clientDisplayName"].as_str().filter(|label| !label.trim().is_empty()) {
                model.label = label.to_owned();
            }
            model.efforts = efforts(details);
            true
        });
        if listing.models.is_empty() {
            return Err("Grok Build listed no agent models".to_owned());
        }
        Ok(listing)
    }
}

fn efforts(model: &Value) -> Vec<String> {
    let Some(parameters) = model["parameterDefinitions"].as_array() else { return Vec::new() };
    // The separate "reasoning" parameter is not a verified effort selector.
    for id in ["reasoning_effort", "effort"] {
        let Some(param) = parameters.iter().find(|p| p["id"] == id) else { continue };
        let Some(values) = param["parameterType"]["enumParameter"]["values"].as_array() else { continue };
        return values
            .iter()
            .filter_map(|v| v["value"].as_str())
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .collect();
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::{models::testing::talk, Grok, Harness, HostEnv};

    const OUTPUT: &str = "Default model: alpha\n\nAvailable models:\n  - default\n  * alpha (default)\n  - beta\n  - gamma\n  - hidden\n  - new-model\n  - alpha\n";
    const CACHE: &str = r#"{"models":{
        "0000":{"name":"default","clientDisplayName":"Auto","supportsAgent":true},
        "0001":{"name":"alpha","clientDisplayName":"Alpha","parameterDefinitions":[
            {"id":"effort","parameterType":{"enumParameter":{"values":[{"value":"other"}]}}},
            {"id":"reasoning_effort","parameterType":{"enumParameter":{"values":[{"value":"low","displayName":"Low"},{"value":"high"}]}}}
        ]},
        "0002":{"name":"beta","parameterDefinitions":[{"id":"effort","parameterType":{"enumParameter":{"values":[{"value":"max"}]}}}]},
        "0003":{"name":"gamma","parameterDefinitions":[{"id":"reasoning","parameterType":{"enumParameter":{"values":[{"value":"high"}]}}}]},
        "0004":{"name":"hidden","supportsAgent":false},
        "0005":{"name":"cache-only"}
    }}"#;

    fn listed(output: &str, cache: Option<&str>, code: Option<i32>) -> Result<ModelListing, String> {
        let home = Path::new("/user");
        let mut read = Grok.model_read(&ReadPlace { home, env: Some(HostEnv::empty(home)), refresh: false }).unwrap();
        assert_eq!(read.program, "grok");
        assert_eq!(read.args, ["--no-auto-update", "--no-leader", "models"]);
        assert_eq!(read.post_read_files, [home.join(".grok/agent-host/models_cache.json")]);
        let lines: Vec<_> = output.lines().map(str::to_owned).collect();
        assert!(talk(read.exchange.as_mut(), &lines).unwrap().written.is_empty());
        read.exchange.listing(&Ended {
            at: 123,
            code,
            by_itself: code.is_some(),
            post_read: vec![cache.map(str::to_owned)],
            ..Default::default()
        })
    }

    #[test]
    fn only_listed_agent_models_are_enriched_in_command_order() {
        let listing = listed(OUTPUT, Some(CACHE), Some(0)).unwrap();
        assert_eq!(listing.freshness, cf_proto::Freshness::Fresh);
        assert_eq!(listing.read_at, Some(123));
        assert_eq!(listing.how, HOW);
        let models = &listing.models;
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["default", "alpha", "beta", "gamma", "new-model"]
        );
        assert_eq!(models[0].label, "Auto");
        assert_eq!(models[1].label, "Alpha");
        assert!(models[1].marked_default);
        assert_eq!(models[1].efforts, ["low", "high"]);
        assert_eq!(models[2].efforts, ["max"]);
        assert!(models[3].efforts.is_empty());
        assert_eq!(models[4].label, "new-model");
        assert!(models.iter().all(|model| model.default_effort.is_none()));
    }

    #[test]
    fn missing_or_broken_cache_never_substitutes_for_the_cli() {
        for cache in [None, Some("bad json"), Some(r#"{"models":{}}"#)] {
            let listing = listed(OUTPUT, cache, Some(0)).unwrap();
            assert!(matches!(listing.freshness, cf_proto::Freshness::Stale { .. }));
            assert_eq!(listing.models.len(), 6);
            assert!(listing.models.iter().all(|m| m.label == m.id && m.efforts.is_empty()));
        }
        for (text, code) in
            [("", Some(0)), ("Available models:\n  - hidden", Some(0)), (OUTPUT, None), (OUTPUT, Some(1))]
        {
            assert!(listed(text, Some(CACHE), code).is_err());
        }
    }

    #[test]
    fn the_host_reads_from_grok_home_after_the_command() {
        let lookup = |key: &str| (key == "GROK_HOME").then(|| "/custom".into());
        let home = Path::new("/user");
        let env = HostEnv::new(home, &lookup);
        let read = read(&ReadPlace { home, env: Some(env), refresh: true });
        assert_eq!(read.post_read_files, [Path::new("/custom/agent-host/models_cache.json")]);
    }
}
