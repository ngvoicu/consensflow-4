//! The models a harness offers, as the harness itself lists them: what New project and Project
//! settings pick a team member's model and effort from, read by the host from each harness when
//! a dialog opens (ConsensFlow 3's listing, its words and rules).
//!
//! **A contributor model is never a default:** its provider may train on what it sees (Meta says
//! "your content … may be used for product improvement" of Muse Code's `-contributor` models,
//! which Pi lists too). [`ModelListing::default_model`] never answers one, and [`warning`] is what
//! a picker shows beside one.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The bound on one read of a harness's model list.
pub const LISTING_TIMEOUT_MS: u64 = 30_000;
/// Pi's Refresh first lets its own catalog update for this long.
pub const PI_UPDATE_TIMEOUT_MS: u64 = 60_000;

/// What a picker says beside a contributor model.
pub const CONTRIBUTOR_WARNING: &str = "Contributor model: Meta may train on what it sees, including your code.";

/// Whether the model `id` names is a contributor model, by its name (`-contributor` ends it):
/// its provider may train on what it sees.
pub fn is_contributor(id: &str) -> bool {
    id.ends_with("-contributor")
}

/// A model a harness offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ModelChoice {
    /// The model's id as its harness names it: what `--model` takes, but for Pi, whose
    /// `--model` takes `provider/id` ([`ModelChoice::model`]).
    pub id: String,
    /// The provider the model is reached through, where the harness has several (Pi): its
    /// account, and the first half of what `--model` takes. An OpenRouter id holds a `/` of its
    /// own (`openrouter` and `anthropic/claude-fable-5`), so the two are kept apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider: Option<String>,
    /// What the harness calls it.
    pub label: String,
    /// The efforts it takes, the harness's own words, from the lowest as the harness orders
    /// them; none where it has no choice of effort.
    pub efforts: Vec<String>,
    /// The effort the harness runs it at where none is given, where its list says one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_effort: Option<String>,
    /// The model id a launch at an effort passes where the effort is part of the id (Devin's:
    /// `claude-opus-5-5-medium-fast` for `claude-opus-5-5-fast` at `medium`), by effort. Never
    /// joined from the two: the effort may sit before a suffix.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(as = "Option<BTreeMap<String, String>>", optional)]
    pub launch_ids: BTreeMap<String, String>,
    /// The harness's own mark of the model it starts on: never ConsensFlow's choice where this
    /// is a contributor model.
    #[serde(default, skip_serializing_if = "is_false")]
    #[ts(as = "Option<bool>", optional)]
    pub marked_default: bool,
    /// Its provider may train on what it sees.
    #[serde(default, skip_serializing_if = "is_false")]
    #[ts(as = "Option<bool>", optional)]
    pub contributor: bool,
    /// The harness lists it and will not run it (Claude Code's credit-gated rows).
    #[serde(default, skip_serializing_if = "is_false")]
    #[ts(as = "Option<bool>", optional)]
    pub disabled: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref, reason = "serde's skip_serializing_if hands a reference")]
fn is_false(value: &bool) -> bool {
    !value
}

impl ModelChoice {
    /// A model with no effort and no mark: a contributor model where its id says it is one
    /// (`-contributor` ends it).
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            contributor: is_contributor(&id),
            id,
            provider: None,
            label: label.into(),
            efforts: Vec::new(),
            default_effort: None,
            launch_ids: BTreeMap::new(),
            marked_default: false,
            disabled: false,
        }
    }

    /// What `--model` takes for this model: `provider/id` where it has a provider, its id else.
    /// The one name a launch, the store and a request use for it.
    pub fn model(&self) -> String {
        match &self.provider {
            Some(provider) => format!("{provider}/{}", self.id),
            None => self.id.clone(),
        }
    }

    /// What `--model` takes for this model at `effort`: the exact id the harness lists for it,
    /// where the effort is part of the id ([`ModelChoice::launch_ids`]); its
    /// [`ModelChoice::model`] else.
    pub fn launch_model(&self, effort: Option<&str>) -> String {
        effort.and_then(|effort| self.launch_ids.get(effort)).cloned().unwrap_or_else(|| self.model())
    }
}

/// A harness's models, as one read of the harness listed them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ModelListing {
    pub models: Vec<ModelChoice>,
    /// When the list was read, in milliseconds since the epoch; none where no read answered.
    #[ts(type = "number | null")]
    pub read_at: Option<i64>,
    /// Whether the list is the account's as of `read_at`.
    pub freshness: Freshness,
    /// How it was read: the command and the request, as the person could run them; empty where
    /// no read answered.
    pub how: String,
}

/// What a harness's failure says between its own description and the words of a program it
/// started (`pi --mode rpc ended before it answered (exit 1); it said:` and what the program
/// wrote): **everything after the first of these is the program's words, and ConsensFlow's own
/// words never come after it.** The words of a program can carry what it was given (an
/// extension's error that echoes a header), so they are screened whole before they are told.
pub const IT_SAID: &str = "; it said:\n";

/// What stands after [`IT_SAID`] in place of the words of a program that may hold a credential.
pub const WORDS_WITHHELD: &str =
    "(Pi's words withheld: they may hold a credential; run Pi in a terminal to read what it says)";

/// Parameterized form of [`WORDS_WITHHELD`] naming the specific harness (`ARCH-12`) so failures
/// from Claude Code, Codex, Devin, Muse Code, or agy never claim "Pi's words withheld".
pub fn words_withheld(display_name: &str) -> String {
    format!(
        "({display_name}'s words withheld: they may hold a credential; run {display_name} in a terminal to read what it says)"
    )
}

/// Whether a listing is the account's own as of when it was read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "camelCase")]
#[ts(export)]
pub enum Freshness {
    /// The account's list, as the harness fetched or holds it now.
    Fresh,
    /// Not the account's as of now, and never a default's source: what the harness ships, a copy
    /// it could not fetch again, or no list at all where a read failed
    /// ([`ModelListing::failed`]). `why` says which, in words a picker shows.
    Stale { why: String },
}

impl ModelListing {
    /// A fresh listing of `models` read at `at`, `how`.
    pub fn read(models: Vec<ModelChoice>, at: i64, how: &str) -> Self {
        Self { models, read_at: Some(at), freshness: Freshness::Fresh, how: how.to_owned() }
    }

    /// This listing, stale for `why`.
    #[must_use]
    pub fn stale(self, why: impl Into<String>) -> Self {
        Self { freshness: Freshness::Stale { why: why.into() }, ..self }
    }

    /// Whether it is stale.
    pub fn is_stale(&self) -> bool {
        matches!(self.freshness, Freshness::Stale { .. })
    }

    /// What a read that failed lists: no model, and `why`. A list read before is never put in
    /// its place: what a harness offered an hour ago is not what it offers now, and a picker that
    /// showed it would show a model the harness may not run.
    pub fn failed(why: impl Into<String>) -> Self {
        Self { models: Vec::new(), read_at: None, freshness: Freshness::Fresh, how: String::new() }.stale(why)
    }

    /// The model a harness is started on where nothing names one: the one the harness marks,
    /// unless it is a contributor model, then its twin that is not (`muse-spark-1.3` for
    /// `muse-spark-1.3-contributor`), else the first that is neither a contributor model nor
    /// disabled. None where every model is one of those: no default is better than one its
    /// provider trains on. None too where the listing is stale: it may name what the account no
    /// longer offers.
    pub fn default_model(&self) -> Option<&ModelChoice> {
        if self.is_stale() {
            return None;
        }
        let usable = |model: &&ModelChoice| !model.contributor && !model.disabled;
        let marked = self.models.iter().find(|model| model.marked_default);
        let twin = marked.filter(|model| model.contributor).and_then(|marked| {
            let twin = marked.id.strip_suffix("-contributor")?;
            self.models.iter().find(|model| model.id == twin && model.provider == marked.provider)
        });
        marked.filter(usable).or(twin.filter(usable)).or_else(|| self.models.iter().find(usable))
    }

    /// The model `model` names ([`ModelChoice::model`]), if listed.
    pub fn model(&self, model: &str) -> Option<&ModelChoice> {
        self.models.iter().find(|listed| listed.model() == model)
    }
}

/// What a picker shows beside `model`: a warning for a contributor model, none else.
pub fn warning(model: &ModelChoice) -> Option<&'static str> {
    model.contributor.then_some(CONTRIBUTOR_WARNING)
}

#[cfg(test)]
mod tests;
