//! How the host finds, read-only, the session a terminal's harness named itself where the board
//! has not heard the name from the agent (a turn paused before its hook ran, a Windows launch
//! with no hook): one walk of the harness's dated session folders, told by its adapter what a
//! session there is and whose it is ([`crate::Harness::session_scan`]).
//!
//! The walk, the reads and the claim are the host's; everything here is data and pure parsing.

use std::path::PathBuf;

/// Where a harness keeps its sessions, and how one of them is told from another's.
#[derive(Clone, Copy)]
pub struct SessionScan {
    /// The folder of `YYYY/MM/DD` day folders (UTC) a session is filed under as it begins.
    pub sessions_dir: fn(&crate::HostEnv<'_>) -> PathBuf,
    /// How a session sits in its day's folder.
    pub layout: SessionLayout,
    /// How the session of one terminal is told from another's.
    pub owner: SessionOwner,
    /// A session's id, and when it began where its name says, from the name of its entry in a
    /// day's folder alone; none for an entry that is no session.
    pub named: fn(&str) -> Option<SessionName>,
    /// What the beginnings of its files ([`SessionLayout`]) say of it: none for one that is
    /// not a session of the harness's own terminal (a child agent's).
    pub facts: fn(&[Option<String>]) -> Option<SessionFacts>,
}

impl std::fmt::Debug for SessionScan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionScan").field("layout", &self.layout).field("owner", &self.owner).finish()
    }
}

/// How one session sits in its day's folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionLayout {
    /// A file of its own, whose beginning says what it is (Codex's rollout).
    File,
    /// A folder of its own, holding these files: one of them at least is there, and their
    /// beginnings say whose it is (Muse Code's log and lock).
    Folder { files: &'static [&'static str] },
}

/// How the session of one terminal is told from another's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionOwner {
    /// By the folder it runs in (Codex): every terminal of a project runs in the same one, so
    /// another unnamed terminal of the harness in the same project leaves it unknown whose a
    /// session is.
    Cwd,
    /// By the process of the harness's own program (Muse Code), which is exact on the whole
    /// host. Where no process is read in it, the one fresh session there is, while no other
    /// unnamed terminal of the harness runs anywhere on the host.
    Pid,
}

/// What the name of a session's entry in its day's folder says of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionName {
    /// The session's id.
    pub id: String,
    /// When it began, in milliseconds since the epoch, where the name says it.
    pub began_ms: Option<u64>,
}

/// What the beginning of a session's files says of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionFacts {
    /// The session's id as its file says it: it is to be the one its name says.
    pub id: Option<String>,
    /// The folder it runs in.
    pub cwd: Option<String>,
    /// The process of the harness's program that runs it.
    pub pid: Option<u64>,
    /// When it began, in milliseconds since the epoch.
    pub began_ms: Option<u64>,
}
