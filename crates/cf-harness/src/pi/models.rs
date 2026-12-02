//! Pi's models and the thinking levels each takes, as its rpc mode lists them
//! (`get_available_models`), read as ConsensFlow 3 reads them for a picker: one `pi --mode rpc`
//! offline, no session, no MCP server, and no turn.
//!
//! Offline, Pi answers from the catalog it ships and the copy it keeps, and fetches nothing: a
//! fresh catalog is the person's Refresh, which runs `pi update --models` first and then reads
//! the list as any read does.
//!
//! Pi lists the models of the providers it has set up, whatever sets them up: a login or a
//! provider key, a custom provider in `models.json`, and the providers its installed packages
//! and extensions register as they load. So the list is read with the packages and extensions
//! the person has, as a Pi window starts: Pi's `--no-extensions` would leave out the packages of
//! its `settings.json` too, and with them a provider that is all some people have. A model is a
//! provider and an id, kept apart (an OpenRouter id holds a `/` of its own); `--model` takes
//! them joined.
//!
//! **The list is the one a Pi window shows the person**, who opens `/model` seconds after Pi
//! started, not the one Pi has in its first moment: a package's provider answers from its own
//! cache at once and asks its server a moment later. Pi tells of no such moment (its rpc has no
//! event, state field or command for it), so the read asks again until the list has stood still
//! for [`SETTLE_MS`], every ask answered: the only confirmation there is. A list the wait could
//! not confirm (a second ask refused, left unanswered or ended on; the cap reached while the
//! list still changed; a first answer that came too late to look again) comes back stale, with
//! why, never fresh.
//!
//! **Pi's own words** stand after [`IT_SAID`], and are screened whole before they are told
//! ([`super::words::quotable`]): Pi loads code of the person's (its packages and extensions),
//! whose errors can echo what they were given.

use cf_proto::models::{ModelChoice, ModelListing, IT_SAID, LISTING_TIMEOUT_MS, PI_UPDATE_TIMEOUT_MS, WORDS_WITHHELD};
use serde_json::{json, Value};

use crate::models::{Ended, Exchange, ModelRead, ReadPlace, Step};

/// How the list is read, as the person could run it.
const HOW: &str = "pi --mode rpc --offline: get_available_models";

/// What a failure of the read names the program as.
const WHAT: &str = "pi --mode rpc";

/// What `pi` is started with for the read. Offline keeps Pi from installing a package that is
/// missing and from fetching a catalog; it does not stop a package's provider from listing its
/// models from its own cache, or from a server it asks itself.
const ARGS: [&str; 5] = ["--mode", "rpc", "--no-session", "--no-mcp", "--offline"];

/// What the person's Refresh runs first: Pi's catalogs fetched again.
const UPDATE: [&str; 2] = ["update", "--models"];

/// How often the read asks again, once Pi has answered.
const POLL_MS: u64 = 250;

/// How long the list must stand still before it is the list: a provider that asks a server on
/// the same machine has answered within a second or two. A slower one shows its models at the
/// next read.
const SETTLE_MS: u64 = 2_500;

/// The most the read waits for the list to stand still, from Pi's first answer, however it
/// changes: a picker is waiting, and an extension that never stops changing it is Pi's.
const SETTLE_CAP_MS: u64 = 12_000;

/// How long one more ask is given: one that goes unanswered ends the wait, and the list Pi gave
/// is the list.
const ASK_MS: u64 = 5_000;

/// What the wait leaves of the read's bound: it never takes the answer Pi gave from a read
/// that began slowly.
const KEEP_MS: u64 = 3_000;

/// Pi's thinking levels, from the lowest (`ThinkingLevel` of its `pi-ai`).
const LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// How much of Pi's error stream the host keeps: its last 4 KiB. One that holds this much, or
/// within a character of it, may have lost its front.
const SAID_KEPT: usize = 4 << 10;

/// Why a list was not confirmed, in the words a picker shows beside it (ConsensFlow 3's): what a
/// Pi window would still have been loading. Said of the list Pi gave, which stays, stale.
const REFUSED: &str = "Pi was still loading its models: it refused to list them a second time";
const NO_ANSWER: &str = "Pi was still loading its models: it did not answer a second ask in time";
const ENDED: &str = "Pi was still loading its models: it ended before it answered a second ask";
const CHANGING: &str = "Pi was still loading its models: its list was still changing when the wait ended";
const LATE: &str = "Pi was still loading its models: its first answer came too late to look again";

/// What a read says where Pi lists no model. ConsensFlow 3 named here what Pi's folder sets up
/// (its packages, extensions, custom providers, keys); this read looks at no file of Pi's, so
/// the words say what to do and guess at nothing.
const UNLISTED: &str = "Pi lists no model. Log in inside Pi with /login, or check Pi's settings.";

/// What a read given up on at its bound adds to why: Pi loads its packages and extensions before
/// it lists, and one of them may be waiting for something.
const STUCK: &str = ". A package or extension of Pi's may be stuck";

/// Pi's model read: the read of the list, and, on a Refresh, `pi update --models` run first with
/// its own bound.
pub(super) fn read(place: &ReadPlace<'_>) -> ModelRead {
    ModelRead {
        program: "pi".to_owned(),
        args: ARGS.map(str::to_owned).to_vec(),
        env: vec![("PI_OFFLINE".to_owned(), "1".to_owned())],
        cwd: None,
        make: None,
        also_read: None,
        first: place.refresh.then(|| (UPDATE.map(str::to_owned).to_vec(), PI_UPDATE_TIMEOUT_MS)),
        bound_ms: LISTING_TIMEOUT_MS,
        how: HOW,
        exchange: Box::new(Asked::default()),
    }
}

/// The levels `model` takes, by Pi's own rule (`getSupportedThinkingLevels`): `off` alone for a
/// model with no reasoning; else each level its `thinkingLevelMap` does not map to null, `xhigh`
/// and `max` only where the map names them.
fn levels(model: &Value) -> Vec<String> {
    if model.get("reasoning") != Some(&Value::Bool(true)) {
        return vec!["off".to_owned()];
    }
    let map = model.get("thinkingLevelMap").and_then(Value::as_object);
    LEVELS
        .into_iter()
        .filter(|level| match map.and_then(|map| map.get(*level)) {
            Some(Value::Null) => false,
            Some(_) => true,
            None => !matches!(*level, "xhigh" | "max"),
        })
        .map(str::to_owned)
        .collect()
}

/// Why a `get_available_models` answer lists no model.
#[derive(Debug, PartialEq, Eq)]
enum Unlisted {
    /// Pi said so: it refused the request. Its words stand after [`IT_SAID`], whole, to be
    /// screened before they are told.
    Said(String),
    /// Pi answered with no model: an empty list does not say why.
    NoModel,
}

/// What a `get_available_models` answer lists, read at `at`. Fails where Pi refused, or lists
/// no model ([`Unlisted`]).
fn parse(answer: &Value, at: i64) -> Result<ModelListing, Unlisted> {
    if answer.get("success") == Some(&Value::Bool(false)) {
        return Err(Unlisted::Said(match answer["error"].as_str().map(str::trim) {
            Some(said) if !said.is_empty() => format!("pi refused get_available_models{IT_SAID}{said}"),
            _ => "pi refused get_available_models: no reason given".to_owned(),
        }));
    }
    let rows = answer["data"]["models"]
        .as_array()
        .ok_or_else(|| Unlisted::Said("Pi's answer has no models".to_owned()))?;
    let text = |row: &Value, name: &str| row.get(name).and_then(Value::as_str).map(str::to_owned);
    let models: Vec<ModelChoice> = rows
        .iter()
        .filter_map(|row| {
            let id = text(row, "id").filter(|id| !id.is_empty())?;
            let provider = text(row, "provider").filter(|provider| !provider.is_empty())?;
            Some(ModelChoice {
                provider: Some(provider),
                label: text(row, "name").unwrap_or_else(|| id.clone()),
                efforts: levels(row),
                ..ModelChoice::new(id.clone(), "")
            })
        })
        .collect();
    if models.is_empty() {
        return Err(Unlisted::NoModel);
    }
    Ok(ModelListing::read(models, at, HOW))
}

/// The `asks`th request for the models, and its id: `models` the first time, `models-2`,
/// `models-3` after.
fn request(asks: u32) -> (String, String) {
    let id = if asks == 1 { "models".to_owned() } else { format!("models-{asks}") };
    let line = json!({ "id": id, "type": "get_available_models" }).to_string();
    (id, line)
}

/// The models an answer lists, as Pi gave them: what a later answer is compared with.
fn listed_in(answer: &Value) -> &Value {
    &answer["data"]["models"]
}

/// Whether an answer is one Pi gave the models in, and not a refusal.
fn succeeded(answer: &Value) -> bool {
    answer.get("success") == Some(&Value::Bool(true))
}

/// How long the wait for the list to stand still may last when Pi's first answer came `spent`
/// milliseconds into the read: [`SETTLE_CAP_MS`], less than what the bound leaves past
/// [`KEEP_MS`].
fn wait_allowed(spent: u64) -> u64 {
    SETTLE_CAP_MS.min(LISTING_TIMEOUT_MS.saturating_sub(spent).saturating_sub(KEEP_MS))
}

/// What the read waits for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Waiting {
    /// Pi's first answer.
    #[default]
    First,
    /// The time to ask again.
    Poll { due: u64 },
    /// The answer to the ask of this id, by then at the latest.
    Answer { id: String, by: u64 },
    /// Nothing: the read is done.
    Over,
}

/// The read's conversation: the first ask as Pi starts, then, once Pi has answered, an ask every
/// [`POLL_MS`] until the list has stood still for [`SETTLE_MS`] (ConsensFlow 3's wait). Its time
/// is the `at_ms` it is handed, by a line or by a tick, so a program that writes other lines in
/// between moves it on as well as the passing of time does.
#[derive(Debug, Default)]
struct Asked {
    /// How many asks were written.
    asks: u32,
    waiting: Waiting,
    /// The last answer Pi gave: its first one, a refusal among them, or the last list after it.
    latest: Option<Value>,
    /// When the list last changed, or was first given: it has stood still since.
    steady_since: u64,
    /// When the wait ends, however the list changes.
    until: u64,
    /// Why the list Pi gave is not confirmed, where the read ended on one it could not confirm.
    unconfirmed: Option<&'static str>,
}

impl Asked {
    /// The id of the answer awaited, if one is.
    fn awaited(&self) -> Option<&str> {
        match &self.waiting {
            Waiting::First => Some("models"),
            Waiting::Answer { id, .. } => Some(id),
            Waiting::Poll { .. } | Waiting::Over => None,
        }
    }

    /// The read is done, on a list confirmed (`why` none) or not.
    fn over(&mut self, why: Option<&'static str>) -> Step {
        self.unconfirmed = why;
        self.waiting = Waiting::Over;
        Step::Done
    }

    /// Pi's answer to the ask awaited, at `at`.
    fn answered(&mut self, answer: Value, at: u64) -> Step {
        if self.waiting == Waiting::First {
            let refused = !succeeded(&answer);
            self.latest = Some(answer);
            // A refusal of the first ask is the read's failure, not a list to confirm.
            if refused {
                return self.over(None);
            }
            let allowed = wait_allowed(at);
            if allowed == 0 {
                return self.over(Some(LATE));
            }
            self.until = at + allowed;
            self.steady_since = at;
            self.waiting = Waiting::Poll { due: at + POLL_MS };
            return Step::Read;
        }
        if !succeeded(&answer) {
            return self.over(Some(REFUSED));
        }
        if self.latest.as_ref().map(listed_in) != Some(listed_in(&answer)) {
            self.steady_since = at;
        }
        self.latest = Some(answer);
        if at.saturating_sub(self.steady_since) >= SETTLE_MS {
            return self.over(None);
        }
        if at >= self.until {
            return self.over(Some(CHANGING));
        }
        self.waiting = Waiting::Poll { due: at + POLL_MS };
        Step::Read
    }

    /// The passing of time, to `at`: an ask that is due is written; one past its time ends the
    /// wait.
    fn in_time(&mut self, at: u64) -> Step {
        match self.waiting {
            Waiting::Poll { due } if at >= due => {
                self.asks += 1;
                let (id, line) = request(self.asks);
                // An ask is given what the wait has left, a quarter of a second at the least,
                // so that the last of them ends within what the bound keeps.
                let left = self.until.saturating_sub(at);
                self.waiting = Waiting::Answer {
                    id,
                    by: at + ASK_MS.min(left).max(POLL_MS),
                };
                Step::Write(vec![line])
            }
            Waiting::Answer { by, .. } if at >= by => self.over(Some(NO_ANSWER)),
            Waiting::Over => Step::Done,
            _ => Step::Read,
        }
    }
}

impl Exchange for Asked {
    fn start(&mut self) -> Vec<String> {
        self.asks = 1;
        vec![request(self.asks).1]
    }

    fn line(&mut self, line: &str, at_ms: u64) -> Result<Step, String> {
        if let Some(awaited) = self.awaited() {
            if let Ok(answer) = serde_json::from_str::<Value>(line) {
                if answer["type"] == "response" && answer["id"] == awaited {
                    return Ok(self.answered(answer, at_ms));
                }
            }
        }
        Ok(self.in_time(at_ms))
    }

    fn tick(&mut self, at_ms: u64) -> Result<Step, String> {
        Ok(self.in_time(at_ms))
    }

    fn listing(self: Box<Self>, ended: &Ended) -> Result<ModelListing, String> {
        let unconfirmed = match self.waiting {
            Waiting::Over => self.unconfirmed,
            Waiting::First => return Err(failed(ended)),
            // Ended, or given up on, while it waited: the list Pi gave is not confirmed.
            Waiting::Poll { .. } | Waiting::Answer { .. } => Some(if ended.by_itself { ENDED } else { NO_ANSWER }),
        };
        let Some(answer) = &self.latest else {
            return Err(failed(ended));
        };
        match parse(answer, ended.at) {
            Ok(listing) => Ok(match unconfirmed {
                Some(why) => listing.stale(why),
                None => listing,
            }),
            Err(Unlisted::Said(why)) => Err(super::words::quotable(&why)),
            Err(Unlisted::NoModel) => Err(match unconfirmed {
                Some(why) => format!("{why}; {UNLISTED}"),
                None => UNLISTED.to_owned(),
            }),
        }
    }
}

/// Why a read that Pi never answered failed: it ended, with its exit code, or it was given up on
/// at the bound, when one of its packages or extensions may be stuck; then, after [`IT_SAID`],
/// all that is kept of what Pi wrote to its error stream, screened whole. Where the front of
/// what it wrote may have been let go, the label of a value can be in the part let go and the
/// value in the part kept, so none of it is told and [`WORDS_WITHHELD`] stands in its place
/// (ConsensFlow 3's `with_its_words`).
fn failed(ended: &Ended) -> String {
    let code = ended.code.map_or_else(String::new, |code| format!(" (exit {code})"));
    let stuck = if ended.by_itself { "" } else { STUCK };
    let head = format!("{}{code}{stuck}", crate::models::unanswered(WHAT, ended));
    let said = ended.stderr.trim();
    let words = if said.is_empty() {
        head
    } else if ended.stderr.len() + 3 >= SAID_KEPT {
        format!("{head}{IT_SAID}{WORDS_WITHHELD}")
    } else {
        format!("{head}{IT_SAID}{said}")
    };
    super::words::quotable(&words)
}

#[cfg(test)]
mod tests;
