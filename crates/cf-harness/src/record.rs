//! Each harness's own record of a conversation: where it is, and what it says.
//!
//! The adapters stay pure here too. [`crate::Harness::record_at`] says where a harness keeps
//! its record of the conversation it calls by a name, and the host looks there.
//! [`crate::Harness::record_entries`] reads the record's text, which the host hands over, as
//! ConsensFlow 3's readers read it: the person's words, the agent's words and the summaries
//! the harness wrote when it compacted the conversation, in their order, each with its time
//! where its line says one; and among them the agent's tool calls (each its name and what was
//! asked of it, on one line, held short: never what the tool gave back) and its
//! reasoning, in the words its harness wrote of it (an entry with no words where the harness
//! kept it unreadable: encrypted, or signed and empty). The lines a harness or ConsensFlow wrote
//! of its own are left out.
//!
//! [`crate::Harness::record_last_used`] reads the same text for the model the conversation last
//! ran on, as ConsensFlow 3's `last_used` readers read it, so that a reopen goes on with a model
//! the person switched to in the harness's own window. A model the harness moved to by itself
//! is said to be the harness's. The host compares what it reads with the model its last launch
//! asked for: a reader here is not told it, and ConsensFlow 3's were.

use serde_json::Value;

/// Who said an entry of a conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    Person,
    Agent,
    /// A summary the harness wrote when it compacted the conversation.
    Summary,
    /// A tool call of the agent's: its name and what was asked of it ([`tool_call`]).
    Tool,
    /// The agent's reasoning, in the words its harness wrote of it; none where the harness
    /// kept it unreadable.
    Reasoning,
}

/// The most characters of a tool call a history keeps.
pub const TOOL_MOST: usize = 200;

/// The most characters of one field of a tool call's.
const FIELD_MOST: usize = 80;

/// A tool call as a history tells it: its name, and what was asked of it on one line (an
/// object's fields as `name: value`, `; ` between them, the short ones first so that a file's
/// body does not hide its path, each held to [`FIELD_MOST`] characters; JSON a harness hands in
/// a string read as what it holds), then held to [`TOOL_MOST`] characters.
pub(crate) fn tool_call(name: &str, asked: Option<&Value>) -> String {
    let inner = asked.and_then(|asked| match asked {
        Value::String(text) => serde_json::from_str::<Value>(text).ok().filter(Value::is_object),
        _ => None,
    });
    let asked = match (inner.as_ref(), asked) {
        (Some(inner), _) => asked_line(inner),
        (None, Some(asked)) => asked_line(asked),
        (None, None) => String::new(),
    };
    held(&one_spaced(&format!("{name} {asked}")), TOOL_MOST)
}

/// A text on one line, one space between its words.
fn one_spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A text held to `most` characters, `…` after it where it was cut.
fn held(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

/// What was asked of a tool, on one line: a text as it is; an object's fields as `name: value`,
/// the short ones first, each held short, and none asked as nothing (null).
fn asked_line(asked: &Value) -> String {
    match asked {
        Value::String(text) => text.clone(),
        Value::Object(fields) => {
            let mut said: Vec<(bool, String)> = fields
                .iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(name, value)| {
                    let field = match value {
                        Value::String(text) => format!("{name}: {text}"),
                        other => format!("{name}: {other}"),
                    };
                    let field = one_spaced(&field);
                    (field.chars().count() > FIELD_MOST, held(&field, FIELD_MOST))
                })
                .collect();
            said.sort_by_key(|(long, _)| *long);
            said.into_iter().map(|(_, field)| field).collect::<Vec<_>>().join("; ")
        }
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// One entry of a harness's record of a conversation: text only. No thinking, no tool call,
/// no tool output, no system or meta lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub who: Who,
    pub text: String,
    /// When its line says it was written, in milliseconds since the epoch.
    pub at_ms: Option<u64>,
}

/// The model a conversation last ran on, as its harness's record says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastUsed {
    /// As the harness's `--model` takes it (Pi's `provider/id`).
    pub model: String,
    /// Its effort, where the record says one (Claude's `effort`, Codex's `effort`, Pi's `thinkingLevel`), in the words the adapter's launch passes.
    pub effort: Option<String>,
    /// When its line was written, where it says.
    pub at_ms: Option<u64>,
    /// The harness moved to it by itself (a fallback after an overload or an error), not the person: never to be adopted.
    pub by_harness: bool,
}

/// Where the host looks for records: the host environment view plus the project and launch
/// folders (each adapter resolves its own env overrides via `env`; `cf-harness` never reads
/// `std::env` directly).
#[derive(Debug, Clone, Copy)]
pub struct RecordPlace<'a> {
    pub env: crate::HostEnv<'a>,
    /// The project's folder, canonical.
    pub cwd: &'a std::path::Path,
    /// The launch folder of the terminal whose record is meant, where the host knows it: a
    /// harness told where to write its record (Devin's `--export`) writes it beside that
    /// folder, which is made fresh at each start.
    pub launch_dir: Option<&'a std::path::Path>,
}

/// Where one conversation's record is, by the harness's exact name for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordAt {
    /// This file.
    File(std::path::PathBuf),
    /// The one file under `dir`, at most `depth` folders down, whose path ends with
    /// `path_ends_with` (a harness that files its records by day, or by folder of its own).
    /// It is written with `/` between folders, whatever the system.
    Under { dir: std::path::PathBuf, depth: usize, path_ends_with: String },
    /// As [`RecordAt::Under`], looked for under each of `dirs` in turn, the first found: the
    /// few day folders a record named by a UUIDv7 can be in ([`day_folders`]), so that no
    /// harness's whole tree of sessions is walked.
    UnderOneOf { dirs: Vec<std::path::PathBuf>, depth: usize, path_ends_with: String },
}

/// How deep under its `projects` folder Claude Code's transcript is: `<project>/<session>.jsonl`.
/// A subagent's own transcript and a tool's results further down are not walked.
pub const CLAUDE_DEPTH: usize = 1;
/// How deep under its sessions folder Pi's session file is: `<project>/<time>_<session>.jsonl`.
pub const PI_DEPTH: usize = 1;
/// How deep under its `sessions` folder Codex's rollout is: `YYYY/MM/DD/rollout-….jsonl`.
pub const CODEX_DEPTH: usize = 3;

/// The creation time, in milliseconds since the epoch, of a hyphenated UUIDv7 (its first 48
/// bits); `None` for any other text (a UUIDv4 among them).
pub fn uuidv7_ms(id: &str) -> Option<u64> {
    if !crate::external_session::hyphenated_uuid(id) || id.as_bytes()[14] != b'7' {
        return None;
    }
    let hex = format!("{}{}", &id[..8], &id[9..13]);
    u64::from_str_radix(&hex, 16).ok()
}

/// The day folders (`<root>/YYYY/MM/DD`) a record begun at `ms` can be filed under by a harness
/// that names the folder for the day in its own time zone: the day in UTC, the day before and
/// the day after (every zone from UTC-12 to UTC+14 falls in them).
pub fn day_folders(root: &std::path::Path, ms: u64) -> Vec<std::path::PathBuf> {
    let day = i64::try_from(ms / 86_400_000).unwrap_or(i64::MAX / 2);
    [day, day - 1, day + 1]
        .into_iter()
        .map(|days| {
            let (year, month, day) = civil_from_days(days);
            root.join(format!("{year:04}")).join(format!("{month:02}")).join(format!("{day:02}"))
        })
        .collect()
}

/// The day of the calendar `days` from the epoch is (Howard Hinnant's `civil_from_days`).
pub(crate) fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let of_era = z - era * 146_097;
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * of_year + 2) / 153;
    let day = of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Why `name` cannot be the name of a conversation of `harness`'s, where it cannot: it is to
/// be the end of a path, so it is not empty, not `.` or `..`, and has no folder in it.
pub(crate) fn plain_name(harness: &str, name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
        return Err(format!("{name:?} is not a name {harness} gives a conversation"));
    }
    Ok(())
}

/// Each line of `text` that is a JSON object, in order. A line that does not parse is left
/// out: the first may have lost its front (a read of the record's end), the last may still
/// be being written.
pub(crate) fn lines(text: &str) -> impl Iterator<Item = Value> + '_ {
    text.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).filter(Value::is_object)
}

/// An entry while its record is read. `who` is none where it is left out: it is kept so that a
/// later line that names it again finds it.
pub(crate) struct Draft {
    pub who: Option<Who>,
    pub text: String,
    pub at_ms: Option<u64>,
}

/// The entries of `drafts` that are said, in their order: none that is left out, and none
/// whose words are blank.
pub(crate) fn said(drafts: Vec<Draft>) -> Vec<Entry> {
    drafts
        .into_iter()
        // Reasoning with no words is kept: its harness kept it unreadable, and that is said.
        .filter(|draft| !draft.text.trim().is_empty() || draft.who == Some(Who::Reasoning))
        .filter_map(|draft| Some(Entry { who: draft.who?, text: draft.text, at_ms: draft.at_ms }))
        .collect()
}

/// A day's milliseconds.
const DAY_MS: i64 = 86_400_000;

/// What a record's time says, in milliseconds since the epoch, as ConsensFlow 3 reads one
/// (`cf-base`'s `time::parse`): a date (`YYYY`, `YYYY-MM`, `YYYY-MM-DD`, the day's start in
/// UTC), then a time of day (`THH:mm`, `:ss`, `.sss`) with `Z` or an offset (`+02:00`). A
/// fraction past the milliseconds is cut. None for anything else: a time of day with no offset,
/// a year written with more than four digits, a time before the epoch.
pub fn iso_ms(text: &str) -> Option<u64> {
    parse_iso_ms(text, false).and_then(|ms| u64::try_from(ms).ok())
}

/// Milliseconds since the epoch of a full RFC 3339 timestamp (`YYYY-MM-DD[T|t| ]HH:MM:SS[.fff](Z|z|+HH:MM|-HH:MM)`),
/// allowing signed pre-epoch values and clamping a leap second (`60`) to `59` (`ARCH-15`).
pub(crate) fn rfc3339_ms(text: &str) -> Option<i64> {
    parse_iso_ms(text, true)
}

fn parse_iso_ms(text: &str, strict_rfc3339: bool) -> Option<i64> {
    let mut rest = text;
    let year = digits(&mut rest, 4)?;
    let month = part(&mut rest, '-', 2);
    let day = match month {
        Some(_) => part(&mut rest, '-', 2),
        None => None,
    };
    if strict_rfc3339 && (month.is_none() || day.is_none()) {
        return None;
    }
    let (month, day) = (month.unwrap_or(1), day.unwrap_or(1));
    if !(1..=12).contains(&month) || day < 1 || day > days_in(year, month) {
        return None;
    }
    let mut of_day = 0;
    let time_after = if strict_rfc3339 { rest.strip_prefix(['T', 't', ' ']) } else { rest.strip_prefix('T') };
    if strict_rfc3339 && time_after.is_none() {
        return None;
    }
    if let Some(time) = time_after {
        rest = time;
        let hours = digits(&mut rest, 2)?;
        let minutes = part(&mut rest, ':', 2)?;
        let seconds = part(&mut rest, ':', 2);
        if strict_rfc3339 && seconds.is_none() {
            return None;
        }
        let (millis, whole) = match rest.strip_prefix('.').filter(|_| seconds.is_some()) {
            Some(fraction) => {
                let count = fraction.bytes().take_while(u8::is_ascii_digit).count();
                if count == 0 {
                    return None;
                }
                let (said, after) = fraction.split_at(count);
                rest = after;
                // The first three digits are the milliseconds; more are read and cut.
                let first: String = said.chars().chain("00".chars()).take(3).collect();
                (first.parse::<i64>().ok()?, said.bytes().all(|digit| digit == b'0'))
            }
            None => (0, true),
        };
        let raw_seconds = seconds.unwrap_or(0);
        let (seconds, max_sec) = if strict_rfc3339 && raw_seconds == 60 { (59, 60) } else { (raw_seconds, 59) };
        // The day's end is 24:00 (for non-strict ISO), and nothing past it.
        let day_ends = !strict_rfc3339 && hours == 24 && minutes == 0 && raw_seconds == 0 && whole;
        if (hours > 23 && !day_ends) || minutes > 59 || raw_seconds > max_sec {
            return None;
        }
        of_day = ((hours * 60 + minutes) * 60 + seconds) * 1000 + millis;
        let offset = match rest.as_bytes().first() {
            Some(b'Z') => {
                rest = &rest[1..];
                0
            }
            Some(b'z') if strict_rfc3339 => {
                rest = &rest[1..];
                0
            }
            Some(sign @ (b'+' | b'-')) => {
                let sign = if *sign == b'-' { -1 } else { 1 };
                rest = &rest[1..];
                let hours = digits(&mut rest, 2)?;
                let minutes = part(&mut rest, ':', 2)?;
                if hours > 23 || minutes > 59 {
                    return None;
                }
                sign * (hours * 60 + minutes) * 60_000
            }
            _ => return None,
        };
        of_day -= offset;
    }
    if !rest.is_empty() {
        return None;
    }
    Some(days_from_civil(year, month, day) * DAY_MS + of_day)
}

/// `count` digits at the start of `rest`, read, and `rest` moved past them.
fn digits(rest: &mut &str, count: usize) -> Option<i64> {
    let said = rest.get(..count)?;
    if !said.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    *rest = &rest[count..];
    said.parse().ok()
}

/// `mark` and then `count` digits at the start of `rest`, read: `rest` is left as it was where
/// they are not there.
fn part(rest: &mut &str, mark: char, count: usize) -> Option<i64> {
    let mut after = rest.strip_prefix(mark)?;
    let read = digits(&mut after, count)?;
    *rest = after;
    Some(read)
}

/// How many days `month` (from 1) of `year` has.
pub(crate) fn days_in(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The days from the epoch to a day of the calendar (Howard Hinnant's `days_from_civil`).
pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let of_era_days = of_era * 365 + of_era / 4 - of_era / 100 + of_year;
    era * 146_097 + of_era_days - 719_468
}

/// A field of a value that may be none (`value?.name`).
pub(crate) fn field<'a>(value: Option<&'a Value>, name: &str) -> Option<&'a Value> {
    value.and_then(|value| value.get(name))
}

/// A field's text, where it is text.
pub(crate) fn text_of<'a>(value: Option<&'a Value>, name: &str) -> Option<&'a str> {
    field(value, name).and_then(Value::as_str)
}

/// What a provider refused a turn for, as its harness's record says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Explicit exhaustion of a usage allowance.
    Usage,
    /// A throttle, without evidence of a spent allowance.
    Rate,
    /// The account's credit or billing: nothing but the person resets it.
    Credits,
    /// The configured model was moved, deprecated, retired, or is unavailable on this account.
    ModelUnavailable,
}

/// The refusal the last turn of a conversation ended in, read from its harness's record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub refused: Refused,
    /// What the harness wrote of it, on one line.
    pub said: String,
    /// When its line was written.
    pub at_ms: Option<u64>,
    /// When the limit resets, where the record says it.
    pub resets_at_ms: Option<u64>,
}

impl Refusal {
    /// The refusal told in `words` (with the status and the code its line has, where it has
    /// them), written at `at_ms`, as [`refused_for`] reads it: its words on one line, and a spent
    /// quota's reset where they say it ("Resets in 28h25m2s", [`resets_in_ms`]), counted from
    /// `at_ms`. None where it is no refusal.
    pub fn of(status: Option<u16>, code: Option<&str>, words: &str, at_ms: Option<u64>) -> Option<Self> {
        let refused = refused_for(status, code, words)?;
        let resets_at_ms = at_ms.filter(|_| refused == Refused::Usage).and_then(|at| resets_in_ms(words, at));
        Some(Self { refused, said: one_line(words), at_ms, resets_at_ms })
    }
}

/// The error the last turn of a conversation ended in, whatever it was (a refusal among them),
/// read from its harness's record: what the board tells of where its harness reports an error
/// and says nothing of it itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnError {
    /// What the harness wrote of it, on one line, held to [`SAID_MOST`] characters.
    pub said: String,
    /// When its line was written.
    pub at_ms: Option<u64>,
}

impl TurnError {
    /// An error told in `words`, as every reader of a record says one; none where they say
    /// nothing.
    pub fn of(words: &str, at_ms: Option<u64>) -> Option<Self> {
        let said = held(&one_spaced(words), SAID_MOST);
        (!said.is_empty()).then_some(Self { said, at_ms })
    }
}

/// What the last turn of a conversation ended in, as one walk of its harness's record reads
/// it: the refusal, where its provider refused it, and the error itself, whatever it was.
/// Each adapter's walk keeps both, and forgets both where a later turn began or the agent
/// went on.
#[derive(Debug, Default)]
pub(crate) struct TurnFailure {
    pub(crate) refusal: Option<Refusal>,
    pub(crate) error: Option<TurnError>,
}

impl TurnFailure {
    /// The turn erred, in `words`: the last error that says something stands.
    pub(crate) fn erred(&mut self, words: &str, at_ms: Option<u64>) {
        if let Some(error) = TurnError::of(words, at_ms) {
            self.error = Some(error);
        }
    }
}

/// What a refusal is, from what its line says: a status, a harness's or provider's code, and
/// its words. Credits before a quota (OpenAI's `insufficient_quota` comes as a 429 and resets with
/// nothing); then explicit usage or model evidence before a bare throttle. An offer of credit says
/// what to do, not what is spent: it counts only where nothing else is said. A refusal
/// for a moment (a 5xx, an overloaded model), a login and any other error are none of these.
pub fn refused_for(status: Option<u16>, code: Option<&str>, words: &str) -> Option<Refused> {
    let status = status.or_else(|| status_in(words));
    let code = code.map(str::to_ascii_lowercase);
    let words = words.to_ascii_lowercase();
    let coded = |codes: &[&str]| code.as_deref().is_some_and(|code| codes.contains(&code));
    let said = |phrases: &[&str]| phrases.iter().any(|phrase| words.contains(phrase));
    if coded(&["board_refused"]) || words.contains("board_refused") {
        return None;
    }
    let model_404 = (status == Some(404) || code.as_deref() == Some("not_found_error")) && words.contains("model");
    if outside_the_plan(&words) {
        Some(Refused::ModelUnavailable)
    } else if status == Some(402) || coded(&CREDIT_CODES) || said(&CREDIT_WORDS) {
        Some(Refused::Credits)
    } else if coded(&["usage_limit_exceeded"]) || said(&QUOTA_WORDS) || allowance_spent(&words) {
        Some(Refused::Usage)
    } else if coded(&MODEL_CODES) || said(&MODEL_WORDS) || model_404 {
        Some(Refused::ModelUnavailable)
    } else if status == Some(429)
        || code.as_deref().is_some_and(|code| code.starts_with("rate_limit") || code == "resource_exhausted")
        || said(&RATE_WORDS)
        || (words.contains("limit") && short_window(&words))
    {
        Some(Refused::Rate)
    } else if words.contains("buy credits") {
        Some(Refused::Credits)
    } else {
        None
    }
}

/// Grok Build's, of a model the plan leaves out ("not included in your weekly usage"), also with a
/// 402: the account's other members work on. Only where that is one clause, for "usage" is a word of
/// many errors.
fn outside_the_plan(words: &str) -> bool {
    const NEAR: usize = 60;
    words
        .split_once("not included in your ")
        .and_then(|(_, rest)| rest.split(['.', ';', '\n', ',', '(', ':']).next())
        .and_then(|clause| clause.find("usage"))
        .is_some_and(|at| at <= NEAR)
}

/// The codes of an account's credit spent or its billing refused: Muse Code's and Anthropic's
/// `billing_error`, OpenAI's `insufficient_quota`, and Codex's spend limits of an API key, a
/// project or an organization. Not Codex's `session_budget_exceeded`: that is one session's own
/// cap, not the account's.
const CREDIT_CODES: [&str; 5] = [
    "billing_error",
    "insufficient_quota",
    "api_key_spend_limit_exceeded",
    "project_spend_limit_exceeded",
    "organization_spend_limit_exceeded",
];
/// The same in a provider's words: OpenRouter's "requires more credits", Anthropic's "credit
/// balance is too low", Claude Code's monthly spend limit and spent usage credits, agy's
/// prepaid balance, Grok Build's credit limit and spending cap, and Codex's spend-limit codes written
/// in its message.
const CREDIT_WORDS: [&str; 14] = [
    "billing_error",
    "insufficient_quota",
    "requires more credits",
    "credit balance is too low",
    "insufficient credits",
    "out of credits",
    "monthly spend limit",
    "out of usage credits",
    "prepaid balance is insufficient",
    "hit the credit limit",
    "spending cap",
    "api_key_spend_limit_exceeded",
    "project_spend_limit_exceeded",
    "organization_spend_limit_exceeded",
];
const RATE_WORDS: [&str; 4] = ["rate limit", "rate_limit", "resource_exhausted", "too many requests"];

fn short_window(words: &str) -> bool {
    ["minute", "hourly", "per hour", "per-hour", "per min", "per-min"].iter().any(|unit| words.contains(unit))
}

fn allowance_spent(words: &str) -> bool {
    if words.split_once("reached your ").is_some_and(|(_, rest)| rest.contains("allowance")) {
        return true;
    }
    // Require a heading, so a sentence quoting one is not evidence of exhaustion.
    let heading = words.trim_start();
    let heading = heading.strip_prefix("api error: 429 ").or_else(|| heading.strip_prefix("429 ")).unwrap_or(heading);
    ["you've hit your ", "you’ve hit your ", "you have hit your ", "you hit your ", "hit your "]
        .into_iter()
        .find_map(|prefix| heading.strip_prefix(prefix))
        .and_then(|title| title.split_once(" limit"))
        .is_some_and(|(name, rest)| {
            !rest.starts_with(char::is_alphanumeric) && !name.contains("rate") && !short_window(name)
        })
}

/// Subscription windows and spent quota. Account spend limits take precedence.
const QUOTA_WORDS: [&str; 7] = [
    "out of extra usage",
    "usage limit",
    "individual spend limit",
    "quota exhausted",
    "quota exceeded",
    "exhausted your quota",
    "quota reached",
];
/// The codes of a moved, deprecated, or unavailable model (`TEAM-34`).
const MODEL_CODES: [&str; 3] = ["model_not_found", "model_deprecated", "model_unavailable"];
/// The same in a provider's words (`TEAM-34`).
const MODEL_WORDS: [&str; 8] = [
    "model_not_found",
    "model_deprecated",
    "model is not supported",
    "model is no longer supported",
    "model has been deprecated",
    "does not exist or you do not have access",
    "unknown model",
    "invalid model",
];

/// The most characters of what a harness wrote of a refusal or an error that are kept.
pub const SAID_MOST: usize = 300;

/// A refusal's words on one line, held to [`SAID_MOST`] characters.
pub fn one_line(words: &str) -> String {
    held(&one_spaced(words), SAID_MOST)
}

/// When a spent quota resets, where a provider's `words` say it in time from `base_ms` (when
/// they were written): "Resets in 28h25m2s", "resets in 45m", "reset in 2h 15m", "resets in
/// 1d 4h", "resets in 3 hours 5 minutes". Each part is a number and its unit (days, hours,
/// minutes, seconds), spaces or commas between them; what follows them is not read. None where
/// they say no such time, or a time of nothing.
pub fn resets_in_ms(words: &str, base_ms: u64) -> Option<u64> {
    let words = words.to_ascii_lowercase();
    words
        .match_indices("reset")
        .find_map(|(at, found)| {
            // A word of its own ("presets in 5m" says no reset).
            if words[..at].ends_with(|c: char| c.is_ascii_alphanumeric()) {
                return None;
            }
            let rest = &words[at + found.len()..];
            let rest = rest.strip_prefix('s').unwrap_or(rest);
            let rest = rest.trim_start().strip_prefix("in")?;
            rest.starts_with(char::is_whitespace).then(|| span_ms(rest)).flatten()
        })
        .map(|span| base_ms.saturating_add(span))
}

/// The time `text` says first, as parts of a number and its unit ([`resets_in_ms`]), in
/// milliseconds; none where it says none, or nothing.
fn span_ms(text: &str) -> Option<u64> {
    let mut rest = text;
    let mut total: u64 = 0;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        let Ok(count) = rest[..digits].parse::<u64>() else {
            break;
        };
        let after = rest[digits..].trim_start();
        let letters = after.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(after.len());
        let unit_ms: u64 = match &after[..letters] {
            "d" | "day" | "days" => 24 * 60 * 60 * 1000,
            "h" | "hr" | "hrs" | "hour" | "hours" => 60 * 60 * 1000,
            "m" | "min" | "mins" | "minute" | "minutes" => 60 * 1000,
            "s" | "sec" | "secs" | "second" | "seconds" => 1000,
            _ => break,
        };
        total = total.saturating_add(count.saturating_mul(unit_ms));
        rest = &after[letters..];
    }
    (total > 0).then_some(total)
}

/// The status a provider's words name near their front: "429: …", "OpenAI API error (429): …",
/// "API Error: 429 {…}", "API error 402 [request_id=…]". Only a client's or a server's error.
pub fn status_in(words: &str) -> Option<u16> {
    let start = words.find(|c: char| c.is_ascii_digit())?;
    let digits: String = words[start..].chars().take_while(char::is_ascii_digit).collect();
    let before = words[..start].trim_end().to_ascii_lowercase();
    let opens = before.is_empty() || before.ends_with('(') || before.ends_with("error") || before.ends_with("error:");
    let after = words[start + digits.len()..].chars().next();
    let alone = !after.is_some_and(char::is_alphanumeric);
    let status: u16 = digits.parse().ok().filter(|_| digits.len() == 3 && opens && alone)?;
    (400..600).contains(&status).then_some(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_call_is_its_name_and_what_was_asked_on_one_line_held_short() {
        use serde_json::json;
        let told = |name: &str, asked: Value| tool_call(name, Some(&asked));
        assert_eq!(told("Read", json!({"file_path": "/work/app/notes.txt"})), "Read file_path: /work/app/notes.txt");
        assert_eq!(
            told("Bash", json!({"command": "ls no-such-folder", "description": "List it"})),
            "Bash command: ls no-such-folder; description: List it"
        );
        // JSON a harness hands in a string is read as what it holds (Muse Code's, Codex's).
        assert_eq!(told("read_file", json!("{\"path\":\"notes.txt\"}")), "read_file path: notes.txt");
        assert_eq!(told("exec", json!("const r = await\n   tools.exec();")), "exec const r = await tools.exec();");
        assert_eq!(
            told("edit", json!({"edits": [{"oldText": "a"}], "path": "n"})),
            "edit edits: [{\"oldText\":\"a\"}]; path: n"
        );
        assert_eq!(tool_call("ls", None), "ls");
        // A field asked as nothing (Pi sends its unset options as null) is not said.
        assert_eq!(told("read", json!({"limit": null, "offset": null, "path": "notes.txt"})), "read path: notes.txt");
        assert_eq!(told("ls", json!({})), "ls");
        // What was asked is told as it was asked, a key among it too (`BFR-09`).
        assert_eq!(
            told("Bash", json!({"command": "export GITHUB_TOKEN=ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"})),
            "Bash command: export GITHUB_TOKEN=ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"
        );
        // Held short: a text (Codex's code) as a whole, a field of an object's on its own.
        let long = format!("echo {} api_key = sk-live-51HfFzKQ2vX9wT8pL3mN", "x".repeat(175));
        let held = told("exec", json!(long));
        assert_eq!(held.chars().count(), TOOL_MOST + 1, "{held}");
        assert!(held.ends_with('…') && held.starts_with(&format!("exec echo {}", "x".repeat(175))), "{held}");
        let long = format!("echo {} api_key = sk-live-51HfFzKQ2vX9wT8pL3mN", "x".repeat(55));
        let held = told("Bash", json!({ "command": long }));
        assert_eq!(held.chars().count(), "Bash ".len() + FIELD_MOST + 1, "{held}");
        assert!(held.ends_with('…') && held.starts_with(&format!("Bash command: echo {}", "x".repeat(55))), "{held}");
    }

    #[test]
    fn a_tool_call_with_a_long_field_still_says_its_short_ones_and_each_field_is_held_short() {
        use serde_json::json;
        // A file's body comes before its path by name: the path is still said, first.
        let body = "line of the file\n".repeat(40);
        let told = tool_call("Write", Some(&json!({"content": body, "file_path": "/work/app/notes.txt"})));
        assert!(told.starts_with("Write file_path: /work/app/notes.txt; content: line of the file"), "{told}");
        assert!(told.chars().count() <= TOOL_MOST + 1, "{told}");
        // Pi's edit: its path, then its edits, held short.
        let edits = json!([{"oldText": "x".repeat(300), "newText": "y"}]);
        let told = tool_call("edit", Some(&json!({"edits": edits, "path": "notes.txt"})));
        assert!(told.starts_with("edit path: notes.txt; edits: [{"), "{told}");
        assert!(told.chars().count() <= TOOL_MOST + 1, "{told}");
    }

    #[test]
    fn a_key_in_a_tool_calls_arguments_is_told_whole_in_each_shape_a_harness_writes() {
        use serde_json::json;
        for (name, asked, key) in [
            // A header in a command.
            ("Bash", json!({"command": "curl -H 'Authorization: Bearer abcdEFGH1234ijklMNOP5678qrst' https://x"}), "abcdEFGH1234ijklMNOP5678qrst"),
            // A key in a nested value, as JSON.
            ("write_config", json!({"config": {"apiKey": "AIzaSyD-abc123DEF456ghi789JKL012mno"}}), "AIzaSyD-abc123DEF456ghi789JKL012mno"),
            // Codex's code, its quotes escaped.
            (
                "exec",
                json!("const r = await tools.exec_command({cmd:\"export OPENAI_API_KEY=sk-proj-Ab12Cd34Ef56Gh78Ij90Kl12\"});"),
                "sk-proj-Ab12Cd34Ef56Gh78Ij90Kl12",
            ),
            // Muse Code's arguments, a JSON text.
            ("bash", json!("{\"command\":\"GH_TOKEN=ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8 gh pr list\"}"), "ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"),
        ] {
            let told = tool_call(name, Some(&asked));
            assert!(told.contains(key) && !told.contains("[masked]"), "{told}");
        }
    }

    #[test]
    fn qm_rate_is_distinct_from_usage() {
        use Refused::{Credits, Rate, Usage};
        assert_eq!(refused_for(None, Some("usage_limit_exceeded"), ""), Some(Usage));
        for code in ["rate_limit", "rate_limit_error", "rate_limit_exceeded", "RESOURCE_EXHAUSTED"] {
            assert_eq!(refused_for(None, Some(code), ""), Some(Rate));
            assert_eq!(refused_for(Some(429), Some(code), "Subscription quota exhausted"), Some(Usage));
            assert_eq!(refused_for(Some(429), Some(code), "Usage limit reached: out of credits"), Some(Credits));
        }
        for words in [
            "429 Too Many Requests",
            "RESOURCE_EXHAUSTED",
            "Rate limit exceeded",
            "You've hit your hourly request limit",
            "You've hit your requests per minute limit",
            "You've hit your rate limit",
            "You’ve hit your per-hour limit",
        ] {
            assert_eq!(refused_for(None, None, words), Some(Rate), "{words}");
        }
        for words in ["You've hit your monthly limit", "You've reached your monthly allowance", "Quota exhausted"] {
            assert_eq!(refused_for(None, None, words), Some(Usage), "{words}");
        }
        for words in [
            "",
            "Connection refused",
            "CF4 board unavailable",
            "[BOARD_REFUSED] Usage limit reached",
            "Check your allowance",
            "You've reached your destination",
            "Retrying in 2 minutes",
        ] {
            assert_eq!(refused_for(None, None, words), None, "{words}");
        }
        let rate = Refusal::of(Some(429), None, "Too many requests. Resets in 2h.", Some(1)).unwrap();
        assert_eq!((rate.refused, rate.resets_at_ms), (Rate, None));
    }

    #[test]
    fn a_refusal_is_credits_usage_rate_or_unavailable_model_and_nothing_else_is() {
        use Refused::{Credits, ModelUnavailable, Rate, Usage};
        /// A refusal's status, its code, its words, and what it is.
        type Case<'a> = (Option<u16>, Option<&'a str>, &'a str, Option<Refused>);
        let cases: &[Case<'_>] = &[
            // A throttle alone says nothing of allowance exhaustion.
            (Some(429), None, "Too Many Requests", Some(Rate)),
            (None, Some("rate_limit"), "", Some(Rate)),
            (None, Some("usage_limit_exceeded"), "You've hit your usage limit.", Some(Usage)),
            (None, Some("rate_limit_exceeded"), "", Some(Rate)),
            (None, None, "429: Rate limit reached for gpt-5 on tokens per min", Some(Rate)),
            (None, None, "OpenAI API error (429): slow down", Some(Rate)),
            (None, None, "You're out of extra usage. Add more at claude.ai/settings/usage", Some(Usage)),
            (None, None, "Claude AI usage limit reached|1793640000", Some(Usage)),
            // Claude Code's five-hour spend limit resets with time; its monthly one does not.
            (None, None, "You've hit your individual spend limit · resets 4:20pm (Europe/Bucharest)", Some(Usage)),
            (None, None, "You've reached your monthly spend limit (individual spend limit set by your admin)", Some(Credits)),
            // The account's credit: nothing resets it.
            (Some(402), None, "Payment Required", Some(Credits)),
            (Some(429), Some("insufficient_quota"), "You exceeded your current quota", Some(Credits)),
            (None, None, "API error 402 [request_id=x]: Billing verification failed. (billing_error)", Some(Credits)),
            (None, None, "This request requires more credits, or fewer max_tokens.", Some(Credits)),
            (None, None, "Your credit balance is too low to access the Anthropic API.", Some(Credits)),
            // Claude Code's spend limit and its usage credits, agy's prepaid balance, Codex's
            // spend limits by code and in its words.
            (None, None, "You've reached your monthly spend limit. Raise it in your settings.", Some(Credits)),
            (None, None, "You're out of usage credits.", Some(Credits)),
            (None, None, "Your prepaid balance is insufficient to complete this request.", Some(Credits)),
            (None, Some("api_key_spend_limit_exceeded"), "Spend limit reached.", Some(Credits)),
            (None, Some("project_spend_limit_exceeded"), "", Some(Credits)),
            (None, Some("organization_spend_limit_exceeded"), "", Some(Credits)),
            (None, None, "error: project_spend_limit_exceeded", Some(Credits)),
            // agy's spent quota resets with time.
            (None, None, "You have exhausted your quota on this model.", Some(Usage)),
            (
                None,
                None,
                "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 28h25m2s.",
                Some(Usage),
            ),
            // The account's credit is read first, words of a quota among it or not.
            (None, None, "insufficient_quota: quota reached", Some(Credits)),
            (None, None, "Monthly spend limit: quota reached for this billing period.", Some(Credits)),
            // One Codex session's own budget is no account's limit: neither credit nor quota.
            (None, Some("session_budget_exceeded"), "This session has exceeded its budget.", None),
            (None, None, "session_budget_exceeded: the session's budget is spent", None),
            // A moved, deprecated, or unavailable model (`TEAM-34`).
            (Some(404), Some("model_not_found"), "The model `gpt-4o-old` does not exist", Some(ModelUnavailable)),
            (
                None,
                Some("not_found_error"),
                "model: claude-3-5-sonnet-20240620",
                Some(ModelUnavailable),
            ),
            (
                None,
                None,
                "API Error: 404 {\"type\":\"error\",\"error\":{\"type\":\"not_found_error\",\"message\":\"model: claude-old\"}}",
                Some(ModelUnavailable),
            ),
            (
                Some(404),
                None,
                "models/gemini-1.5-pro is not found for API version v1beta",
                Some(ModelUnavailable),
            ),
            (None, Some("model_deprecated"), "Model retired", Some(ModelUnavailable)),
            (None, None, "The selected model is no longer supported on this endpoint.", Some(ModelUnavailable)),
            (None, None, "Unknown model: openai/gpt-removed", Some(ModelUnavailable)),
            // Grok Build's, of a model its plan leaves out, as its terminal says it (whatever the
            // status) and as its provider does. Credit alone to buy is the account's.
            (
                None,
                None,
                "Example is not included in your weekly usage: Buy credits or switch to a Grok model to continue.",
                Some(ModelUnavailable),
            ),
            (
                None,
                None,
                "Request failed (402): Example is not included in your weekly usage: Buy credits or switch to a Grok model to continue.",
                Some(ModelUnavailable),
            ),
            (
                Some(402),
                None,
                "usage_pricing_required: {\"title\": \"Example is not included in your weekly usage\"}",
                Some(ModelUnavailable),
            ),
            (None, None, "You have no credits left. Buy credits to continue.", Some(Credits)),
            (None, None, "You've hit the credit limit for your plan.", Some(Credits)),
            (None, None, "You've hit your spending cap.", Some(Credits)),
            (None, None, "You hit your weekly limit.", Some(Usage)),
            // What is spent, and not the credit offered in its place.
            (None, None, "You hit your weekly limit: Buy credits or upgrade to continue.", Some(Usage)),
            (None, None, "You've hit your weekly limit. Buy credits or wait until Monday.", Some(Usage)),
            (None, None, "You've hit your usage limit. Buy credits to continue. Resets in 3h.", Some(Usage)),
            (None, None, "Unknown model: example. Buy credits to use others.", Some(ModelUnavailable)),
            (None, None, "Rate limit reached. Buy credits for a higher one.", Some(Rate)),
            // Neither: a refusal for a moment, a login, a non-model 404, a bad request, and words
            // that only mention a limit.
            (Some(404), None, "File not found on server", None),
            (None, None, "src/a.rs is not included in your tsconfig. Usage: tsc [options]", None),
            (None, None, "not included in your tsconfig, usage: tsc [options]", None),
            (None, None, "not included in your tsconfig (usage: tsc [options])", None),
            (None, None, "not included in your build: see usage below", None),
            (None, None, "Tool failed: CPU usage high; module not included in your build", None),
            (
                None,
                None,
                "The module is not included in your build of the tools that this project installs for itself, see its usage",
                None,
            ),
            (Some(404), Some("not_found_error"), "endpoint /v1/batches/123 not found", None),
            (Some(529), Some("overloaded_error"), "Overloaded", None),
            (None, Some("server_overloaded"), "Selected model is at capacity.", None),
            (None, None, "503 Service Unavailable", None),
            (Some(401), Some("authentication_error"), "invalid x-api-key", None),
            (Some(400), Some("invalid_request_error"), "max_tokens: 900000 > 128000", None),
            (None, None, "The tool output was cut at the length limit", None),
        ];
        for (status, code, words, want) in cases {
            assert_eq!(refused_for(*status, *code, words), *want, "{status:?} {code:?} {words:?}");
        }
    }

    #[test]
    fn a_quotas_reset_is_read_from_the_time_its_words_say_it_resets_in() {
        const S: u64 = 1000;
        const M: u64 = 60 * S;
        const H: u64 = 60 * M;
        const D: u64 = 24 * H;
        let base = 1_796_085_000_000;
        let agy =
            "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 28h25m2s.";
        assert_eq!(resets_in_ms(agy, base), Some(base + 28 * H + 25 * M + 2 * S));
        assert_eq!(resets_in_ms(agy, base), Some(base + 102_302_000));
        for (words, span) in [
            ("Resets in 34h13m19s", 34 * H + 13 * M + 19 * S),
            ("quota spent; resets in 45m", 45 * M),
            ("RESETS IN 2h 15m.", 2 * H + 15 * M),
            ("resets in 1d 4h", D + 4 * H),
            ("Your limit will reset in 90s", 90 * S),
            ("resets in 3 hours, 5 minutes, then try again", 3 * H + 5 * M),
            // The first time said is read; what follows it is not.
            ("resets in 10m (or resets in 2h)", 10 * M),
            // "reset" said with no time after it, then a time: the time is read.
            ("Reset pending. Resets in 5m", 5 * M),
        ] {
            assert_eq!(resets_in_ms(words, base), Some(base + span), "{words}");
        }
        for words in [
            // No time, a time of nothing, words that are no time, or a unit no part of which is.
            "Individual quota reached. Please upgrade your subscription.",
            "Resets in 0s",
            "resets in a while",
            "resets in 3 months",
            "resets in",
            "resets inside 5m",
            "presets in 5m",
            "",
        ] {
            assert_eq!(resets_in_ms(words, base), None, "{words}");
        }
        // Held at the clock's end, not wrapped round it.
        assert_eq!(resets_in_ms("resets in 99999999999999999999d", base), None);
        assert_eq!(resets_in_ms("resets in 9999999999999999d", base), Some(u64::MAX));
    }

    #[test]
    fn a_refusal_of_words_says_a_quotas_reset_from_when_they_were_written_and_nothing_else_does() {
        let base = 1_796_085_000_000;
        let agy =
            "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 28h25m2s.";
        let quota = Refusal::of(None, None, agy, Some(base)).expect("a quota refusal");
        assert_eq!(quota.refused, Refused::Usage);
        assert_eq!(quota.said, agy);
        assert_eq!((quota.at_ms, quota.resets_at_ms), (Some(base), Some(base + 102_302_000)));
        // Not known when they were written: no reset said.
        assert_eq!(Refusal::of(None, None, agy, None).and_then(|r| r.resets_at_ms), None);
        // A credit spent is no quota that resets, whatever its words say.
        let credits = Refusal::of(Some(402), None, "Payment required. Resets in 2h.", Some(base)).unwrap();
        assert_eq!((credits.refused, credits.resets_at_ms), (Refused::Credits, None));
        assert_eq!(Refusal::of(None, None, "upstream 500. Resets in 2h.", Some(base)), None);
    }

    #[test]
    fn a_uuidv7s_time_gives_the_day_folders_around_it_in_utc() {
        use std::path::{Path, PathBuf};
        let id = |ms: u64| format!("{:08x}-{:04x}-7abc-8000-0123456789ab", ms >> 16, ms & 0xffff);
        let root = Path::new("/s");
        let day = |y: &str, m: &str, d: &str| -> PathBuf { root.join(y).join(m).join(d) };
        // 2026-12-01T00:30:00Z: just past UTC midnight, the day before is a month and a day back.
        let ms = 1_796_085_000_000;
        assert_eq!(iso_ms("2026-12-01T00:30:00Z"), Some(ms));
        assert_eq!(uuidv7_ms(&id(ms)), Some(ms));
        assert_eq!(day_folders(root, ms), [day("2026", "12", "01"), day("2026", "11", "30"), day("2026", "12", "02")]);
        // The year's last day: the next is the next year's first.
        let eve = iso_ms("2026-12-31T23:59:59Z").unwrap();
        assert_eq!(day_folders(root, eve), [day("2026", "12", "31"), day("2026", "12", "30"), day("2027", "01", "01")]);
        // A leap day.
        let leap = iso_ms("2028-02-29T12:00:00Z").unwrap();
        assert_eq!(day_folders(root, leap)[0], day("2028", "02", "29"));
        assert_eq!(day_folders(root, 0), [day("1970", "01", "01"), day("1969", "12", "31"), day("1970", "01", "02")]);
        // A UUIDv4 and noise are none.
        assert_eq!(uuidv7_ms("0d6f4f3e-1111-4222-8333-444455556666"), None);
        assert_eq!(uuidv7_ms("not-a-uuid"), None);
    }

    #[test]
    fn a_status_is_read_only_near_the_words_front_and_only_as_an_error() {
        assert_eq!(status_in("429: slow down"), Some(429));
        assert_eq!(status_in("OpenAI API error (429): slow down"), Some(429));
        assert_eq!(status_in("API Error: 429 {\"type\":\"error\"}"), Some(429));
        assert_eq!(status_in("API error 402 [request_id=x]: Billing"), Some(402));
        assert_eq!(status_in("Request 200 went through"), None);
        assert_eq!(status_in("Wrote 429 lines to the file, then the request failed with a timeout"), None);
        assert_eq!(status_in("no status here"), None);
    }

    #[test]
    fn a_time_is_read_as_the_harnesses_write_it() {
        // Codex's line and its own count of the same instant, side by side in its rollout.
        assert_eq!(iso_ms("2026-11-02T08:59:09.122Z"), Some(1_793_609_949_122));
        assert_eq!(iso_ms("2026-11-02T08:05:54.992Z"), Some(1_793_606_754_992));
        // An offset, seconds with no fraction, a fraction past the milliseconds.
        assert_eq!(iso_ms("2026-11-02T10:59:09.122+02:00"), Some(1_793_609_949_122));
        assert_eq!(iso_ms("2026-11-02T08:59:09Z"), Some(1_793_609_949_000));
        assert_eq!(iso_ms("2026-11-02T08:59:09.1229999Z"), Some(1_793_609_949_122));
        assert_eq!(iso_ms("2026-11-02T08:59Z"), Some(1_793_609_940_000));
        // A date alone is the day's start in UTC.
        assert_eq!(iso_ms("1970-01-02"), Some(86_400_000));
        assert_eq!(iso_ms("2024-02-29T00:00:00.000Z"), Some(1_709_164_800_000));
        // The day's end is 24:00.
        assert_eq!(iso_ms("1970-01-01T24:00:00Z"), Some(86_400_000));
    }

    #[test]
    fn what_is_no_time_reads_as_none() {
        for text in [
            "",
            "yesterday",
            "2026-11-02 08:59:09Z",
            "2026-11-02T08:59:09",
            "2026-11-02T08:59:09.Z",
            "2026-13-01T00:00:00Z",
            "2026-02-29T00:00:00Z",
            "2026-11-02T24:00:01Z",
            "2026-11-02T08:60:00Z",
            "2026-11-02T08:59:09Zx",
            "2026-11-02T08:59:09+0200",
            "1969-12-31T23:59:59Z",
        ] {
            assert_eq!(iso_ms(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_line_that_does_not_parse_is_left_out_the_first_and_the_last_among_them() {
        let text = "e\":\"cut\"}\n{\"a\":1}\n\n[1]\n{\"b\":2}\r\n{\"c\":";
        let read: Vec<Value> = lines(text).collect();
        assert_eq!(read, [serde_json::json!({"a": 1}), serde_json::json!({"b": 2})]);
    }

    #[test]
    fn only_entries_that_are_said_and_say_something_are_kept_in_their_order() {
        let draft = |who, text: &str, at_ms| Draft { who, text: text.to_owned(), at_ms };
        let kept = said(vec![
            draft(Some(Who::Person), "go", Some(1)),
            draft(None, "the harness's own", Some(2)),
            draft(Some(Who::Agent), " \n\t", Some(3)),
            draft(Some(Who::Agent), "done", None),
            draft(Some(Who::Summary), "so far", Some(5)),
        ]);
        assert_eq!(
            kept,
            [
                Entry { who: Who::Person, text: "go".to_owned(), at_ms: Some(1) },
                Entry { who: Who::Agent, text: "done".to_owned(), at_ms: None },
                Entry { who: Who::Summary, text: "so far".to_owned(), at_ms: Some(5) },
            ]
        );
    }

    #[test]
    fn a_turns_error_is_said_on_one_line_as_it_was_held_short_and_none_says_nothing() {
        let read = TurnError::of("API Error: 500\n  internal  error", Some(7)).unwrap();
        assert_eq!(read, TurnError { said: "API Error: 500 internal error".to_owned(), at_ms: Some(7) });
        // A key among its words is told as it is (`BFR-09`).
        assert_eq!(
            TurnError::of("Bad key: api_key = sk-live-51HfFzKQ2vX9wT8pL3mN", None).unwrap().said,
            "Bad key: api_key = sk-live-51HfFzKQ2vX9wT8pL3mN"
        );
        // Held short where the hold falls, `…` after it.
        let long = format!("{}api_key = sk-live-51HfFzKQ2vX9wT8pL3mN", "x ".repeat((SAID_MOST - 20) / 2));
        let said = TurnError::of(&long, None).unwrap().said;
        assert_eq!(said, format!("{}…", &long[..SAID_MOST]));
        for nothing in ["", "  \n\t "] {
            assert_eq!(TurnError::of(nothing, None), None, "{nothing:?}");
        }
        // The last error of a turn that says something stands.
        let mut failure = TurnFailure::default();
        failure.erred("first", Some(1));
        failure.erred(" ", Some(2));
        assert_eq!(failure.error.map(|error| (error.said, error.at_ms)), Some(("first".to_owned(), Some(1))));
    }

    #[test]
    fn a_refusals_words_are_said_on_one_line_as_they_were_and_held_short() {
        assert_eq!(
            one_line("Bad key:\n  api_key = sk-live-51HfFzKQ2vX9wT8pL3mN"),
            "Bad key: api_key = sk-live-51HfFzKQ2vX9wT8pL3mN"
        );
        let long = format!("{}api_key = sk-live-51HfFzKQ2vX9wT8pL3mN", "x ".repeat((SAID_MOST - 20) / 2));
        let said = one_line(&long);
        assert_eq!(said, format!("{}…", &long[..SAID_MOST]));
        // Words held short and read again are as they were.
        assert_eq!(one_line(&said), said);
    }

    #[test]
    fn a_name_with_a_folder_in_it_or_none_at_all_is_no_conversations_name() {
        assert_eq!(plain_name("Pi", "0d6f4f3e-1111-4222-8333-444455556666"), Ok(()));
        for name in ["", ".", "..", "a/b", "a\\b", "../x"] {
            assert!(plain_name("Pi", name).unwrap_err().contains("Pi"), "{name:?}");
        }
    }
}

#[cfg(test)]
mod last_used_times {
    use crate::Harness;

    /// A reopen keeps the person's own /model only from what the record says since the last
    /// launch, by the time on its line: each reader gives that time from its harness's record.
    #[test]
    fn each_harnesss_last_used_model_carries_its_lines_time() {
        for (harness, record) in [
            (&crate::claude::Claude as &dyn Harness, include_str!("../tests/fixtures/records/claude.jsonl")),
            (&crate::codex::Codex, include_str!("../tests/fixtures/records/codex-cut.jsonl")),
            (&crate::pi::Pi, include_str!("../tests/fixtures/records/pi.jsonl")),
            (&crate::muse::Muse, include_str!("../tests/fixtures/records/muse-launch-model-restored.jsonl")),
        ] {
            let used = harness.record_last_used(record);
            assert!(used.as_ref().is_some_and(|used| used.at_ms.is_some()), "{}: {used:?}", harness.id());
        }
    }
}
