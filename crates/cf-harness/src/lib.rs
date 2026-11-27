//! One module per harness.
//!
//! An adapter turns "start this seat here" into the exact program, arguments, environment and
//! files of one launch, and says how a message gets in and how the harness's status is to be
//! read. Everything an adapter passes is added for the one launch: none of the person's own
//! harness settings are written, and nothing the harness does by itself is switched off.

use std::path::{Path, PathBuf};

pub mod pi;

pub use pi::Pi;

/// The board's MCP server, added beside the person's own servers for one launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// What the host asks an adapter to launch.
#[derive(Debug, Clone)]
pub struct SeatLaunch<'a> {
    pub model: Option<&'a str>,
    /// The person's own arguments for this seat, passed on as they are, last.
    pub args: &'a [String],
    pub cwd: &'a Path,
    /// Whether `cwd` is a copy ConsensFlow made of the project. A copy is trusted for the one
    /// launch by the harness's own flag; the project's own folder is left to the person.
    pub in_copy: bool,
    /// A folder the host made for this one launch. The adapter's files go here.
    pub launch_dir: &'a Path,
    /// Settings that must reach the commands the agent itself runs. Each adapter hands them
    /// over the way its harness needs.
    pub agent_env: &'a [(String, String)],
    pub mcp: Option<&'a McpServer>,
    /// What the agent is told about its place on the board, added to the harness's own
    /// instructions for this launch.
    pub role_brief: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchFile {
    pub path: PathBuf,
    pub contents: String,
}

/// How the board's one line gets into the harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryDoor {
    /// Typed into the terminal, then Enter after a pause.
    TypedLine { enter_after_ms: u64 },
    /// Written to this file, which the harness's own extension hands in. Nothing is typed, so
    /// a half-written message in the prompt is left as it is.
    File { path: PathBuf },
}

/// How the harness's status is read. All six report it themselves (OSC 7501); what differs
/// is how long a harness must stay idle before it is taken to be idle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusSource {
    pub settle_ms: u64,
}

/// One launch, complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub files: Vec<LaunchFile>,
    pub door: DeliveryDoor,
    pub status: StatusSource,
}

/// One thing an adapter adds to a launch, and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flag {
    pub flag: &'static str,
    pub why: &'static str,
}

pub trait Harness: Send + Sync {
    /// The short name a seat names its harness by.
    fn id(&self) -> &'static str;
    /// Everything this adapter adds to a launch, listed in one place.
    fn flags(&self) -> &'static [Flag];
    fn launch(&self, seat: &SeatLaunch<'_>) -> LaunchSpec;
}
