use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::board::{BoardCall, BoardReply, MemberRole, Tier};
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
// removed from public `DesktopLeaseHolder` snapshots; negotiated `[min_protocol, max_protocol]`
// handshake with host identity/capabilities; prioritized control/display lanes & chunked replays.
// 16: Alpha 2 contract: `MemberAdd::own_hands`, `TaskNew::after` & `TaskView::continue_from`,
// `BoardCall::MemberNewSession`, structured cursor-paginated `History` (Chief/Lead/Worker),
// unconditional `MigrationPreviewCf3`/`MigrationImportCf3` + `"cf3-import"` host capability,
// and removal of `"Suggest a team"` (`SuggestedTeam`) and multi-role sharing (`MemberRole`/`roles`).
// 17: `BoardCall::ProjectRemove` and `BoardReply::ProjectRemoved`. Later, additive under 17
// (no bump, so an older 17 host stays usable): unconditional `HostRequest::UpdateReadiness` /
// `HostResponse::UpdateReadiness`, served by a host that advertises `"update-readiness"`.
pub const PROTOCOL_VERSION: u32 = 17;
pub const MIN_PROTOCOL_VERSION: u32 = 17;
/// Hard ceiling on a single client request or chunked replay wire frame (1 MiB, `RM-01`/`RM-02`).
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
/// Maximum raw byte payload inside a single `PaneAttached` / `PaneReplayChunk` replay frame (256 KiB).
pub const REPLAY_CHUNK_BYTES: usize = 256 * 1024;

fn default_protocol_version() -> u32 {
    PROTOCOL_VERSION
}

fn default_path_sep() -> String {
    "/".to_owned()
}

fn default_max_frame_bytes() -> u64 {
    MAX_FRAME_BYTES as u64
}

/// How the connecting client is reaching this host (`RM-01`/`RM-03`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SessionMode {
    #[default]
    Local,
    RemoteDesktop,
    RemoteCli,
}

/// Typed wire error codes returned in `HostResponse::Error { code, .. }` (`RM-01`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum HostErrorCode {
    HandshakeRequired,
    ProtocolMismatch,
    AuthRequired,
    FrameTooLarge,
    InvalidFrame,
    NotAllowed,
    PaneNotFound,
    SpawnFailed,
    WriteFailed,
    ResizeFailed,
    BadBase64,
    LeaseFailed,
    LeaseRenewFailed,
    LeaseReleaseFailed,
    NoBoard,
    BoardFailed,
    FsError,
}

impl HostErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HandshakeRequired => "handshake-required",
            Self::ProtocolMismatch => "protocol-mismatch",
            Self::AuthRequired => "auth-required",
            Self::FrameTooLarge => "frame-too-large",
            Self::InvalidFrame => "invalid-frame",
            Self::NotAllowed => "not-allowed",
            Self::PaneNotFound => "pane-not-found",
            Self::SpawnFailed => "spawn-failed",
            Self::WriteFailed => "write-failed",
            Self::ResizeFailed => "resize-failed",
            Self::BadBase64 => "bad-base64",
            Self::LeaseFailed => "lease-failed",
            Self::LeaseRenewFailed => "lease-renew-failed",
            Self::LeaseReleaseFailed => "lease-release-failed",
            Self::NoBoard => "no-board",
            Self::BoardFailed => "board-failed",
            Self::FsError => "fs-error",
        }
    }
}

/// Negotiates the highest mutually supported protocol version between client `[c_min, c_max]`
/// and host `[h_min, h_max]`. Returns `None` when the ranges do not overlap.
pub fn negotiate_protocol(c_min: u32, c_max: u32, h_min: u32, h_max: u32) -> Option<u32> {
    if c_min > c_max || h_min > h_max {
        return None;
    }
    let low = c_min.max(h_min);
    let high = c_max.min(h_max);
    (low <= high).then_some(high)
}

/// One directory or file entry returned by `HostRequest::FsList` (`RM-07`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

/// One filesystem root or quick-jump location returned by `HostRequest::FsRoots` (`RM-07`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FsRoot {
    pub label: String,
    pub path: String,
}

/// Preview of one team member mapped from a ConsensFlow 3 database (`A2-19`, unconditional wire type).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Cf3MemberPreview {
    pub name: String,
    pub role: MemberRole,
    pub tier: Option<Tier>,
    pub harness: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub own_hands: bool,
    pub backup_of: Option<String>,
}

/// Preview of one project discovered in a ConsensFlow 3 database (`A2-19`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Cf3ProjectPreview {
    #[ts(type = "number")]
    pub cf3_id: i64,
    pub name: String,
    pub dir: String,
    pub description: Option<String>,
    pub dir_exists: bool,
    pub already_exists: bool,
    pub importable: bool,
    pub members: Vec<Cf3MemberPreview>,
    pub warnings: Vec<String>,
}

/// One project imported into CF4 (in paused state, zero terminals started, `A2-19`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Cf3ImportedProject {
    #[ts(type = "number")]
    pub cf3_id: i64,
    pub slug: String,
    pub name: String,
    pub dir: String,
    pub members_imported: u32,
    pub warnings: Vec<String>,
}

/// One agent terminal that would be cut by restarting its host now (`UPD-17`): its turn is
/// under way, its harness's own command is running, or it has not settled at rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UpdateBlocker {
    pub project_slug: String,
    pub project_name: String,
    pub member: String,
    /// The task its terminal is for (`T-4`); none for a Chief's or a lead's own terminal.
    pub task: Option<String>,
    /// `"turn in progress"`, `"command running"` or `"settling / not at rest"`.
    pub reason: String,
}

/// One CF3 project skipped during import and why (`A2-19`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Cf3SkippedProject {
    #[ts(type = "number")]
    pub cf3_id: i64,
    pub name: String,
    pub dir: String,
    pub reason: String,
}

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
        #[serde(default)]
        #[ts(optional)]
        min_protocol: Option<u32>,
        #[serde(default)]
        #[ts(optional)]
        max_protocol: Option<u32>,
        #[serde(default)]
        #[ts(optional)]
        client_version: Option<String>,
        #[serde(default)]
        #[ts(optional)]
        session_mode: Option<SessionMode>,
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
    /// Lists the host's home folder and filesystem roots for remote folder browsing (`RM-07`).
    FsRoots,
    /// Lists directory entries on the host (expanding `~` on the host, paginated, `RM-07`).
    FsList {
        path: String,
        #[serde(default)]
        #[ts(optional)]
        cursor: Option<u32>,
        #[serde(default)]
        #[ts(optional)]
        limit: Option<u32>,
    },
    /// Checks whether a path exists and is a readable/writable directory on the host (`RM-07`).
    FsCheck {
        path: String,
    },
    /// Spawns a private ephemeral PTY running a harness's interactive login command on the host
    /// (excluded from ledger history, board events, and logs, `RM-08`).
    LoginPaneSpawn {
        harness: String,
        cols: u16,
        rows: u16,
    },
    /// Read-only preview of projects & active members in a ConsensFlow 3 database (`A2-19`).
    /// Unconditional wire variant; supported when host advertises `"cf3-import"`.
    MigrationPreviewCf3 {
        #[serde(default)]
        #[ts(optional)]
        db_path: Option<String>,
    },
    /// Imports selected CF3 projects into CF4 in paused state with zero terminals started (`A2-19`).
    /// Empty `project_dirs` imports every eligible project not already present in CF4.
    MigrationImportCf3 {
        #[serde(default)]
        #[ts(optional)]
        db_path: Option<String>,
        #[serde(default)]
        project_dirs: Vec<String>,
    },
    /// What a restart of this host would cut, across all its projects (`UPD-17`): for the
    /// person's updater only. Unconditional wire variant under protocol 17; supported when the
    /// host advertises `"update-readiness"` (an older host answers it with an error).
    UpdateReadiness,
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum HostResponse {
    Hello {
        protocol_version: u32,
        #[serde(default = "default_protocol_version")]
        min_protocol: u32,
        #[serde(default = "default_protocol_version")]
        max_protocol: u32,
        #[serde(default)]
        host_id: String,
        #[serde(default)]
        boot_id: String,
        host_version: String,
        host_pid: u32,
        #[serde(default)]
        os: String,
        #[serde(default)]
        arch: String,
        #[serde(default)]
        hostname: String,
        #[serde(default)]
        home_dir: String,
        #[serde(default = "default_path_sep")]
        path_sep: String,
        #[serde(default)]
        capabilities: Vec<String>,
        #[serde(default = "default_max_frame_bytes")]
        #[ts(type = "number")]
        max_frame_bytes: u64,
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
        /// When `true`, `replay_base64` is empty and the replay follows in `<=256 KiB`
        /// [`HostEvent::PaneReplayChunk`] frames ending with `done: true` (`RM-02`).
        #[serde(default)]
        replay_chunked: bool,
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
    FsRoots {
        home: String,
        path_sep: String,
        roots: Vec<FsRoot>,
    },
    FsList {
        path: String,
        parent: Option<String>,
        entries: Vec<FsEntry>,
        next_cursor: Option<u32>,
        error: Option<String>,
    },
    FsCheck {
        path: String,
        exists: bool,
        is_dir: bool,
        readable: bool,
        writable: bool,
        error: Option<String>,
    },
    MigrationPreviewCf3 {
        db_path: String,
        projects: Vec<Cf3ProjectPreview>,
    },
    MigrationImportCf3 {
        imported: Vec<Cf3ImportedProject>,
        skipped: Vec<Cf3SkippedProject>,
    },
    /// `active_turns` is `blockers.len()`: every terminal that is not at rest counts.
    /// `open_projects` are the slugs, sorted, of projects not paused, and of any paused project
    /// that still has a live terminal.
    UpdateReadiness {
        active_turns: u32,
        blockers: Vec<UpdateBlocker>,
        open_projects: Vec<String>,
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
        /// Starting byte offset (`start_seq..seq`) so clients detect any sequence gap (`RM-02`).
        #[serde(default)]
        #[ts(type = "number")]
        start_seq: u64,
        #[ts(type = "number")]
        seq: u64,
        data_base64: String,
    },
    /// Chunked replay/resync frame (<=256 KiB raw bytes per frame, `RM-02`) emitted when
    /// scrollback exceeds a single wire chunk.
    PaneReplayChunk {
        pane_id: String,
        #[ts(type = "number")]
        attach: u64,
        #[ts(type = "number")]
        start_seq: u64,
        #[ts(type = "number")]
        end_seq: u64,
        data_base64: String,
        done: bool,
        truncated: bool,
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
    use super::{
        negotiate_protocol, HostErrorCode, HostRequest, HostResponse, SessionMode, UpdateBlocker, PROTOCOL_VERSION,
    };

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

    #[test]
    fn protocol_range_negotiation_picks_highest_overlap_and_rejects_disjoint() {
        assert_eq!(negotiate_protocol(14, 16, 15, 17), Some(16));
        assert_eq!(negotiate_protocol(15, 15, 15, 15), Some(15));
        assert_eq!(negotiate_protocol(12, 14, 15, 16), None);
        assert_eq!(negotiate_protocol(16, 14, 15, 16), None);
    }

    #[test]
    fn hello_round_trip_and_error_codes_match_wire_names() {
        assert_eq!(HostErrorCode::HandshakeRequired.as_str(), "handshake-required");
        assert_eq!(HostErrorCode::ProtocolMismatch.as_str(), "protocol-mismatch");
        assert_eq!(HostErrorCode::FrameTooLarge.as_str(), "frame-too-large");

        let req = HostRequest::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_name: "desktop".into(),
            min_protocol: Some(15),
            max_protocol: Some(16),
            client_version: Some("4.0.0-alpha.1".into()),
            session_mode: Some(SessionMode::RemoteDesktop),
        };
        let encoded = serde_json::to_string(&req).unwrap();
        let decoded: HostRequest = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, req);

        // Older minimal Hello payload still deserializes with None defaults.
        let minimal: HostRequest =
            serde_json::from_str(r#"{"op":"hello","protocol_version":15,"client_name":"cf4"}"#).unwrap();
        assert!(matches!(
            minimal,
            HostRequest::Hello { protocol_version: 15, min_protocol: None, max_protocol: None, .. }
        ));

        let res: HostResponse =
            serde_json::from_str(r#"{"kind":"hello","protocol_version":15,"host_version":"4.0.0","host_pid":42}"#)
                .unwrap();
        assert!(matches!(res, HostResponse::Hello { protocol_version: 15, host_pid: 42, .. }));
    }

    #[test]
    fn update_readiness_wire_shape() {
        let req = serde_json::to_value(HostRequest::UpdateReadiness).unwrap();
        assert_eq!(req, serde_json::json!({ "op": "updateReadiness" }));

        let res = HostResponse::UpdateReadiness {
            active_turns: 1,
            blockers: vec![UpdateBlocker {
                project_slug: "demo".into(),
                project_name: "Demo".into(),
                member: "w1".into(),
                task: Some("T-4".into()),
                reason: "turn in progress".into(),
            }],
            open_projects: vec!["demo".into()],
        };
        let value = serde_json::to_value(&res).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "kind": "updateReadiness",
                "active_turns": 1,
                "blockers": [{
                    "projectSlug": "demo",
                    "projectName": "Demo",
                    "member": "w1",
                    "task": "T-4",
                    "reason": "turn in progress"
                }],
                "open_projects": ["demo"]
            })
        );
        assert_eq!(serde_json::from_value::<HostResponse>(value).unwrap(), res);
    }
}
