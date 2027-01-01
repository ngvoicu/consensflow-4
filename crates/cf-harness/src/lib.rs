//! One module per harness.
//!
//! An adapter turns "start this member here" into the exact program, arguments, environment and
//! files of one launch, and says how a message gets in and how the harness's status is to be
//! read. Everything an adapter passes is added for the one launch: none of the person's own
//! harness settings are written. As ConsensFlow 3 does, so that no team member stops at a
//! question nobody watches, each launch trusts the project's folder where the harness lets a
//! launch say so (Codex, Pi, Devin, Muse Code, agy, Grok Build), and starts the harness in its own mode for
//! acting without asking first (all but Pi, which asks nothing). Always: ConsensFlow 4 has no
//! "ask before acting", and a member's own argument that would make it ask, or undo the
//! folder's trust, is dropped before the launch ([`pick::PickFlags::fixed`]).

use std::path::{Path, PathBuf};
use std::sync::Arc;

mod access;
pub mod agy;
pub mod capabilities;
pub mod claude;
pub mod codex;
pub mod devin;
mod external_session;
pub mod grok;
mod hook;
pub mod models;
pub mod muse;
mod own_read;
pub mod pi;
pub mod pick;
pub mod quota;
pub mod record;
pub mod scan;
pub mod session_role;
mod shell_line;

pub use access::{AccessProbe, AccessRequest};
pub use agy::Agy;
pub use claude::Claude;
pub use codex::Codex;
pub use devin::Devin;
pub use external_session::validate_external_session_id;
pub use grok::Grok;
pub use muse::Muse;
pub use own_read::OwnRead;
pub use pi::Pi;

/// Every harness there is an adapter for.
pub fn all() -> Vec<Arc<dyn Harness>> {
    vec![
        Arc::new(Claude),
        Arc::new(Codex),
        Arc::new(Pi),
        Arc::new(Devin),
        Arc::new(Muse),
        Arc::new(Agy),
        Arc::new(Grok),
    ]
}

/// Looks up a built-in harness adapter by its short id.
pub fn by_id(id: &str) -> Option<Arc<dyn Harness>> {
    all().into_iter().find(|h| h.id() == id)
}

/// Static metadata for every built-in harness adapter (`ARCH-13`).
pub fn all_meta() -> Vec<HarnessMeta> {
    all().into_iter().map(|h| h.meta()).collect()
}

/// Resolves a discovered harness launcher (such as Muse Code's `muse` / `muse.cmd`) to its
/// pinned native binary when the adapter defines one, otherwise returns `found` unchanged; why
/// not where the adapter refuses what it found (Muse Code's bare Windows batch launcher)
/// (`ARCH-13`).
pub fn resolve_executable(program: &str, found: PathBuf) -> Result<PathBuf, String> {
    match all().into_iter().find(|h| h.program() == program || h.id() == program) {
        Some(h) => h.resolve_executable(found),
        None => Ok(found),
    }
}

/// Pure environment lookup implemented by the host so `cf-harness` stays pure
/// without ever reading `std::env` directly (`ARCH-13`).
pub trait EnvLookup {
    fn path(&self, name: &str) -> Option<PathBuf>;
}

impl<F: Fn(&str) -> Option<PathBuf>> EnvLookup for F {
    fn path(&self, name: &str) -> Option<PathBuf> {
        self(name)
    }
}

struct NoEnv;

impl EnvLookup for NoEnv {
    fn path(&self, _name: &str) -> Option<PathBuf> {
        None
    }
}

/// Pure environment view handed to adapters by the host (`ARCH-13`).
#[derive(Clone, Copy)]
pub struct HostEnv<'a> {
    pub home: &'a Path,
    lookup: &'a dyn EnvLookup,
    windows: bool,
}

impl std::fmt::Debug for HostEnv<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostEnv").field("home", &self.home).field("windows", &self.windows).finish()
    }
}

impl<'a> HostEnv<'a> {
    pub fn new(home: &'a Path, lookup: &'a dyn EnvLookup) -> Self {
        Self { home, lookup, windows: cfg!(windows) }
    }

    pub fn empty(home: &'a Path) -> Self {
        Self { home, lookup: &NoEnv, windows: cfg!(windows) }
    }

    #[must_use]
    pub fn with_windows(mut self, windows: bool) -> Self {
        self.windows = windows;
        self
    }

    pub fn path(&self, name: &str) -> Option<PathBuf> {
        self.lookup.path(name)
    }

    pub fn text(&self, name: &str) -> Option<String> {
        self.lookup.path(name).and_then(|p| p.into_os_string().into_string().ok()).filter(|v| !v.is_empty())
    }

    pub fn config_home(&self) -> PathBuf {
        self.path("XDG_CONFIG_HOME").unwrap_or_else(|| self.home.join(".config"))
    }

    pub fn data_home(&self) -> PathBuf {
        self.path("XDG_DATA_HOME").unwrap_or_else(|| self.home.join(".local").join("share"))
    }

    /// On Windows, `USERPROFILE` where set, else `home`; on other OSes, `home`.
    pub fn profile_or_home(&self) -> PathBuf {
        if self.windows {
            self.path("USERPROFILE").unwrap_or_else(|| self.home.to_path_buf())
        } else {
            self.home.to_path_buf()
        }
    }
}

/// Static capabilities owned by each harness adapter (`ARCH-13`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HarnessCapabilities {
    /// Whether it draws with an image generation of its own: what an Image Designer needs.
    pub can_generate_images: bool,
    /// Whether this harness supports native video generation for the Video Designer.
    pub can_generate_videos: bool,
    pub supports_mcp: bool,
}

/// Installer search locations owned by each harness adapter (`ARCH-13`), eliminating hardcoded
/// per-harness tables in `cf-host/src/found.rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InstallPaths {
    /// Folders under `$HOME` searched when the program isn't on PATH.
    pub home_dirs: &'static [&'static [&'static str]],
    /// Folder under `%LOCALAPPDATA%` on Windows.
    pub windows_local_dir: Option<&'static [&'static str]>,
    /// Optional managed-install `(env_var, default_rel_under_home)` whose `bin/` subdir is searched last.
    pub managed_bin_env: Option<(&'static str, &'static [&'static str])>,
}

/// Complete declarative metadata for one harness zone (`ARCH-13`). The variables a harness's
/// own session sets, which no terminal is handed, are listed once, in
/// `cf_panes::session_variables`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HarnessMeta {
    pub id: &'static str,
    pub display_name: &'static str,
    pub program: &'static str,
    pub capabilities: HarnessCapabilities,
    pub install: InstallPaths,
    /// Whether the harness asks, once, whether to trust a folder it has not run in, and no
    /// launch can say so for it (Claude Code): the person is told of that question.
    pub asks_folder_trust: bool,
    /// The arguments [`HarnessMeta::program`] signs in with, run in a terminal of its own.
    /// None where the harness signs in from its own screen as it starts (Pi's `auth login`
    /// asks for a provider; agy has no command for it).
    pub login_args: &'static [&'static str],
}

/// The board's MCP server, added beside the person's own servers for one launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// The person's own settings for a harness whose only way to add a hook or an instruction for
/// one run replaces them for that run (Codex's `developer_instructions`, Muse Code's `-c hooks`),
/// or the file a member's own `--settings` names (Claude Code, agy): the launch carries them
/// along. Read by the host at each launch ([`Harness::own_settings`]), never written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnSettings<'a> {
    /// The harness keeps none, or the person has none.
    None,
    /// What the person's settings file holds.
    Read(&'a str),
    /// The file is there and could not be read (or is past what is read of one): nothing of
    /// the person's is replaced.
    Unread,
}

/// A member's own `--settings` of a launch, for a harness that reads one, the last (Claude Code,
/// agy): the settings themselves, as JSON, or the path of their file. The last is taken out of
/// `own_args`, all of them going (`PickFlags::merged`); the rest stay in their order.
pub(crate) fn own_settings_arg(flags: &pick::PickFlags, own_args: &[String]) -> (Option<String>, Vec<String>) {
    let (taken, rest) = pick::take_out(flags, &flags.merged, own_args);
    (taken.into_iter().filter_map(|option| option.value).next_back(), rest)
}

/// The file a member's own `--settings` names ([`own_settings_arg`]), for the host to read
/// ([`Harness::own_settings`]); none where they are given as JSON.
pub(crate) fn own_settings_file(flags: &pick::PickFlags, own_args: &[String]) -> Option<PathBuf> {
    own_settings_arg(flags, own_args).0.filter(|value| !is_json_object(value)).map(PathBuf::from)
}

fn is_json_object(value: &str) -> bool {
    value.trim_start().starts_with('{')
}

/// A member's own `--settings` ([`own_settings_arg`]) as the object they are: the value itself,
/// or its file as the host read it. None where they cannot be read as one: the launch's own
/// then stand alone, and theirs are not passed on, as a harness would read them in place of
/// the launch's.
pub(crate) fn own_settings_object(
    value: &str,
    file: OwnSettings<'_>,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let text = match file {
        _ if is_json_object(value) => value,
        OwnSettings::Read(text) => text,
        OwnSettings::None | OwnSettings::Unread => return None,
    };
    match serde_json::from_str(text).ok()? {
        serde_json::Value::Object(settings) => Some(settings),
        _ => None,
    }
}

/// What the host asks an adapter to launch.
#[derive(Debug, Clone)]
pub struct MemberLaunch<'a> {
    /// The model as `--model` takes it: picked from the harness's list (Devin's with its effort
    /// in it); the harness's own when none.
    pub model: Option<&'a str>,
    /// The effort its model was picked at, in the harness's own words; the harness's own when
    /// none. Each adapter passes it as its harness takes one for a single run.
    pub effort: Option<&'a str>,
    /// The person's own arguments for this member, passed on as they are, but for what the
    /// adapter sets itself ([`Harness::drop_fixed`]); what it merges with its own
    /// ([`pick::PickFlags::merged`]) it takes up. Codex's board-only question setting follows the
    /// member's options so their own setting cannot override it.
    pub args: &'a [String],
    /// Where the pane runs, with no symbolic link in it: a harness that is told which folder
    /// to trust compares the folder as it resolves it.
    pub cwd: &'a Path,
    /// A folder the host made for this one launch. The adapter's files go here.
    pub launch_dir: &'a Path,
    /// The `cf4` program, for a hook of the harness's own to run: it leaves what the agent
    /// said in a file, and talks to nobody.
    pub cf4: &'a Path,
    /// Settings that must reach the commands the agent itself runs. Each adapter hands them
    /// over the way its harness needs.
    pub agent_env: &'a [(String, String)],
    pub mcp: Option<&'a McpServer>,
    /// What the agent is told about its place on the board, added to the harness's own
    /// instructions for this launch.
    pub role_brief: &'a str,
    /// Whether this member must ask its delegator on the board. Where the harness supports
    /// it, withhold native question tools for this launch.
    pub board_only_ask: bool,
    /// Leave native memory to the harness only on opted-in hosts and never on blind tasks.
    pub native_memory_enabled: bool,
    /// The person's own settings the launch carries along, for an adapter that names a file
    /// ([`Harness::own_settings`]).
    pub own_settings: OwnSettings<'a>,
    /// The settings file the harness itself reads for every session of the person's, as the host
    /// read it at this launch ([`Harness::global_settings`]): what it says the launch does not say
    /// over. Never written.
    pub global_settings: OwnSettings<'a>,
    /// The conversation this launch is to be in. `None` when the host adds none: the member's
    /// own arguments name one.
    pub conversation: Option<Conversation<'a>>,
    /// Whether the resolved harness executable is a Windows `.cmd`/`.bat` batch shim (`A2-05`).
    /// Under a batch shim, `Codex` omits its multi-KB CLI brief (avoiding `cmd.exe`'s 8,191-char
    /// limit and `<`/`|` metacharacter hazard) and returns `briefed: false` so the board delivers
    /// `role_brief` safely on first inbox read. Claude Code is handed its role in a file, whose
    /// path alone is on the command line, and is briefed either way.
    pub via_batch_shim: bool,
    /// Whether the terminal is a standing one of the Chief's or Counsel's: a hook of its turns then
    /// tells them what changed of the team and of the user's rules as each starts (`cf4 session-role
    /// --turn`, `BCC-05`), beside the one of every terminal, which says after a tool call how many
    /// messages wait (`--mid-turn`). Neither asks the board anything between turns.
    pub pre_turn: bool,
    /// The line that has the Chief or Counsel read its role, where nothing in the launch's
    /// conversation told it yet. A launch that is not briefed gives it to the harness as its
    /// initial prompt, which runs ahead of whatever the person types ([`LaunchSpec::starts_on`]).
    pub role_boot: Option<&'a str>,
    /// The line that has the agent read its inbox, where something waits for it there as its terminal
    /// starts. Codex is started on it, briefed or not: nothing may be typed into its terminal once the
    /// person has had a hand in it, and what it asks as it starts has them do so first (`CID-I1`).
    pub waiting: Option<&'a str>,
}

/// What the person is told of a launch that cannot have the board's hooks ([`Harness::launch_warning`]):
/// `why`, a sentence with what to do about it, and what the terminal goes without.
pub(crate) fn without_hooks(why: &str) -> String {
    format!(
        "This terminal runs without ConsensFlow's hooks, so changes to its rules and its team reach it only when it \
         reads its board inbox. {why}"
    )
}

/// The most bytes a launch's command line may take with a role brief on it. Windows'
/// `CreateProcess` takes 32,767 characters and POSIX `ARG_MAX` far more: half of Windows' bound
/// leaves room for its quoting of `"` and `\`, the person's own flags and long paths (`A2-05`).
/// A launch whose brief would pass it leaves the brief off and is not briefed: the board gives
/// the brief with the first inbox instead.
pub const ARGV_SAFE_BOUND: usize = 16_384;

/// The bytes `program` and `args` take on a command line, each word with the space or NUL after it.
pub fn argv_bytes(program: &str, args: &[String]) -> usize {
    program.len() + 1 + args.iter().map(|arg| arg.len() + 1).sum::<usize>()
}

/// Whether `program` resolves to a Windows batch shim (`.cmd` or `.bat`, case-insensitive).
pub fn is_batch_shim(program: &Path) -> bool {
    program
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

/// The conversation a launch is to be in, so that a member comes back to its own: the Chief
/// to the Chief's, a worker to its task's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conversation<'a> {
    /// A first launch. `name` is one the host made (a UUID), for a harness that lets its
    /// conversation be named as it starts.
    New { name: &'a str },
    /// The conversation of an earlier launch, by the name it is known by.
    TakeUp { name: &'a str },
    /// A Pi session whose exact existing JSONL path was resolved by the host. Use the
    /// validated UTF-8 locator verbatim, without a lossy filesystem path conversion.
    TakeUpFile { name: &'a str, path: &'a str },
}

/// How the host knows what this launch's conversation is called, to take it up later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Named {
    /// It is not kept: the adapter knows no way to take this harness's conversation up
    /// that adds to the person's own setup and switches nothing off, or the host asked for
    /// none. Each start is then a new conversation.
    #[default]
    NotKept,
    /// By the name the launch was given: the harness was started on it, or took it up.
    AsAsked,
    /// By what the harness itself calls the session, which the board hears with the
    /// agent's own calls (Codex's thread, handed to the agent's commands and to the
    /// board's tools). Known from the agent's first call on; kept when it is heard.
    FromTheAgent,
    /// By what the harness's own record of this terminal says ([`Harness::record_names`]):
    /// Devin writes the conversation it is in, under its id, to the file the launch names, and
    /// writes it again at each turn's end for whichever conversation it is in then. Read at each
    /// turn's end, so one begun anew in its terminal (`/new`) is followed; kept when it is read.
    FromItsRecord,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchFile {
    pub path: PathBuf,
    pub contents: String,
}

impl LaunchFile {
    /// `role.md` of the launch in `launch_dir`: the role text as it is.
    pub(crate) fn role(launch_dir: &Path, brief: &str) -> Self {
        Self { path: launch_dir.join("role.md"), contents: brief.to_owned() }
    }
}

/// How the board's one line gets into the harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryDoor {
    /// Typed into the terminal, then Enter after a pause.
    TypedLine { enter_after_ms: u64 },
    /// Written to this file, which the harness's own extension hands in. Nothing is typed, so
    /// a half-written message in the prompt is left as it is.
    File { path: PathBuf },
    /// Handed in by a command of the harness's own, which the host runs once this run has proven
    /// its live root conversation: `{session}` and `{line}` in `args` are filled in. Nothing is
    /// typed then. The line is typed only as the run's first line before any key of the person's
    /// has reached the terminal and while no unresolved reminder stands (`CID-04`, `CID-07`).
    Command {
        program: String,
        args: Vec<String>,
        enter_after_ms: u64,
        /// How long the harness may take to start the turn after the command has ended.
        taken_within_ms: u64,
    },
}

/// How the harness's status is read. The adapters use OSC 7501. What differs
/// is how long a harness must stay idle before it is taken to be idle, and how long its first
/// turn may take to begin. Where a harness sends none of its own on a system (Muse Code on
/// Windows), the host follows its status in its record instead, until it sends one
/// ([`Harness::status_in_record`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusSource {
    pub settle_ms: u64,
    /// How long after the board's first Enter a terminal that has not yet had a turn may take
    /// to begin one, before the board takes it to have not started. `0`: no longer than any
    /// later turn (the board's Enters, about 16 s in all). Codex 0.177.x reports idle while its
    /// thread is still starting, keeps the typed line meanwhile, and runs it once the thread
    /// has started, up to minutes later.
    pub first_turn_within_ms: u64,
    /// The words of a permission block (OSC 7501 `blocked`, `permission`) that waits on nobody in
    /// this launch: its harness reports it at its open prompt, and goes on with the next line
    /// typed there. The host takes it for the end of the turn it ends, or for an idle prompt out
    /// of a turn. Any other block is a block. None for all but agy under `always-proceed`.
    pub passive_permission_block: Option<&'static str>,
}

/// Structured lifecycle status parsed from one line of a harness's session record
/// ([`Harness::status_in_record`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordStatus {
    pub state: cf_proto::ProgramState,
    pub kind: Option<cf_proto::BlockedKind>,
    pub msg: Option<String>,
}

impl RecordStatus {
    /// A non-blocked status (or one with no [`cf_proto::BlockedKind`]).
    pub fn of(state: cf_proto::ProgramState, msg: Option<String>) -> Self {
        Self { state, kind: None, msg }
    }

    /// A blocked status waiting on a permission, question, or sign-in.
    pub fn blocked(kind: cf_proto::BlockedKind, msg: Option<String>) -> Self {
        Self { state: cf_proto::ProgramState::Blocked, kind: Some(kind), msg }
    }
}

/// What one line of a harness's record says of its status ([`Harness::status_in_record`]).
pub type StatusInRecord = fn(&str) -> Option<RecordStatus>;

/// One launch, complete. What the agent said as a turn ends is read from the harness's own
/// record ([`Harness::record_entries`]), and, where the record has none yet, is the line of
/// text its report of the turn's end carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub files: Vec<LaunchFile>,
    pub door: DeliveryDoor,
    pub status: StatusSource,
    /// Whether this launch brings the member's role text into each session it begins: in the
    /// harness's own instructions, or by a hook ([`Harness::tells_role_by_hook`]). An agent that was
    /// not told so reads it with its first inbox, as does one in a conversation that keeps its older
    /// text ([`Harness::keeps_first_role_when_taken_up`]).
    pub briefed: bool,
    /// How the host knows what this launch's conversation is called.
    pub conversation: Named,
}

impl LaunchSpec {
    /// Whether the harness starts on `line` as its initial prompt: the command line's last word.
    pub fn starts_on(&self, line: &str) -> bool {
        self.args.last().is_some_and(|last| last == line)
    }
}

/// Whether `arg` is `option`, written alone or with its value after an equals sign.
pub(crate) fn is_option(arg: &str, option: &str) -> bool {
    arg == option || arg.strip_prefix(option).is_some_and(|rest| rest.starts_with('='))
}

/// Whether any of a member's own arguments is one of `options` ([`is_option`]). What follows a
/// bare `--` is no option.
pub(crate) fn any_option(own_args: &[String], options: &[&str]) -> bool {
    own_args
        .iter()
        .take_while(|arg| arg.as_str() != "--")
        .any(|arg| options.iter().any(|option| is_option(arg, option)))
}

/// Whether a member's own arguments may hold a startup prompt: a bare `--`, or a word that is not
/// the value of an option in `valued`. An option not listed there counts as taking none, so that a
/// harness is never given a second prompt, which it refuses.
pub(crate) fn may_hold_a_prompt(own_args: &[String], valued: &[&str]) -> bool {
    let mut args = own_args.iter();
    while let Some(arg) = args.next() {
        if arg == "--" || !arg.starts_with('-') {
            return true;
        }
        if valued.contains(&arg.as_str()) {
            args.next();
        }
    }
    false
}

/// A word for a shell, taken as it is whatever is in it: a folder with a space in its name,
/// as a home folder under "Application Support" has.
pub fn sh_quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// How a provider's refusal relates to the model's usual quota bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaScope {
    /// No more specific evidence from the adapter: the ordinary quota heading.
    Bucket,
    /// A named model family. This is a fixed, display-safe bucket key from the adapter.
    Model(&'static str),
    /// All models on this harness, including members without a model pick.
    Account,
    /// No evidence for sharing this refusal.
    Member,
}

/// A command of the harness's own that says when its spent quota resets, and how what it prints
/// is read (`A11-16`). The host runs it, off the turn and within a short bound, only after a
/// quota refusal whose record said no reset; nothing here runs anything.
#[derive(Debug, Clone, Copy)]
pub struct QuotaResetProbe {
    /// Its arguments, after the harness's own program.
    pub args: &'static [&'static str],
    /// When the quota of the model `model` ran on resets, in milliseconds since the epoch, from
    /// what the command printed; none where it does not say.
    pub parse: fn(stdout: &str, model: Option<&str>, now_ms: u64) -> Option<u64>,
}

/// A question a harness's own prompt asks in its terminal that the adapter knows the one answer
/// to, as its own log shows it waiting ([`Harness::pending_auto_answer`]): answered once, by
/// the host, with `reply` typed into the terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoAnswerPrompt {
    /// The harness's own id for this one question: never answered twice.
    pub id: String,
    /// What is typed to answer it.
    pub reply: &'static [u8],
    /// What it asks, on one line, for the host's log and its note to the person.
    pub summary: String,
}

/// What a harness's log says of a prompt it waits on ([`Harness::pending_auto_answer`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptSignal {
    /// A prompt the adapter knows, with its answer.
    Pending(AutoAnswerPrompt),
    /// A prompt of a kind the adapter knows, in a shape it does not: nothing is typed, and the
    /// person is told why (`reason`).
    Unrecognized { id: String, summary: String, reason: String },
}

/// What a noninteractive flag probe established about the installed executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    Supported,
    Unsupported,
    /// The program could not be run or did not answer in time.
    Unknown,
}

/// One thing an adapter adds to a launch, and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flag {
    pub flag: &'static str,
    pub why: &'static str,
}

pub trait Harness: Send + Sync {
    /// The short name a member names its harness by.
    fn id(&self) -> &'static str;
    /// The program it is run as, by the name it is looked for where programs are: the same
    /// as its short name, unless an adapter says otherwise.
    fn program(&self) -> &'static str {
        self.id()
    }
    /// Resolves a launcher script (for example Muse Code's `muse.cmd` on Windows, where
    /// `cmd.exe` / PowerShell 5.1 strip quotes inside JSON `-c` arguments) to the pinned native
    /// binary beside it when present; returns `found` unchanged otherwise, and why not where
    /// what was found cannot run this harness as the board starts it (`ARCH-13`).
    fn resolve_executable(&self, found: PathBuf) -> Result<PathBuf, String> {
        Ok(found)
    }
    /// Static metadata for this harness zone (display name, capabilities, install paths, folder
    /// trust and sign-in). Real adapters override this; mock/test harnesses get neutral defaults.
    fn meta(&self) -> HarnessMeta {
        HarnessMeta {
            id: self.id(),
            display_name: self.id(),
            program: self.program(),
            capabilities: HarnessCapabilities::default(),
            install: InstallPaths::default(),
            asks_folder_trust: false,
            login_args: &[],
        }
    }
    /// How the host finds, read-only, the session an unnamed terminal of this harness is in
    /// ([`Named::FromTheAgent`] before the agent's first call, or where no hook says it). None
    /// where the adapter knows no such way.
    fn session_scan(&self) -> Option<scan::SessionScan> {
        None
    }
    /// Where the harness sends no status of its own (OSC 7501) on this system: what one line
    /// of its record says of its status. The host then follows the record of the session the
    /// terminal is in ([`Harness::record_at`]), from its end as the terminal starts, until a
    /// status of its own arrives. None where it sends its own (all but Muse Code on
    /// Windows).
    fn status_in_record(&self) -> Option<StatusInRecord> {
        None
    }
    /// Everything this adapter adds to a launch, listed in one place.
    fn flags(&self) -> &'static [Flag];
    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec;
    /// Builds a launch spec with resolved per-host capability suppression additions (`BCU-07`).
    /// Built-in adapters override this and delegate [`Self::launch`] here with neutral defaults;
    /// mock/test adapters inherit this default implementation without adding required fields to
    /// [`MemberLaunch`].
    fn launch_with_capabilities(
        &self,
        member: &MemberLaunch<'_>,
        caps: &capabilities::LaunchCapabilities,
    ) -> LaunchSpec {
        let _ = caps;
        self.launch(member)
    }
    /// [`Harness::launch_with_capabilities`] for the version installed here, where an adapter's
    /// launch uses what only some versions have. `version` runs the program the launch will start
    /// and gives what it prints for `--version`, or none: only an adapter that needs it asks, and
    /// takes a version it cannot read for one that has none of it. `accepts` checks whether a
    /// help or feature-list command succeeds on that same executable, without starting a session.
    fn launch_on_installed(
        &self,
        member: &MemberLaunch<'_>,
        caps: &capabilities::LaunchCapabilities,
        _version: &dyn Fn() -> Option<String>,
        _accepts: &dyn Fn(&[&str]) -> ProbeOutcome,
    ) -> LaunchSpec {
        self.launch_with_capabilities(member, caps)
    }
    /// Whether the board's MCP server is started in member mode for this harness, so that the
    /// host holds each run as unproven until that server shows it reaches the board. Honoured
    /// only for a harness with MCP support. Off unless an adapter opts in. How long the host
    /// waits for that proof is the host's own rule, not the adapter's.
    fn board_link(&self) -> bool {
        false
    }
    /// The person's own settings file that a launch carries along: in the person's config
    /// folder, for a harness that takes a hook or an instruction for one run only in place of
    /// theirs; or the one a member's own arguments name, for a harness that reads one settings
    /// file of a launch only (`--settings`), which is then merged with the adapter's own
    /// (`m-3430`). `own_args` are those the launch passes on ([`Harness::drop_fixed`]); a path in
    /// them is the harness's, from the project's folder. The host reads it at each launch
    /// ([`MemberLaunch::own_settings`]).
    fn own_settings(&self, _env: &HostEnv<'_>, _own_args: &[String]) -> Option<PathBuf> {
        None
    }
    /// The file in the launch folder `launch_dir` that a launch in `cwd` writes the role text
    /// `brief` in, where it writes one: written again by the host as the brief changes.
    fn role_file(&self, launch_dir: &Path, _cwd: &Path, brief: &str) -> LaunchFile {
        LaunchFile::role(launch_dir, brief)
    }
    /// The copy of the person's own settings that a launch leaves in its folder `launch_dir`, where
    /// it makes one: it may hold what they sign in with, and the host deletes it as the terminal ends.
    fn settings_copy(&self, _launch_dir: &Path) -> Option<PathBuf> {
        None
    }
    /// The settings file the harness reads for every session of the person's, where a launch
    /// needs to know what it says so as not to say otherwise over it (agy's `settings.json`).
    /// The host reads it at each launch ([`MemberLaunch::global_settings`]), never writes it.
    fn global_settings(&self, _env: &HostEnv<'_>) -> Option<PathBuf> {
        None
    }
    /// How the person's own arguments for a member say which conversation the harness is to be in
    /// (a session to resume, to continue, or not to keep).
    fn conversation_flags(&self) -> pick::ConversationFlags {
        pick::ConversationFlags::default()
    }
    /// Whether the person's own arguments for a member already say which conversation the
    /// harness is to be in ([`Harness::conversation_flags`]). The host then adds none of its own.
    fn names_a_conversation(&self, own_args: &[String]) -> bool {
        pick::without_conversation(&self.conversation_flags(), own_args).is_some()
    }
    /// A member's own arguments as its copy in another thread keeps them: without those that say
    /// which conversation ([`Harness::conversation_flags`]), as no two threads share one.
    fn args_without_conversation(&self, own_args: &[String]) -> Vec<String> {
        pick::without_conversation(&self.conversation_flags(), own_args).unwrap_or_else(|| own_args.to_vec())
    }
    /// Whether a conversation it takes up keeps the role text it began with, whatever the launch
    /// carries now: its agent is then given the role brief with its first inbox read. A session
    /// begun anew in that terminal has the launch's.
    fn keeps_first_role_when_taken_up(&self) -> bool {
        false
    }
    /// Whether a resumed session keeps its original model and effort. A changed pick then
    /// needs a new session.
    fn keeps_first_model_when_taken_up(&self) -> bool {
        false
    }
    /// Whether the board may type into its terminal while that reports an error that stands. Not
    /// where the harness may show choices there that take the keys: for a message, the board starts it
    /// again on its conversation instead.
    fn may_tell_in_error(&self) -> bool {
        true
    }
    /// The commands of its own, whole lines, that leave its terminal at a prompt to type into. After
    /// any other the board takes a screen of the harness's to be open, until something says it is not.
    fn no_screen_commands(&self) -> &'static [&'static str] {
        &[]
    }
    /// Maximum bytes in a hook answer before the harness may cut off its contents.
    fn hook_answer_most(&self) -> usize {
        session_role::ANSWER_MOST
    }
    /// Whether the role text a launch brings into each session comes from a hook alone, not from the
    /// harness's own instructions. A hook may never run, and what it gave is gone as the session is
    /// compacted: the host takes the session as told only by a hook that says it was.
    fn tells_role_by_hook(&self) -> bool {
        false
    }
    /// Whether the harness's own instructions in `spec`, a launch of a member on `role_brief`, hold that
    /// text: each session begun or compacted in its terminal then has it, and is not told it again.
    fn instructs_role(&self, spec: &LaunchSpec, _role_brief: &str) -> bool {
        spec.briefed && !self.tells_role_by_hook()
    }
    /// Why a launch of `member` cannot have the board's hooks ([`without_hooks`]) or its role brief,
    /// in words for the person; none where it has them.
    fn launch_warning(&self, _member: &MemberLaunch<'_>) -> Option<String> {
        None
    }
    /// When the session `name` began, in epoch milliseconds, where its name alone says so. A
    /// session that began before its terminal did was taken up in it, not begun in it.
    fn session_began_ms(&self, _name: &str) -> Option<u64> {
        None
    }
    /// Whether the line its status gives while it works (OSC 7501 `msg`) is the conversation's
    /// title, and not what it is doing: the board then shows none.
    fn working_line_is_title(&self) -> bool {
        false
    }
    /// Whether the board should wait for this harness's first status report before starting
    /// another of its terminals. Concurrent starts can prevent status reporting for a whole run.
    fn starts_alone(&self) -> bool {
        false
    }
    /// How the harness's models are read, with no model turn. None where the adapter reads
    /// none.
    fn model_read(&self, _place: &models::ReadPlace<'_>) -> Option<models::ModelRead> {
        None
    }
    /// How the harness is told its model and its effort on its command line: for reading
    /// them out of a member's own arguments ([`pick`]). None where the adapter knows none.
    fn pick_flags(&self) -> pick::PickFlags {
        pick::PickFlags::default()
    }
    /// What a member's own arguments say of its model and its effort, and the rest of them.
    fn own_pick(&self, own_args: &[String]) -> pick::OwnPick {
        pick::own_pick(&self.pick_flags(), own_args)
    }
    /// A member's own arguments as its launch passes them on (the rest of [`Harness::own_pick`]):
    /// what the adapter sets itself is dropped ([`pick::PickFlags::fixed`]).
    fn drop_fixed(&self, own_args: &[String]) -> Vec<String> {
        pick::drop_fixed(&self.pick_flags(), own_args)
    }
    /// A member's own arguments as they go along to another harness (a Switch): neither what
    /// the adapter sets itself nor what it merges with its own ([`pick::PickFlags::merged`]).
    fn args_elsewhere(&self, own_args: &[String]) -> Vec<String> {
        let flags = self.pick_flags();
        pick::take_out(&flags, &flags.merged, &pick::drop_fixed(&flags, own_args)).1
    }
    /// Where the harness keeps its record of the conversation it calls `name`; why not where
    /// this adapter reads none.
    fn record_at(&self, _place: &record::RecordPlace<'_>, _name: &str) -> Result<record::RecordAt, String> {
        Err(format!("{}'s records are not read yet", self.id()))
    }
    /// What its record says, entry by entry, from the record's text. The text may have lost its
    /// front (a read of the record's end): a first line that does not parse is left out.
    fn record_entries(&self, _text: &str) -> Vec<record::Entry> {
        Vec::new()
    }
    /// The conversation a record is of, where the record itself says it: a harness whose launch
    /// names one file for its record, whichever conversation it is in (Devin's export), says
    /// there which conversation that is. `Ok(None)` where the record does not say (it is found
    /// by the conversation's name); `Err` where it cannot be read whole now: it is one document
    /// written again at each turn, and a read of its end, or of it half written, is not it.
    fn record_names(&self, _text: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
    /// The log a harness that names its conversation itself ([`Named::FromItsRecord`]) writes
    /// as it goes, in the launch folder `launch_dir`, where it names the session it is in from
    /// the moment it is in it (Devin's wire log): read as each turn begins, so that a terminal
    /// stopped in the middle of its first turn is taken up by name. None where only its record
    /// names the conversation, as each turn ends.
    fn session_log(&self, _launch_dir: &Path) -> Option<PathBuf> {
        None
    }
    /// The session the end of that log says the harness is in now: the last it names.
    fn session_in_log(&self, _end: &str) -> Option<String> {
        None
    }
    /// The prompt the end of that log ([`Harness::session_log`]) says the harness waits on now,
    /// where the adapter knows its answer, or knows its kind and not its shape (fail closed):
    /// read by the host while the terminal runs. Pure: the host reads the log. None where it
    /// waits on none, or where this adapter answers none.
    fn pending_auto_answer(&self, _log_tail: &str) -> Option<PromptSignal> {
        None
    }
    /// Whether this adapter answers any prompt of its harness's ([`Harness::pending_auto_answer`]):
    /// the host follows the harness's log for one only where it does.
    fn supports_auto_answer(&self) -> bool {
        false
    }
    /// The model the conversation whose record `text` is last ran on, where the record says it.
    fn record_last_used(&self, _text: &str) -> Option<record::LastUsed> {
        None
    }
    /// The refusal the last turn of the conversation whose record is `text` ended in: its
    /// provider refused it for usage, credit, rate or model availability. None where it did not, or where this
    /// adapter reads none (the refusal is then any other error of the harness's).
    fn record_refusal(&self, _text: &str) -> Option<record::Refusal> {
        None
    }
    /// Whether this record positively supersedes the error status (e.g. an omitted
    /// retry). A missing or inconclusive record leaves the usual status fallback intact.
    fn supersedes_error(&self, _text: &str, _said: Option<&str>, _since_ms: Option<u64>) -> bool {
        false
    }
    /// A refusal on the harness's error status line, when no record supplied one.
    fn status_refusal(&self, said: &str, now_ms: u64) -> Option<record::Refusal> {
        record::Refusal::of(None, None, said, Some(now_ms))
    }
    /// The scope of a quota or credit refusal, for its display-safe heading only: it never
    /// rests or routes another member. Only adapters with more specific evidence override it.
    fn quota_scope(&self, _model: Option<&str>, _refusal: &record::Refusal) -> QuotaScope {
        QuotaScope::Bucket
    }
    /// The error the last turn of the conversation whose record is `text` ended in, whatever it
    /// was (a refusal among them), as one walk with [`Harness::record_refusal`] reads it: what
    /// the board tells of where its harness reports an error and says nothing of it. None where
    /// the turn ended well, or this adapter reads none.
    fn record_turn_error(&self, _text: &str) -> Option<record::TurnError> {
        None
    }
    /// Eligibility only. Reading a board must never initiate an access check.
    fn supports_access_probe(&self, request: &AccessRequest<'_>) -> bool {
        access::mode(self.id(), request).is_some()
    }
    /// One fresh request with no tools or previous conversation. Decline configurations
    /// that cannot be isolated without changing the model or provider being verified.
    fn access_probe(&self, request: &AccessRequest<'_>) -> Option<AccessProbe> {
        access::probe(self.id(), self.program(), request)
    }
    /// How the host asks the harness when its spent quota resets, where its record of a quota
    /// refusal does not say. None where the adapter knows no way.
    fn quota_reset_probe(&self) -> Option<QuotaResetProbe> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn member_launch(args: &[String], board_only_ask: bool) -> MemberLaunch<'_> {
        MemberLaunch {
            conversation: None,
            model: None,
            effort: None,
            args,
            cwd: Path::new("/work/demo"),
            launch_dir: Path::new("/launch/w1"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &[],
            mcp: None,
            role_brief: "",
            board_only_ask,
            own_settings: OwnSettings::None,
            global_settings: OwnSettings::None,
            via_batch_shim: false,
            pre_turn: false,
            native_memory_enabled: false,
            role_boot: None,
            waiting: None,
        }
    }

    #[test]
    fn memory_overrides_for_muse_and_grok_leave_resume_unchanged_and_pi_and_devin_are_neutral() {
        for (harness, key) in [
            (&Muse as &dyn Harness, Some("MUSE_EXPERIMENTAL_MEMORY")),
            (&Grok, Some("GROK_MEMORY")),
            (&Pi, None),
            (&Devin, None),
        ] {
            for conversation in [Conversation::New { name: "fresh" }, Conversation::TakeUp { name: "kept" }] {
                let mut member = member_launch(&[], false);
                member.conversation = Some(conversation);
                let mut off = harness.launch(&member);
                if let Some(key) = key {
                    let at = off.env.iter().position(|(name, _)| name == key).unwrap();
                    assert_eq!(off.env.remove(at).1, "0");
                    assert!(!off.env.iter().any(|(name, _)| name == key));
                }
                if harness.id() == "grok" {
                    assert_eq!(off.args.pop().unwrap(), "--no-memory");
                }
                assert!(!off.args.iter().any(|arg| arg == "--no-context-files"));
                member.native_memory_enabled = true;
                assert_eq!(harness.launch(&member), off, "{}", harness.id());
            }
        }
    }

    #[test]
    fn agy_only_probes_and_disables_memory_for_supported_local_launches() {
        use ProbeOutcome::{Supported, Unknown, Unsupported};
        let launch = |args: &[String], native_memory_enabled, supported: Option<ProbeOutcome>| {
            let mut member = member_launch(args, false);
            member.native_memory_enabled = native_memory_enabled;
            member.conversation = Some(Conversation::TakeUp { name: "kept" });
            Agy.launch_on_installed(&member, &Default::default(), &|| None, &|args| {
                assert_eq!(args, ["--disable-memory", "help"]);
                supported.expect("must skip the probe")
            })
        };
        let native = launch(&[], true, None);
        assert_eq!(launch(&[], false, Some(Unsupported)), native);
        assert_eq!(launch(&[], false, Some(Unknown)), native);
        let mut off = launch(&[], false, Some(Supported));
        assert_eq!(off.args.pop().unwrap(), "--disable-memory");
        assert_eq!(off, native);
        for flag in ["--remote-agent", "-remote-agent"] {
            for value in ["", "=true", "=host"] {
                let args = [format!("{flag}{value}")];
                assert_eq!(launch(&args, false, None), launch(&args, true, None));
            }
            let remote = [format!("{flag}=false"), "--remote-agent".to_owned()];
            assert_eq!(launch(&remote, false, None), launch(&remote, true, None));
            for args in [
                vec![format!("{flag}=false")],
                vec![format!("{flag}=FALSE")],
                vec![format!("{flag}=0")],
                vec![format!("{flag}=f")],
                vec![format!("{flag}=F")],
                vec![flag.to_owned(), "--remote-agent=false".to_owned()],
                vec!["--".to_owned(), flag.to_owned()],
            ] {
                let mut off = launch(&args, false, Some(Supported));
                let at = off.args.len() - args.len() - 1;
                assert_eq!(off.args.remove(at), "--disable-memory");
                assert_eq!(off, launch(&args, true, None));
            }
        }
        for flag in ["--disable-memory", "-disable-memory"] {
            let prompt = ["--".to_owned(), format!("{flag}=false")];
            let own = [flag.to_owned(), format!("{flag}=false"), prompt[0].clone(), prompt[1].clone()];
            assert_eq!(launch(&own, false, Some(Supported)), launch(&prompt, false, Some(Supported)));
            assert!(launch(&own, true, None).args.ends_with(&own));
            for result in [Unknown, Unsupported] {
                for value in ["", "=true", "=T", "=1"] {
                    let keep = format!("{flag}{value}");
                    let own = [keep.clone(), format!("{flag}=F"), format!("{flag}=0"), format!("{flag}=FALSE")];
                    assert_eq!(launch(&own, false, Some(result)), launch(&[keep], true, None));
                }
            }
        }
    }

    /// Both launches carry today's brief for a later new session in that terminal.
    #[test]
    fn codex_and_grok_keep_the_first_role_text_in_a_conversation_taken_up() {
        let keep: Vec<_> = all().iter().filter(|h| h.keeps_first_role_when_taken_up()).map(|h| h.id()).collect();
        assert_eq!(keep, ["codex", "grok"]);
    }

    /// A new conversation has the role from its launch, or starts on the board's request to read
    /// it: never both, and never beside a prompt of the member's own.
    #[test]
    fn a_launch_that_is_not_briefed_starts_on_the_role_request() {
        const BOOT: &str = "Read your role.";
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        let own = |words: &[&str]| words.iter().map(|&word| word.to_owned()).collect::<Vec<String>>();
        // Past what Codex's and Grok's command lines and Muse Code's hooks carry.
        let long = "x".repeat(ARGV_SAFE_BOUND);
        let launch = |harness: &dyn Harness, args: &[String], role_brief: &str, conversation| {
            harness.launch(&MemberLaunch {
                conversation: Some(conversation),
                role_brief,
                role_boot: Some(BOOT),
                ..member_launch(args, false)
            })
        };
        for harness in all() {
            for role_brief in ["You are the Chief.", &long] {
                let spec = launch(harness.as_ref(), &[], role_brief, Conversation::New { name });
                assert_ne!(spec.briefed, spec.starts_on(BOOT), "{}: {:?}", harness.id(), spec.args);
            }
        }
        let starts_on = |harness: &dyn Harness, args: &[&str], conversation| {
            let spec = launch(harness, &own(args), &long, conversation);
            assert!(!spec.briefed);
            spec.starts_on(BOOT)
        };
        let new = Conversation::New { name };
        for (harness, options, prompts) in [
            (&Devin as &dyn Harness, &["--verbosity", "2"][..], &[&["--", "Hi"][..], &["--prompt-file", "hi.txt"]][..]),
            (&Codex, &["-p", "work", "--search"], &[&["--", "Hi"], &["Hi"], &["--image", "a.png"]]),
            (&Grok, &["--plugin-dir", "folder"], &[&["--", "Hi"], &["Hi"]]),
            (&Muse, &["--preset", "empty", "--worktree"], &[&["--", "Hi"], &["Hi"], &["--unknown", "Hi"]]),
        ] {
            assert!(starts_on(harness, options, new), "{} {options:?}", harness.id());
            for prompt in prompts {
                assert!(!starts_on(harness, prompt, new), "{} {prompt:?}", harness.id());
            }
        }
        // An imported conversation: `muse resume` takes no prompt.
        let imported = Conversation::TakeUp { name };
        assert!(starts_on(&Devin, &[], imported) && starts_on(&Codex, &[], imported));
        assert!(!starts_on(&Muse, &[], imported));
    }

    /// What a launch adds, each in full: an option with its value, a `-c` setting whole, a
    /// variable with its value. What the host hands every harness alike (`agent_env`) is the
    /// host's, and is not counted when it is passed on unchanged.
    fn added(spec: &LaunchSpec, agent_env: &[(String, String)]) -> Vec<String> {
        let mut all = Vec::new();
        let mut args = spec.args.iter().peekable();
        while let Some(arg) = args.next() {
            // A command of the harness's own that an adapter adds, with what it names.
            if arg == "resume" {
                all.push(format!("resume {}", args.next().cloned().unwrap_or_default()));
                continue;
            }
            if !arg.starts_with('-') {
                continue;
            }
            match args.peek() {
                Some(value) if !value.starts_with('-') => {
                    all.push(format!("{arg} {value}"));
                    args.next();
                }
                _ => all.push(arg.clone()),
            }
        }
        for pair in &spec.env {
            if !agent_env.contains(pair) {
                all.push(format!("{}={}", pair.0, pair.1));
            }
        }
        all
    }

    /// Whether a list's entry stands for an addition. An entry written out in full stands
    /// for exactly that, value and all. One with a part of its own (`<…>`, `{…}`) stands for
    /// whatever begins as it does: `--model <model>` for `--model m`.
    fn stands_for(entry: &str, addition: &str) -> bool {
        match entry.find(['<', '{']) {
            None => entry == addition,
            Some(at) => {
                let head = entry[..at].trim_end();
                !head.is_empty() && addition.starts_with(head)
            }
        }
    }

    fn listed(flags: &[Flag], addition: &str) -> bool {
        flags.iter().any(|flag| stands_for(flag.flag, addition))
    }

    #[test]
    fn claude_code_pi_and_grok_are_started_on_a_name_and_taken_up_by_it() {
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        let own = ["--add-dir".to_owned(), "/extra".to_owned()];
        let launched = |harness: &dyn Harness, conversation: Option<Conversation<'_>>| {
            harness.launch(&MemberLaunch {
                conversation,
                model: None,
                effort: None,
                args: &own,
                cwd: Path::new("/work/demo"),
                launch_dir: Path::new("/launch/chief"),
                cf4: Path::new("/bin/cf4"),
                agent_env: &[],
                mcp: None,
                role_brief: "You are the Chief.",
                board_only_ask: false,
                own_settings: crate::OwnSettings::None,
                global_settings: crate::OwnSettings::None,
                via_batch_shim: false,
                pre_turn: false,
                native_memory_enabled: false,
                role_boot: None,
                waiting: None,
            })
        };
        let with = |spec: &LaunchSpec, option: &str| {
            spec.args.iter().position(|arg| arg == option).map(|at| spec.args[at + 1].clone())
        };
        for (harness, new_as, taken_up_as) in [
            (&claude::Claude as &dyn Harness, "--session-id", "--resume"),
            (&pi::Pi as &dyn Harness, "--session-id", "--session-id"),
            (&Grok, "--session-id", "--resume"),
        ] {
            let new = launched(harness, Some(Conversation::New { name }));
            assert_eq!(with(&new, new_as).as_deref(), Some(name), "{}", harness.id());
            assert_eq!(new.conversation, Named::AsAsked);
            let again = launched(harness, Some(Conversation::TakeUp { name }));
            assert_eq!(with(&again, taken_up_as).as_deref(), Some(name), "{}", harness.id());
            assert_eq!(again.conversation, Named::AsAsked);
            // The person's own arguments stay last.
            assert_eq!(new.args[new.args.len() - 2..], own);
            // Asked for none, it adds none, and none is kept.
            let none = launched(harness, None);
            assert!(!none.args.iter().any(|arg| arg == "--session-id" || arg == "--resume"));
            assert_eq!(none.conversation, Named::NotKept);
        }
        // Codex names its own session, and the board hears the name from the agent: a new
        // conversation is given no name, and one is taken up with `resume <name>`, which
        // stands after everything else, the person's own arguments too: it is a command of
        // Codex's, and what comes after it is the command's.
        let codex = codex::Codex;
        let new = launched(&codex, Some(Conversation::New { name }));
        assert!(!new.args.iter().any(|arg| arg == "resume" || arg == name), "{:?}", new.args);
        assert_eq!(new.conversation, Named::FromTheAgent);
        let again = launched(&codex, Some(Conversation::TakeUp { name }));
        assert_eq!(again.args[again.args.len() - 2..], ["resume".to_owned(), name.to_owned()]);
        assert_eq!(again.conversation, Named::FromTheAgent);
        assert_eq!(launched(&codex, None).conversation, Named::NotKept);
        // agy names its own conversation too, and hands its id to the agent's commands: heard
        // from the agent, and taken up with `--conversation <name>`.
        let agy = crate::agy::Agy;
        assert_eq!(launched(&agy, Some(Conversation::New { name })).conversation, Named::FromTheAgent);
        let again = launched(&agy, Some(Conversation::TakeUp { name }));
        assert_eq!(again.args[..2], ["--conversation".to_owned(), name.to_owned()]);
        assert_eq!(launched(&agy, None).conversation, Named::NotKept);
        // Muse Code too, by the id it hands the board's server; taken up with `resume <name>`.
        let muse = crate::muse::Muse;
        assert_eq!(launched(&muse, Some(Conversation::New { name })).conversation, Named::FromTheAgent);
        let again = launched(&muse, Some(Conversation::TakeUp { name }));
        assert!(again.args.windows(2).any(|pair| pair == ["resume".to_owned(), name.to_owned()]));
        // Devin names its own session too, and hands it to no command: it writes it in the
        // record the launch tells it to keep, where it is read; taken up with `--resume <name>`.
        let devin = crate::devin::Devin;
        assert_eq!(launched(&devin, Some(Conversation::New { name })).conversation, Named::FromItsRecord);
        let again = launched(&devin, Some(Conversation::TakeUp { name }));
        assert!(again.args.windows(2).any(|pair| pair == ["--resume".to_owned(), name.to_owned()]));
        assert_eq!(launched(&devin, None).conversation, Named::NotKept);
    }

    #[test]
    fn a_members_own_arguments_that_name_a_conversation_are_known_for_what_they_are() {
        let args = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<String>>();
        let (claude, pi) = (claude::Claude, pi::Pi);
        for own in [
            &["--resume", "abc"][..],
            &["-c"],
            &["--continue"],
            &["--session-id=abc"],
            &["--fork-session"],
            &["--from-pr"],
        ] {
            assert!(claude.names_a_conversation(&args(own)), "{own:?}");
        }
        for own in [&["--no-session"][..], &["--session", "abc"], &["--session-id", "abc"], &["-c"], &["--fork=abc"]] {
            assert!(pi.names_a_conversation(&args(own)), "{own:?}");
        }
        // Another option, a value that looks like one, and what follows `--` are not.
        for own in [&["--permission-mode", "acceptEdits"][..], &[], &["--", "--resume"], &["--resumed"]] {
            assert!(!claude.names_a_conversation(&args(own)), "{own:?}");
            assert!(!pi.names_a_conversation(&args(own)), "{own:?}");
        }
        assert!(!pi.names_a_conversation(&args(&["--thinking", "low"])));
        // Codex's are commands of its own, not options.
        let codex = codex::Codex;
        for own in [&["resume", "abc"][..], &["-a", "never", "resume", "--last"], &["fork"]] {
            assert!(codex.names_a_conversation(&args(own)), "{own:?}");
        }
        for own in [&["-a", "never", "-s", "workspace-write"][..], &["-c", "model=\"resume\""], &["-p", "fork"], &[]] {
            assert!(!codex.names_a_conversation(&args(own)), "{own:?}");
        }
    }

    /// What a member's copy in another thread keeps of its own arguments, for each harness: all but
    /// what says which conversation, with its value.
    #[test]
    fn a_members_own_arguments_are_kept_without_the_conversation_they_name() {
        let args = |line: &str| line.split_whitespace().map(str::to_owned).collect::<Vec<String>>();
        // Its own arguments, and what is kept of them.
        type Line = (&'static str, &'static str);
        let cases: &[(&dyn Harness, &[Line])] = &[
            (
                &claude::Claude,
                &[
                    ("--resume abc --verbose", "--verbose"),
                    ("--verbose --resume=abc --add-dir /x", "--verbose --add-dir /x"),
                    ("-r abc --fork-session --verbose", "--verbose"),
                    ("-r --verbose", "--verbose"),
                    ("--add-dir /x -c", "--add-dir /x"),
                    ("--session-id abc --settings {} --no-session-persistence", "--settings {}"),
                    ("--from-pr 12 --teleport abc --cloud --bg --chrome", "--chrome"),
                ],
            ),
            (
                &codex::Codex,
                &[
                    ("resume abc --search", "--search"),
                    ("--search resume --model m abc -c a.b=1", "--search --model m -c a.b=1"),
                    ("resume --last --all --search", "--search"),
                    ("-p resume fork abc", "-p resume"),
                    ("--add-dir /x fork", "--add-dir /x"),
                    // Only the session goes: a startup prompt is no part of it.
                    ("resume abc hello", "hello"),
                    ("fork --last hello", "hello"),
                ],
            ),
            (
                &pi::Pi,
                &[
                    ("--session /s.jsonl --thinking low", "--thinking low"),
                    ("--tools read --session-id=abc", "--tools read"),
                    ("--fork abc -c -r --no-session --session-dir /s", "--session-dir /s"),
                    // Its `--resume` takes no value: the word after it is the person's own.
                    ("--resume hello", "hello"),
                ],
            ),
            (
                &agy::Agy,
                &[
                    ("--conversation abc --mode plan", "--mode plan"),
                    ("--mode plan --resume=abc", "--mode plan"),
                    ("-r abc -c --project p", "--project p"),
                    ("--continue --mode plan", "--mode plan"),
                ],
            ),
            (
                &devin::Devin,
                &[
                    ("--resume four-fall --verbose", "--verbose"),
                    ("--verbose --resume=four-fall", "--verbose"),
                    ("-r four-fall --export /x", "--export /x"),
                    ("-c --verbose --continue", "--verbose"),
                ],
            ),
            (
                &Grok,
                &[
                    ("-r previous --fork-session --verbose", "--verbose"),
                    ("--resume=one --rules old", "--rules old"),
                    ("-s one --debug", "--debug"),
                    ("--session-id two --debug", "--debug"),
                    ("--fork another -c --continue --quiet", "--quiet"),
                    ("-rprevious --debug", "--debug"),
                    ("-r-1 --debug", "--debug"),
                    ("--debug -sone word", "--debug word"),
                ],
            ),
            (
                &muse::Muse,
                &[
                    ("resume abc --provider p", "--provider p"),
                    ("--provider p resume --image /i.png abc", "--provider p --image /i.png"),
                    ("resume --last -c a.b=1", "-c a.b=1"),
                    ("--no-session-log --provider p", "--provider p"),
                ],
            ),
        ];
        for (harness, lines) in cases {
            for (own, kept) in *lines {
                let left = harness.args_without_conversation(&args(own));
                assert_eq!(left, args(kept), "{}: {own}", harness.id());
                assert!(harness.names_a_conversation(&args(own)), "{}: {own}", harness.id());
                assert!(!harness.names_a_conversation(&left), "{}: {own}", harness.id());
                assert_eq!(harness.args_without_conversation(&left), left, "{}: {own}", harness.id());
            }
            let prompt = args("--other x -- --resume resume abc");
            assert_eq!(harness.args_without_conversation(&prompt), prompt, "{}", harness.id());
        }
    }

    #[test]
    fn everything_every_adapter_adds_to_a_launch_is_in_its_list_of_flags() {
        let mcp = McpServer {
            name: "cf-board".to_owned(),
            command: "/app/cf4".to_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![("CF4_MEMBER".to_owned(), "pass".to_owned())],
        };
        let agent_env =
            vec![("CF4_MEMBER".to_owned(), "pass".to_owned()), ("PATH".to_owned(), "/app:/usr/bin".to_owned())];
        let harnesses = all();
        let ids: Vec<&str> = harnesses.iter().map(|harness| harness.id()).collect();
        assert_eq!(ids, ["claude", "codex", "pi", "devin", "muse", "agy", "grok"]);
        for harness in &harnesses {
            // The fullest launch: in a copy, with a model and the board's server, and none of the
            // person's own arguments; once on a new conversation, once taking one up, each as a
            // standing seat and as one that takes tasks.
            let mut additions = Vec::new();
            let name = "0d6f4f3e-1111-4222-8333-444455556666";
            let mut cases = vec![Conversation::New { name }, Conversation::TakeUp { name }];
            if harness.id() == "pi" {
                cases.push(Conversation::TakeUpFile { name, path: "/sessions/existing.jsonl" });
            }
            let mut caps = capabilities::LaunchCapabilities::default();
            caps.grok.deny_servers.push("browser".to_owned());
            for (conversation, pre_turn) in cases.into_iter().flat_map(|case| [(case, true), (case, false)]) {
                let spec = harness.launch_on_installed(
                    &MemberLaunch {
                        conversation: Some(conversation),
                        model: Some("m"),
                        effort: Some("high"),
                        args: &[],
                        cwd: Path::new("/copies/demo/T-1"),
                        launch_dir: Path::new("/launch/w1"),
                        cf4: Path::new("/bin/cf4"),
                        agent_env: &agent_env,
                        mcp: Some(&mcp),
                        role_brief: "You are a worker.",
                        board_only_ask: true,
                        own_settings: crate::OwnSettings::None,
                        global_settings: crate::OwnSettings::None,
                        via_batch_shim: false,
                        pre_turn,
                        native_memory_enabled: false,
                        role_boot: Some("Read your role."),
                        waiting: None,
                    },
                    &caps,
                    &|| (harness.id() == "muse").then(|| "Muse Code 1.5.5 (1.5.5-R11585.1)".to_owned()),
                    &|_| ProbeOutcome::Supported,
                );
                // Only Codex's first turn may take minutes to begin (`T-417`).
                let first_turn = if harness.id() == "codex" { 180_000 } else { 0 };
                assert_eq!(spec.status.first_turn_within_ms, first_turn, "{}", harness.id());
                for addition in added(&spec, &agent_env) {
                    if !additions.contains(&addition) {
                        additions.push(addition);
                    }
                }
            }
            for addition in &additions {
                assert!(
                    listed(harness.flags(), addition),
                    "{} adds `{addition}` and does not list it so",
                    harness.id()
                );
            }
            for flag in harness.flags() {
                assert!(!flag.why.is_empty(), "{}: {} has no reason", harness.id(), flag.flag);
                // Nothing is listed that the fullest launch does not add.
                assert!(
                    additions.iter().any(|addition| stands_for(flag.flag, addition)),
                    "{} lists `{}` and its fullest launch does not add it: {additions:#?}",
                    harness.id(),
                    flag.flag
                );
            }
        }
    }

    #[test]
    fn each_adapter_passes_its_models_effort_for_the_one_run_and_none_where_none_is_picked() {
        let launched = |harness: &dyn Harness, effort: Option<&str>| {
            harness.launch(&MemberLaunch { model: Some("m"), effort, ..member_launch(&[], false) }).args
        };
        let has = |args: &[String], pair: [&str; 2]| args.windows(2).any(|two| two[0] == pair[0] && two[1] == pair[1]);
        // As each harness takes an effort for one run, never saved: Muse Code's
        // --reasoning-effort writes it into its settings, so its one-run -c is used.
        for (harness, pair) in [
            (&claude::Claude as &dyn Harness, ["--effort", "high"]),
            (&codex::Codex, ["-c", "model_reasoning_effort=\"high\""]),
            (&pi::Pi, ["--thinking", "high"]),
            (&muse::Muse, ["-c", "reasoning_effort=\"high\""]),
            (&agy::Agy, ["--effort", "high"]),
        ] {
            assert!(
                has(&launched(harness, Some("high")), pair),
                "{}: {:?}",
                harness.id(),
                launched(harness, Some("high"))
            );
            let plain = launched(harness, None);
            assert!(
                !has(&plain, pair) && !plain.iter().any(|arg| arg.contains("effort") || arg == "--thinking"),
                "{}: {plain:?}",
                harness.id()
            );
        }
        // Devin's effort is in the id its list gives for it: nothing more is passed.
        assert_eq!(launched(&devin::Devin, Some("high")), launched(&devin::Devin, None));
        assert!(!launched(&muse::Muse, Some("high")).iter().any(|arg| arg.starts_with("--reasoning-effort")));
    }

    #[test]
    fn each_adapter_reads_a_model_and_an_effort_out_of_a_members_own_arguments_and_keeps_the_rest() {
        let words = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
        // As each harness's own --help spells them, and as members were given them before
        // models were picked from lists.
        for (harness, own, model, effort, rest) in [
            (
                &claude::Claude as &dyn Harness,
                "--model opus --keep --effort=high",
                Some("opus"),
                Some("high"),
                "--keep",
            ),
            (&codex::Codex, "-m gpt-6 -c model_reasoning_effort=\"low\" -c x=1", Some("gpt-6"), Some("low"), "-c x=1"),
            (&codex::Codex, "--config model=\"o3\" --keep", Some("o3"), None, "--keep"),
            (
                &pi::Pi,
                "--provider openai --model gpt-5.6-luna --thinking low --keep",
                Some("openai/gpt-5.6-luna"),
                Some("low"),
                "--keep",
            ),
            (&pi::Pi, "--model anthropic/fable:high", Some("anthropic/fable"), Some("high"), ""),
            (&pi::Pi, "--thinking low", None, Some("low"), ""),
            (&devin::Devin, "--model swe-2-1-low --keep", Some("swe-2-1-low"), None, "--keep"),
            (
                &muse::Muse,
                "--model muse-wonder-1.0 --reasoning-effort low --provider meta",
                Some("muse-wonder-1.0"),
                Some("low"),
                "--provider meta",
            ),
            (&muse::Muse, "--effort=high -c reasoning_effort=\"low\"", None, Some("low"), ""),
            (&agy::Agy, "--model gemini-3 --effort max", Some("gemini-3"), Some("max"), ""),
            (&Grok, "-m alpha --reasoning-effort=high --debug", Some("alpha"), Some("high"), "--debug"),
        ] {
            let read = harness.own_pick(&words(own));
            assert_eq!((read.model.as_deref(), read.effort.as_deref()), (model, effort), "{}: {own}", harness.id());
            let rest: Vec<String> = if rest.is_empty() { Vec::new() } else { words(rest) };
            assert_eq!(read.rest, rest, "{}: {own}", harness.id());
        }
        // Read out and passed again, a model and an effort are passed once, as a picked one is.
        for harness in all() {
            let read = harness.own_pick(&words("--model m --effort high --thinking high --reasoning-effort high"));
            let spec = harness.launch(&MemberLaunch {
                conversation: None,
                model: read.model.as_deref(),
                effort: read.effort.as_deref(),
                args: &read.rest,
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
            let once = |option: &str| spec.args.iter().filter(|arg| arg.as_str() == option).count() <= 1;
            assert!(once("--model") && once("--effort") && once("--thinking"), "{}: {:?}", harness.id(), spec.args);
            assert!(
                !spec.args.iter().any(|arg| arg == "--reasoning-effort") || harness.id() != "muse",
                "{:?}",
                spec.args
            );
        }
    }

    /// `m-3430`: what an adapter merges with its own is passed once, whoever gave it and however
    /// many times; what it sets itself is passed once, as its own.
    #[test]
    fn what_an_adapter_merges_with_its_own_is_passed_once() {
        let words = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<String>>();
        // Each option counted, as one word or with its value after `=`, and how many in all.
        for (id, own, counted, once) in [
            (
                "claude",
                "--settings {} --settings={} --permission-mode plan",
                &["--settings", "--permission-mode"][..],
                2,
            ),
            ("agy", "--settings {} --settings={} --mode plan", &["--settings", "--mode"], 1),
            ("codex", "-c developer_instructions=a --config=developer_instructions=b", &["developer_instructions="], 1),
            ("muse", "--config=managed_hooks_path=\"x\"", &["managed_hooks_path=", "--config"], 1),
            ("devin", "--export --export=x --permission-mode normal", &["--export", "--permission-mode"], 2),
            ("pi", "-na --no-approve --approve", &["--no-approve", "-na", "--approve", "-a"], 1),
            (
                "grok",
                "--rules one --rules=two --trust --permission-mode plan",
                &["--rules", "--trust", "--permission-mode"],
                2,
            ),
        ] {
            let harness = by_id(id).unwrap();
            let kept = harness.own_pick(&words(own)).rest;
            assert_eq!(kept, words(own), "{id}");
            let args = harness.drop_fixed(&kept);
            let mut member = tests::member_launch(&args, false);
            member.role_brief = "You are a worker.";
            member.conversation = Some(Conversation::New { name: "0d6f4f3e-1111-4222-8333-444455556666" });
            member.pre_turn = true;
            let spec = harness.launch(&member);
            let passed = spec.args.iter().filter(|arg| counted.iter().any(|option| arg.starts_with(option))).count();
            assert_eq!(passed, once, "{id}: {:?}", spec.args);
        }
    }

    /// `BUC-04`: agy alone says its conversation's title as its line while it works.
    #[test]
    fn only_agys_working_line_is_its_title() {
        for harness in all() {
            assert_eq!(harness.working_line_is_title(), harness.id() == "agy", "{}", harness.id());
        }
    }

    #[test]
    fn only_claude_code_starts_alone() {
        for harness in all() {
            assert_eq!(harness.starts_alone(), harness.id() == "claude", "{}", harness.id());
        }
    }

    #[test]
    fn each_harness_says_where_its_record_is() {
        let place = record::RecordPlace {
            env: HostEnv::empty(Path::new("/made/up/home")),
            cwd: Path::new("/made/up/project"),
            launch_dir: None,
        };
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        // A recorded conversation of each that names the model it ran on.
        let ran_on = |id: &str| match id {
            "claude" => include_str!("../tests/fixtures/records/claude.jsonl"),
            "codex" => include_str!("../tests/fixtures/records/codex-cut.jsonl"),
            "pi" => include_str!("../tests/fixtures/records/pi.jsonl"),
            _ => include_str!("../tests/fixtures/records/muse-billing-spark.jsonl"),
        };
        for harness in all() {
            let at = harness.record_at(&place, name);
            match harness.id() {
                id @ ("claude" | "codex" | "pi" | "muse") => {
                    assert!(matches!(at, Ok(record::RecordAt::Under { .. })), "{id}: {at:?}");
                    assert!(harness.record_last_used(ran_on(id)).is_some(), "{id}");
                }
                "agy" => {
                    assert!(matches!(at, Ok(record::RecordAt::File(_))), "agy: {at:?}");
                    let agy_log = include_str!("../tests/fixtures/records/agy.jsonl");
                    assert!(harness.record_last_used(agy_log).is_some(), "agy");
                }
                "grok" => {
                    assert_eq!(
                        at,
                        Ok(record::RecordAt::Under {
                            dir: place.env.home.join(".grok/agent-host/projects"),
                            depth: 3,
                            path_ends_with: format!("/agent-transcripts/{name}/{name}.jsonl"),
                        })
                    );
                }
                // Its export, beside the terminal's launch folder: none where no folder is named.
                // What model it ran on is not read.
                id => {
                    assert_eq!(id, "devin");
                    assert!(at.as_ref().is_err_and(|why| why.contains("no launch folder was named")), "{at:?}");
                    let launch = record::RecordPlace { launch_dir: Some(Path::new("/launch/demo/w1")), ..place };
                    assert!(matches!(harness.record_at(&launch, name), Ok(record::RecordAt::File(_))));
                    assert_eq!(harness.record_entries("{\"type\":\"user\"}"), []);
                    for text in ["claude", "codex", "pi", "muse"].map(ran_on) {
                        assert_eq!(harness.record_last_used(text), None, "{id}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_flag_that_is_not_listed_or_is_listed_with_another_value_is_found() {
        let flags = [
            Flag { flag: "--model <model>", why: "only when the team member names a model" },
            Flag { flag: "--allowedTools mcp__cf-board,Bash(cf4 inbox)", why: "the board's own" },
            Flag { flag: "-c check=false", why: "one setting" },
        ];
        assert!(listed(&flags, "--model m"));
        assert!(listed(&flags, "--allowedTools mcp__cf-board,Bash(cf4 inbox)"));
        assert!(listed(&flags, "-c check=false"));
        // Not listed at all.
        assert!(!listed(&flags, "--yolo"));
        assert!(!listed(&flags, "SECRET=1"));
        // Listed, with another value: one more command allowed, a setting turned round.
        assert!(!listed(&flags, "--allowedTools mcp__cf-board,Bash(cf4 inbox),Bash(cf4 *)"));
        assert!(!listed(&flags, "-c check=true"));
    }

    #[test]
    fn all_adapters_satisfy_uniform_registry_contract() {
        let adapters = all();
        assert_eq!(adapters.len(), 7);
        for harness in adapters {
            let meta = harness.meta();
            assert_eq!(meta.id, harness.id());
            assert_eq!(meta.program, harness.program());
            assert!(!meta.display_name.is_empty());
            assert!(by_id(meta.id).is_some(), "by_id lookup failed for {}", meta.id);
            assert_eq!(
                meta.capabilities.can_generate_images,
                matches!(meta.id, "codex" | "agy" | "muse" | "grok"),
                "{}",
                meta.id
            );
            assert_eq!(meta.capabilities.can_generate_videos, matches!(meta.id, "muse" | "grok"), "{}", meta.id);
            assert_eq!(
                meta.capabilities.supports_mcp,
                matches!(meta.id, "claude" | "codex" | "muse" | "pi"),
                "{}",
                meta.id
            );
            // Only Claude Code asks about a folder's trust where no launch can say so.
            assert_eq!(meta.asks_folder_trust, meta.id == "claude", "{}", meta.id);
            let login: &[&str] = match meta.id {
                "claude" => &["auth", "login"],
                "codex" | "muse" | "grok" => &["login"],
                "devin" => &["--process-model", "in-process", "auth", "login"],
                _ => &[],
            };
            assert_eq!(meta.login_args, login, "{}", meta.id);
            assert_eq!(harness.board_link(), meta.id == "codex", "{}", meta.id);
        }
    }
}
