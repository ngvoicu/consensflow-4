use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::board::{BoardCall, BoardReply};
use crate::lease::DesktopLeaseSnapshot;
use crate::osc7501::Osc7501Record;

// Raised whenever an answer gains something a client must have: a client from before would
// wait for ever for an answer it cannot read, and at hello it is told the reason instead.
// 2: a showing of a pane has a number; the outcomes of starting and stopping a member.
// 3: a task has no copy, no picture of what it changed and no merge: accepting a task is
// accepting its result (the board does no git).
// 4: what was a seat is a member, in every name on the wire (the owner's "team" and "team
// members").
// 5: a team member may be a lead; a task says when it last changed; what was written to the
// person can be listed without being read.
// 6: a lead's feature is finished by its lead, checked by the Chief, or reopened; a task
// carries its check; every message of a project can be listed.
// 7: a Chief's or a lead's "do with your own hands"; a project's leads are started with it,
// and those that could not be are said.
// 8: a task given to a worker that is busy waits in line for it.
// 9: human approval required: what one team member writes to another waits for the person.
// 12: a Chief's or a lead's model changed within its harness starts its terminal again on its
// conversation once it is at rest (`MemberView::restarts_at_rest`).
// 13: no human approval (the owner, 2026-12-02); a message says why it was withheld; the nine
// roles; a Switch's recovery; a cut turn.
// 14: a role and tier holds one team member, its slot; a member may hold several roles at its
// tier (`MemberView::roles`); a backup of a member (`MemberView::backup_of`); the suggested team.
// 15: atomic `PaneAttached::replay_end_seq` watermark; private `DesktopLease` renewal token
// removed from public `DesktopLeaseHolder` snapshots.
pub const PROTOCOL_VERSION: u32 = 15;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PaneSummary {
    pub pane_id: String,
    pub alive: bool,
    pub exit_code: Option<i32>,
    pub cols: u16,
    pub rows: u16,
    #[ts(type = "number")]
    pub seq: u64,
    pub root_status: Option<Osc7501Record>,
    pub sub_statuses: Vec<Osc7501Record>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "op", rename_all = "camelCase")]
#[ts(export)]
pub enum HostRequest {
    Hello {
        protocol_version: u32,
        client_name: String,
    },
    Ping,
    PaneSpawn {
        program: String,
        args: Vec<String>,
        cwd: String,
        env: Vec<(String, String)>,
        cols: u16,
        rows: u16,
    },
    PaneList,
    PaneAttach {
        pane_id: String,
        #[ts(type = "number | null")]
        since_seq: Option<u64>,
    },
    /// Ends a showing of a pane. `attach` is the number the showing was given
    /// (`PaneAttached`): a showing that has since been replaced by another is not ended by
    /// it. Without a number, whichever showing this client has of the pane is ended.
    PaneDetach {
        pane_id: String,
        #[serde(default)]
        #[ts(type = "number | null")]
        attach: Option<u64>,
    },
    PaneInput {
        pane_id: String,
        data_base64: String,
    },
    PaneResize {
        pane_id: String,
        cols: u16,
        rows: u16,
    },
    PaneKill {
        pane_id: String,
    },
    DesktopLeaseAcquire {
        task_id: String,
        participant: String,
        #[ts(type = "number | null")]
        ttl_ms: Option<u64>,
    },
    /// Extends a held lease from now, by `ttl_ms` or by the time it was granted for.
    DesktopLeaseRenew {
        lease_id: String,
        #[ts(type = "number | null")]
        ttl_ms: Option<u64>,
    },
    DesktopLeaseRelease {
        lease_id: String,
    },
    DesktopLeaseForceStop,
    DesktopLeaseStatus,
    /// One call on the board. `member` is the pass a member's pane was handed at launch; without
    /// it the caller is the person. `project` names the project (its folder, a folder inside
    /// it, or its short name) for a caller that is not a member. `session` is what the harness
    /// calls the agent's own session, when the agent's call could tell: a harness whose door
    /// is a command of its own is reached by it.
    Board {
        member: Option<String>,
        project: Option<String>,
        call: BoardCall,
        #[serde(default)]
        session: Option<String>,
        /// Optional caller-scoped idempotency key for durable mutations across disconnects.
        #[serde(default)]
        #[ts(optional)]
        op_id: Option<String>,
    },
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum HostResponse {
    Hello {
        protocol_version: u32,
        host_version: String,
        host_pid: u32,
    },
    Pong,
    PaneSpawned {
        pane_id: String,
    },
    PaneList {
        panes: Vec<PaneSummary>,
    },
    PaneAttached {
        pane: PaneSummary,
        replay_base64: String,
        /// Exact byte sequence at the end of `replay_base64`, taken under the same pane lock as
        /// `replay_base64` so clients deduplicate live `PaneOutput` without dropping chunks.
        #[ts(type = "number")]
        replay_end_seq: u64,
        truncated: bool,
        /// This showing's number, to end it by. A client that shows a pane again while an
        /// earlier showing of it is still being ended has two; each ends only its own.
        #[ts(type = "number")]
        attach: u64,
    },
    DesktopLeaseGranted {
        lease_id: String,
        snapshot: DesktopLeaseSnapshot,
    },
    DesktopLeaseStatus {
        snapshot: DesktopLeaseSnapshot,
    },
    Board {
        // In a box: a board's answer is several times the size of any other.
        reply: Box<BoardReply>,
    },
    Ok,
    Error {
        code: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "event", rename_all = "camelCase")]
#[ts(export)]
pub enum HostEvent {
    PaneOutput {
        pane_id: String,
        #[ts(type = "number")]
        seq: u64,
        data_base64: String,
    },
    PaneStatus {
        pane_id: String,
        root_status: Option<Osc7501Record>,
        sub_statuses: Vec<Osc7501Record>,
    },
    PaneExited {
        pane_id: String,
        exit_code: Option<i32>,
    },
    /// Sent to a client that fell behind the pane's live output. `data_base64` is everything
    /// after the last byte that client was sent; when `truncated`, some output in between is
    /// gone from the scrollback, so the client resets its terminal before writing this.
    PaneResync {
        pane_id: String,
        #[ts(type = "number")]
        seq: u64,
        data_base64: String,
        truncated: bool,
    },
    DesktopLeaseChanged {
        snapshot: DesktopLeaseSnapshot,
    },
    /// Something on a project's board changed; a client that shows the board asks for it
    /// again. `change` counts up with every change for as long as the host runs, and a board
    /// says which number it is as of: a client that has a board as of this number or a later
    /// one need not ask. A client that fell behind is sent the latest number for every board.
    BoardChanged {
        project: String,
        #[ts(type = "number")]
        change: u64,
        /// The list of projects changed with it: a project was added, renamed or described.
        /// A client that shows the list asks for it again.
        #[serde(default)]
        listed: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::PROTOCOL_VERSION;

    /// The window's pages say the wire's version in one place of their own; it is this one.
    #[test]
    fn the_windows_pages_speak_the_wires_version() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps/ui/src/host/protocol.ts");
        let text = std::fs::read_to_string(path).unwrap();
        let said = text
            .lines()
            .find_map(|line| line.strip_prefix("export const PROTOCOL_VERSION = "))
            .and_then(|rest| rest.trim_end_matches(';').parse::<u32>().ok());
        assert_eq!(said, Some(PROTOCOL_VERSION), "{path}");
    }
}
