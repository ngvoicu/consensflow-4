use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::board::{BoardCall, BoardReply, MemberRole};
use crate::capabilities::{
    BrowserAuthSessionView, BrowserViewerInputEvent, BrowserViewerView, CapabilityMode, HostCapabilitiesView,
};
use crate::lease::DesktopLeaseSnapshot;
use crate::osc7501::Osc7501Record;
use crate::quota::QuotaStatusView;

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
// 18: Chief-centric team & cleanup (`v4.0.0-alpha.10`): removed ConsensFlow 3 import RPCs and
// `BoardCall::FeatureOpen`; added `BoardCall::MemberToBackup` and `MemberView::off` (`Off`);
// `RouteView::tier` is now `Option<Tier>` for tier-less routing (`lead`, `designer`); mandatory
// Chief, up to 2 Counsel, up to 5 Leads (with optional backups), Chief-only `own_hands`.
// 19: `v4.0.0-alpha.16`: added `SlotWait::Resting { member }` in `BoardView`, and task-scoped
// cursor-paginated `BoardCall::LogPage` / `BoardReply::LogPage`.
// 20: `v4.0.0-alpha.18`: removed the unpaginated `BoardCall::Log` / `BoardReply::Log` in favor of
// `BoardCall::LogPage` / `BoardReply::LogPage`.
// 21: removed `BoardCall::MemberNewSession`: a `BoardCall::MemberSwitch` onto what the member runs
// on now starts a new session, and its optional `skip_history` leaves out the hand-over. Later,
// additive under 21 (no bump): optional `TaskNew::for_feature`, and `TaskCancelled::cascaded` /
// `already_cancelled`, left out of the wire when empty. Also additive under 21 (no bump, so an
// older 21 host stays usable): the person's host-wide global rules, `BoardCall::GlobalRulesGet` /
// `GlobalRulesSet` and `BoardReply::GlobalRules` (its `notified` left out when empty), served by
// a host that advertises `"global-rules"`. `BoardCall::QuestionDismiss` is likewise additive,
// served by a host that advertises `"question-dismiss"`. So are a Counsel's
// `BoardCall::MessageRevise`, `MessageView::revision` and `MessageApprove::reviewed`, served by a
// host that advertises `"message-revise"`: a client that sends no `reviewed` approves only a
// draft never revised. And `ProjectAdd::new_project`, served by a host that advertises
// `"project-add-new"`: one from before reads a plain add, and makes no new project. And a task's
// execution outcome: `TaskFinish::outcome`, `TaskAccept::outcome`, `TaskCheck::outcome`,
// `TaskView::outcome` and `TaskView::outcome_needs`, each left out of the wire when there is none,
// served by a host that advertises `"task-outcomes"`: one from before drops a call's, and its
// finished task reads as a success.
// 22: every project has its Chief, and nobody has a "do with your own hands" (`v4.0.0-alpha.33`):
// removed `BoardCall::ProjectAdd`, which made a project with no team, and its capability
// `"project-add-new"`; `BoardCall::ProjectStart` alone makes a project, and the new
// `BoardCall::ProjectLookup` only finds the one in a folder. Removed `BoardCall::MemberHands` /
// `BoardReply::MemberHands`, and `own_hands` of `MemberAdd`, `MemberSpec` and `MemberView`.
// Later, additive under 22 (no bump, so an older 22 host stays usable): a project archived by the
// person, `ProjectView::archived` (left out of the wire when not), and `BoardCall::ProjectArchive`
// / `ProjectRestore` with `BoardReply::ProjectArchived` / `ProjectRestored`, served by a host that
// advertises `"project-archive"`. And `Osc7501Record::blocked_seq`, which tells one wait for the
// person in a terminal from the next, left out of the wire while the terminal does not wait.
// 23: single Architect / Advisor role (`architect`, retiring `advisor` as a selectable input while
// keeping stored `advisor` rows/receipts read-compatible via `stored_role`), up to 3 Counsel,
// `SlotWait::RulesConflict`, typed `GlobalRulesView` conflict/origin/archive fields, and durable
// person-only `BoardCall::GlobalRulesResolve` (`T-1479`, `v4.0.0-alpha.34`).
// Later, additive under 23 (no bump, so an older 23 host stays usable):
// - `"project-memory"`: project-scoped CF4 Memory (`BoardCall::MemorySearch`, `BoardCall::MemorySave`,
//   `BoardReply::MemorySearch`, `BoardReply::MemorySaved`, and optional `memory` on `TaskFinish` /
//   `TaskCheck`, left out of the wire when absent).
// - `"task-checks"`: optional non-blocking `checks` on `TaskNew` / `TaskEdit` / `TaskView` (left out
//   when absent/empty) and persisted blind-review isolation `blind` on `TaskNew` / `TaskView` (left
//   out when false).
// 24: `[OE-09]` simplified Architect / Advisor global rules: removed `BoardCall::GlobalRulesResolve`,
// `SlotWait::RulesConflict`, `RoleRulesConflict`, `RulesConflictChoice`, and
// `GlobalRulesView::{architect_origin, architect_conflict}` (keeping read-only
// `GlobalRulesView::architect_archive` outside active rules).
// 25: `v4.0.0-alpha.36` Foundation (`[BCU-09]` Computer Use + `[NS-05]` Native Specs import):
// retired legacy unauthenticated `HostRequest::DesktopLeaseAcquire`, `DesktopLeaseRenew`,
// `DesktopLeaseRelease`, and `HostResponse::DesktopLeaseGranted`; upgraded `DesktopLeaseState`,
// `DesktopLeaseHolder`, `DesktopLeaseWaiter`, `DesktopLeaseSnapshot`, and person-only desktop
// control requests (`DesktopLeaseStatus`, `DesktopLeaseForceStop` -> `DesktopStopAck`,
// `DesktopSuperviseArm`, `DesktopSuperviseRenew`); added `desktop` wire types, optional
// `HostCapabilitiesView::computer_runtime`, agent `BoardCall::DesktopRun` / `DesktopStatus` /
// `DesktopDone` (`"computer-use"` capability), and the previewed Native Specs import board calls
// with their wire types and capability.
// 26: `v4.0.0-alpha.38`: removed Native Specs import (its preview and apply board calls and replies,
// six wire types, and `"native-specs-import"` capability — export and every other Native Specs call
// stay as they were) and added typed `BrowserAction::FillFields` (`BrowserFillField` /
// `BrowserFillFieldResult` / optional batch receipt fields on `BrowserActionResult`).
// 27: `v4.0.0-alpha.39` independent team and owner recovery (m-6321). Both bounds move, so a 26
// client and a 27 host (or the reverse) get `ProtocolMismatch`: there is no compatibility mode.
// Removed backup pairs: `BoardCall::MemberToBackup` / `MemberBackup`, `backup_of` of `MemberSpec`
// and `MemberView`, `MemberRemoved::backup`, `PendingSwitchView::swap`, `MemberSwitched::moves`
// with `MoveView` / `MoveOutcome`, `TerminalView::moving_to`, `HeldWhy`, `BackupHold`, `NextTry`,
// `Coverage::Swapped` and `LimitView::{coverage, next}`; the cooldown fields of `MemberView`; and
// retry from messages (`HeldRetry`, `Message::held_retry`). Added the host's one availability
// decision (`MemberView::availability`: `Availability`, with `stopping` for a protected stop or a
// transfer that bars a launch, and `BlockAction`), `SlotWait::Blocked`, the person's
// `BoardCall::MemberRetry` / `MemberRetrySchedule` / `MemberRetryCancel`, each bound to the
// `RetryKey` (incident and retry version) its view showed, and role and tier reassignment
// (`TaskAssign::{role, tier}`, its `member` the person's alone). `MemberView::limit` is the
// person's alone.
// 28: `v4.0.0-alpha.42` adds per-host quota status, threshold settings and
// `SlotWait::QuotaThreshold`. Both peers must understand the new wait reason.
// 29: `v4.0.0-alpha.43` removes Leads, feature checks, removal handovers and TeamNotify.
// Only the person can reassign tasks. Designer uses the same tiers as every other taking role.
// Every route has a tier. Harnesses no longer advertise an image-generation flag.
// Additive under 29: "task-spec-links" allows optional TaskNew::specs to link Native Specs
// in the task creation transaction before dispatch.
// 30: the person's Default Team, one per host: `BoardCall::DefaultTeamGet` / `DefaultTeamSet` and
// `BoardReply::DefaultTeam` / `DefaultTeamSaved`, both about no project; a project's
// `BoardCall::TeamApplyDefault` and `BoardView::default_team_differing` (`TeamSlot`); and
// `BoardCall::MembersAdd` / `BoardReply::Members`, which adds several members or none.
// 31: `v4.0.0-alpha.52` adds the Counsel Consensus Group (`crate::consensus`): the Coordinator and
// participant marks of `MemberSpec`, `MemberAdd` and `MemberView`, `BoardCall::MemberConsensusSet`,
// the `BoardCall::Consensus*` calls and `BoardView::consensus`, the person's alone; the
// `consensus_coordinator` block of `GlobalRules`; and the Default Counsel a new project's form
// starts with (`BoardCall::DefaultCounselGet` / `DefaultCounselSet`).
// 32: adds the Video Designer role (`MemberRole::Video`) and `HarnessView::can_generate_videos`.
// Both peers must agree on the closed `MemberRole` enum.
pub const PROTOCOL_VERSION: u32 = 32;
pub const MIN_PROTOCOL_VERSION: u32 = 32;
/// Only send quota requests to a host advertising this capability.
pub const QUOTA_THRESHOLDS_CAPABILITY: &str = "quota-thresholds";
/// Only send `MemberMcpBind` and `MemberMcpReady` to a host advertising this capability.
pub const MEMBER_MCP_CAPABILITY: &str = "member-mcp";
/// Only send `BoardCall::ProjectArchive` and `BoardCall::ProjectRestore` to a host advertising
/// this capability: one from before does not know them.
pub const PROJECT_ARCHIVE_CAPABILITY: &str = "project-archive";
/// ProjectStart and MemberAdd accept existing session IDs for standing seats.
pub const CONTINUE_SESSION_ID_CAPABILITY: &str = "continue-session-id";
/// Only send `BoardCall::MemorySearch`, `BoardCall::MemorySave`, or optional `memory` on
/// `TaskFinish` to a host advertising this capability.
pub const PROJECT_MEMORY_CAPABILITY: &str = "project-memory";
/// Only send non-blocking `checks` on `TaskNew` / `TaskEdit` or `blind: true` on `TaskNew`
/// to a host advertising this capability.
pub const TASK_CHECKS_CAPABILITY: &str = "task-checks";
/// Only send non-empty `TaskNew::specs` to a host advertising this capability.
pub const TASK_SPEC_LINKS_CAPABILITY: &str = "task-spec-links";
/// Only send `HostCapabilitiesGet` / `HostCapabilitiesSet` / `HostCapabilitiesVerify` to a host
/// advertising this capability (`BCU-07`, additive on Protocol 24).
pub const HOST_CAPABILITIES_CAPABILITY: &str = "host-capabilities";
/// Only send `BoardCall::BrowserRun` / `BrowserDiagnose` or `HostRequest::BrowserAuth*` /
/// `BrowserViewer*` to a host advertising this capability (`BCU-08`, additive on Protocol 24).
pub const BROWSER_USE_CAPABILITY: &str = "browser-use";
/// Only send `BoardCall::NativeSpec*` calls to a host advertising this capability (`NS-01..04`,
/// additive on Protocol 24).
pub const NATIVE_SPECS_CAPABILITY: &str = "native-specs";
/// Only send `BoardCall::DesktopRun` / `DesktopStatus` / `DesktopDone` or person-only desktop
/// supervision/control requests to a host advertising this capability (`BCU-09`, Protocol 25).
pub const COMPUTER_USE_CAPABILITY: &str = "computer-use";
/// Only send extended `DesktopOp` variants (`Find`, `FocusWindow`, `FocusControl`, `PressKey`,
/// `Hotkey`, `Screenshot`, `Pointer`) or extended `InspectWindow` fields (`root_handle`,
/// `surface`) to a host advertising this capability alongside [`COMPUTER_USE_CAPABILITY`]
/// (`T-1929`, additive on Protocol 26).
pub const COMPUTER_USE_EXTENDED_CAPABILITY: &str = "computer-use-v2";
/// The host has the Counsel Consensus Group: `BoardCall::Consensus*`, `MemberConsensusSet`, the
/// consensus marks of `MemberAdd` and `ProjectStart`, and the Default Counsel (Protocol 31).
pub const CONSENSUS_GROUP_CAPABILITY: &str = "consensus-group";
/// The host finds Consensus rounds (`BoardCall::ConsensusSearch`), and a board holds only the last
/// of them (`ConsensusView::total_rounds`; additive on Protocol 31).
pub const CONSENSUS_SEARCH_CAPABILITY: &str = "consensus-search";
/// The host has Project Routines (`crate::routines`): only send `BoardCall::Routine*` to one that
/// advertises this. With it come `ProjectView::closed` and `BoardView::routines_attention`
/// (additive on Protocol 31).
pub const ROUTINES_CAPABILITY: &str = "routines";
/// A Counsel may list a project's routines and draft one for the person: only send
/// `BoardCall::RoutineDraft`, or a member's `BoardCall::RoutineList`, to a host that advertises this
/// (additive on Protocol 31).
pub const ROUTINE_DRAFT_CAPABILITY: &str = "routine-draft";
/// The host takes a routine with no schedule, which only the person runs
/// (`RoutineSchedule::is_on_demand`): only send a `BoardCall::RoutineSave` or `BoardCall::RoutineDraft`
/// of one to a host that advertises this (additive on Protocol 31).
pub const ROUTINE_ON_DEMAND_CAPABILITY: &str = "routine-on-demand";
/// The host has project threads (`ProjectView::workspace`): only send `BoardCall::ProjectThreadStart`,
/// or a `BoardCall::ProjectRename` of a workspace, to one that advertises this (additive on Protocol 31).
pub const PROJECT_THREADS_CAPABILITY: &str = "project-threads";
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

fn is_zero(count: &u32) -> bool {
    *count == 0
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
    MemberContextMissing,
    GrantInvalid,
    ScopeMismatch,
    PaneGone,
    PeerUnverified,
    ConnectionReplaced,
    LinkNotReady,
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
            Self::MemberContextMissing => "member-context-missing",
            Self::GrantInvalid => "grant-invalid",
            Self::ScopeMismatch => "scope-mismatch",
            Self::PaneGone => "pane-gone",
            Self::PeerUnverified => "peer-unverified",
            Self::ConnectionReplaced => "connection-replaced",
            Self::LinkNotReady => "link-not-ready",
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

/// One agent terminal that would be cut by restarting its host now (`UPD-17`): its turn is
/// under way, its harness's own command is running, or it has not settled at rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UpdateBlocker {
    pub project_slug: String,
    pub project_name: String,
    pub member: String,
    /// The task its terminal is for (`T-4`); none for a standing member's own terminal.
    pub task: Option<String>,
    /// `"turn in progress"`, `"command running"` or `"settling / not at rest"`.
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
        /// Requests global host-wide event pushes (`BoardChanged`, `DesktopLeaseChanged`,
        /// `BrowserAuthChanged`). Honored only for verified Person sessions outside team member
        /// terminals.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        subscribe_events: Option<bool>,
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
    /// Reads the host's authoritative Desktop Lease snapshot (`BCU-09`). Person-only and refused on
    /// `LocalCliProxy`.
    DesktopLeaseStatus,
    /// Immediately halts active desktop control, invalidates the controller epoch, and latches stop
    /// until explicitly re-armed (`BCU-09`). Person-only and refused on `LocalCliProxy`.
    DesktopLeaseForceStop {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        expected_host_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        expected_boot_id: Option<String>,
    },
    /// Arms person-supervised desktop control bound to this direct connection (`BCU-09`).
    /// Person-only and refused on `LocalCliProxy`.
    ///
    /// When `auto_restore` is `false` (explicit user click), persists `enabled = true`, clears
    /// `stop_latched`, and arms live supervision. When `auto_restore` is `true` (automatic
    /// reconnect/recovery), succeeds ONLY if persisted `enabled == true`, `!stop_latched`, no
    /// other controller is active, and the OS session is unlocked & eligible.
    DesktopSuperviseArm {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        expected_host_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        expected_boot_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        ttl_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        auto_restore: bool,
    },
    /// Renews the active person-supervised desktop control deadline on this connection (`BCU-09`).
    /// Person-only and refused on `LocalCliProxy`.
    DesktopSuperviseRenew {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        expected_host_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        expected_boot_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        ttl_ms: Option<u64>,
    },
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
    /// Prepare a dedicated local member MCP connection after Hello. Missing launch context
    /// can only report a failure. It never identifies the caller as the person.
    MemberMcpBind {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        member: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        role: Option<MemberRole>,
        // The previous link only when reconnecting the same child.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        prior: Option<u64>,
    },
    /// Confirm MCP initialization on the same connection that returned `MemberMcpBound`.
    MemberMcpReady,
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
    /// What a restart of this host would cut, across all its projects (`UPD-17`): for the
    /// person's updater only. Unconditional wire variant under protocol 17; supported when the
    /// host advertises `"update-readiness"` (an older host answers it with an error).
    UpdateReadiness,
    /// Read the host's current usage and threshold settings (person only).
    QuotaStatusGet,
    /// Update one verified scope's threshold (person only).
    QuotaThresholdSet {
        scope_key: String,
        enabled: bool,
        threshold_pct: u8,
    },
    /// Refresh one scope, or all refreshable sources when omitted (person only).
    QuotaRefresh {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        scope_key: Option<String>,
    },
    /// Reads per-host Browser Use / Computer Use settings and 6-harness status rows (`BCU-07`).
    /// Person-only, additive on Protocol 24 (`"host-capabilities"`).
    HostCapabilitiesGet,
    /// Updates per-host Browser Use / Computer Use settings (`BCU-07`).
    /// Person-only, additive on Protocol 24 (`"host-capabilities"`).
    HostCapabilitiesSet {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        browser_use: Option<CapabilityMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        computer_use: Option<CapabilityMode>,
    },
    /// Runs local zero-cost per-host capability verification probes (`BCU-07`).
    /// Person-only, additive on Protocol 24 (`"host-capabilities"`).
    HostCapabilitiesVerify,
    /// Provisions ConsensFlow's pinned host-private `playwright-core` runtime and revision-matched
    /// Chrome for Testing binary on this host, invalidates cached capability probes, runs a
    /// disposable self-test, and returns the refreshed [`HostCapabilitiesView`] (`m-5361`).
    /// Person-only, refused on `LocalCliProxy`, additive on Protocol 24 (`"host-capabilities"`).
    HostBrowserProvision,
    /// Reads the host-shared authenticated CF4 browser handover session state (`BCU-08`).
    /// Person-only, additive on Protocol 24 (`"browser-use"`).
    BrowserAuthStatus,
    /// Opens the host-shared CF4-managed persistent browser for manual owner sign-in (`BCU-08`,
    /// `m-6131`). When `focus_if_open` is `true` (`Show browser`), brings an already-open manual
    /// sign-in browser for the same sign-in to the front without restarting or discarding
    /// in-progress input, and refuses to interrupt an active sign-in for a different origin.
    /// Person-only, additive on Protocol 24 (`"browser-use"`).
    BrowserAuthOpen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        focus_if_open: bool,
    },
    /// Confirms owner sign-in completion and resumes agent access to the host-shared session (`BCU-08`).
    /// Person-only, additive on Protocol 24 (`"browser-use"`).
    BrowserAuthResume,
    /// Immediately fences and stops active authenticated browser sessions on this host (`BCU-08`).
    /// Person-only, additive on Protocol 24 (`"browser-use"`).
    BrowserAuthStop,
    /// Stops active sessions and wipes the host-shared local persistent browser profile (`BCU-08`).
    /// Person-only, additive on Protocol 24 (`"browser-use"`).
    BrowserAuthClear,
    /// Dismisses a pending agent-requested sign-in handover on this host (`m-5611`), returning
    /// `HostResponse::BrowserAuth { session }`. Person-only and refused on `LocalCliProxy`.
    BrowserLoginDismiss {
        request_id: String,
    },
    /// Starts an authenticated interactive viewer of a headless host's CF4 browser (`BCU-08`).
    /// Person-only, additive on Protocol 24 (`"browser-use"`).
    BrowserViewerStart {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        cols: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        rows: Option<u16>,
    },
    /// Delivers owner input to an active interactive remote browser viewer (`BCU-08`).
    /// Person-only, additive on Protocol 24 (`"browser-use"`).
    BrowserViewerInput {
        viewer_id: String,
        event: BrowserViewerInputEvent,
    },
    /// Stops an active interactive remote browser viewer (`BCU-08`).
    /// Person-only, additive on Protocol 24 (`"browser-use"`).
    BrowserViewerStop {
        viewer_id: String,
    },
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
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
    DesktopLeaseStatus {
        snapshot: DesktopLeaseSnapshot,
    },
    /// Acknowledgment for `HostRequest::DesktopLeaseForceStop`, distinguishing immediate receipt
    /// from confirmed teardown completion (`BCU-09`).
    DesktopStopAck {
        received: bool,
        completed: bool,
        snapshot: DesktopLeaseSnapshot,
    },
    /// Opaque connection number for reconnecting. The member still needs its launch pass.
    MemberMcpBound {
        #[ts(type = "number")]
        link: u64,
    },
    Board {
        // In a box: a board's answer is several times the size of any other.
        reply: Box<BoardReply>,
        /// How many messages to say wait, beside the reply: for a terminal whose hook between tool
        /// calls has not asked yet ([`crate::BoardCall::MidTurnCheck`]), or that has none, and once
        /// for each new one. No part of the reply, which is kept and given again without it.
        #[serde(default, skip_serializing_if = "is_zero")]
        #[ts(as = "Option<u32>", optional)]
        waiting: u32,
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
    /// `active_turns` is `blockers.len()`: every terminal that is not at rest counts.
    /// `open_projects` are the slugs, sorted, of projects not paused, and of any paused project
    /// that still has a live terminal.
    UpdateReadiness {
        active_turns: u32,
        blockers: Vec<UpdateBlocker>,
        open_projects: Vec<String>,
    },
    QuotaStatus {
        view: QuotaStatusView,
    },
    /// Per-host capability settings and 6-harness verification view (`BCU-07`).
    HostCapabilities {
        view: HostCapabilitiesView,
    },
    /// Authenticated CF4 browser handover session state (`BCU-08`).
    BrowserAuth {
        session: BrowserAuthSessionView,
    },
    /// Interactive remote browser viewer session state (`BCU-08`).
    BrowserViewer {
        session: BrowserViewerView,
    },
    /// Acknowledges delivered viewer input (`BCU-08`).
    BrowserViewerAck,
    /// Confirms interactive browser viewer teardown (`BCU-08`).
    BrowserViewerStopped,
    Ok,
    Error {
        code: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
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
    /// Updated host usage and thresholds for person connections only.
    QuotaChanged {
        view: QuotaStatusView,
    },
    /// Host-wide authenticated CF4 browser handover state or pending login request update
    /// (`m-5611`). Broadcast strictly to verified Person connections (never Counsel or members).
    BrowserAuthChanged {
        session: BrowserAuthSessionView,
    },
    /// One rendered frame from an authenticated interactive remote browser viewer (`BCU-08`).
    BrowserViewerFrame {
        viewer_id: String,
        #[ts(type = "number")]
        seq: u64,
        width: u16,
        height: u16,
        mime: String,
        data_base64: String,
    },
}

#[cfg(test)]
mod tests {
    use super::{
        negotiate_protocol, HostErrorCode, HostRequest, HostResponse, MemberRole, SessionMode, UpdateBlocker,
        CONSENSUS_GROUP_CAPABILITY, CONSENSUS_SEARCH_CAPABILITY, MEMBER_MCP_CAPABILITY, MIN_PROTOCOL_VERSION,
        PROJECT_THREADS_CAPABILITY, PROTOCOL_VERSION, ROUTINES_CAPABILITY, ROUTINE_DRAFT_CAPABILITY,
        ROUTINE_ON_DEMAND_CAPABILITY,
    };

    /// The window's pages say the wire's version in one place of their own; it is this one.
    #[test]
    fn the_windows_pages_speak_the_wires_version() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps/ui/src/host/protocol.ts");
        let text = std::fs::read_to_string(path).unwrap();
        for (name, value) in [("PROTOCOL_VERSION", PROTOCOL_VERSION), ("MIN_PROTOCOL_VERSION", MIN_PROTOCOL_VERSION)] {
            let expected = format!("export const {name} = {value};");
            assert!(text.lines().any(|line| line == expected), "missing {expected} in {path}");
        }
    }

    #[test]
    fn protocol_range_negotiation_picks_highest_overlap_and_rejects_disjoint() {
        assert_eq!(negotiate_protocol(14, 16, 15, 17), Some(16));
        assert_eq!(negotiate_protocol(15, 15, 15, 15), Some(15));
        assert_eq!(negotiate_protocol(12, 14, 15, 16), None);
        assert_eq!(negotiate_protocol(16, 14, 15, 16), None);
    }

    #[test]
    fn protocol_32_refuses_a_31_peer_either_way() {
        assert_eq!((MIN_PROTOCOL_VERSION, PROTOCOL_VERSION), (32, 32));
        assert_eq!(negotiate_protocol(31, 31, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION), None, "31 client, 32 host");
        assert_eq!(negotiate_protocol(MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, 31, 31), None, "32 client, 31 host");
        assert_eq!(
            negotiate_protocol(MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION),
            Some(32)
        );
        assert_eq!(HostErrorCode::ProtocolMismatch.as_str(), "protocol-mismatch");
        assert_eq!(serde_json::to_value(HostErrorCode::ProtocolMismatch).unwrap(), "protocol-mismatch");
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
            subscribe_events: Some(true),
        };
        let encoded = serde_json::to_string(&req).unwrap();
        let decoded: HostRequest = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, req);

        // Older minimal Hello payload still deserializes with None defaults.
        let minimal: HostRequest =
            serde_json::from_str(r#"{"op":"hello","protocol_version":15,"client_name":"cf4"}"#).unwrap();
        assert!(matches!(
            minimal,
            HostRequest::Hello {
                protocol_version: 15,
                min_protocol: None,
                max_protocol: None,
                subscribe_events: None,
                ..
            }
        ));

        let res: HostResponse =
            serde_json::from_str(r#"{"kind":"hello","protocol_version":15,"host_version":"4.0.0","host_pid":42}"#)
                .unwrap();
        assert!(matches!(res, HostResponse::Hello { protocol_version: 15, host_pid: 42, .. }));
    }

    #[test]
    fn quota_frames_round_trip_with_percent_used_and_optional_fields() {
        use super::{HostEvent, QuotaStatusView, QUOTA_THRESHOLDS_CAPABILITY};
        use serde_json::{from_value, json, to_value};

        assert_eq!(QUOTA_THRESHOLDS_CAPABILITY, "quota-thresholds");
        for (request, wire) in [
            (HostRequest::QuotaStatusGet, json!({"op":"quotaStatusGet"})),
            (
                HostRequest::QuotaThresholdSet { scope_key: "codex:work".into(), enabled: true, threshold_pct: 80 },
                json!({"op":"quotaThresholdSet","scope_key":"codex:work","enabled":true,"threshold_pct":80}),
            ),
            (HostRequest::QuotaRefresh { scope_key: None }, json!({"op":"quotaRefresh"})),
            (
                HostRequest::QuotaRefresh { scope_key: Some("codex:work".into()) },
                json!({"op":"quotaRefresh","scope_key":"codex:work"}),
            ),
        ] {
            assert_eq!(to_value(&request).unwrap(), wire);
            assert_eq!(from_value::<HostRequest>(wire).unwrap(), request);
        }

        let wire = json!({
            "sources": [{
                "scopeKey":"codex:work", "harness":"codex", "provider":"codex", "label":"Codex",
                "billingMode":"subscription", "support":"activePoll", "status":"measured", "freshness":"fresh",
                "usedPct":80.5, "windows":[{"id":"5h", "label":"5-hour", "usedPct":80.5, "resetsAtMs":1234}],
                "threshold":{"scopeKey":"codex:work", "enabled":true, "thresholdPct":80},
                "atThreshold":true, "canRefresh":true
            }, {
                "scopeKey":"claude:work", "harness":"claude", "provider":"claude", "label":"Claude Code",
                "billingMode":"unknown", "support":"passiveLive", "status":"unknown", "freshness":"unknown",
                "windows":[], "threshold":{"scopeKey":"claude:work", "enabled":false, "thresholdPct":90},
                "atThreshold":false, "canRefresh":false
            }],
            "capabilities":[{
                "harness":"codex", "displayName":"Codex", "support":"activePoll", "source":"app-server",
                "accountModes":"subscription", "windows":"5-hour", "freshnessRule":"stale after reset"
            }],
            "updatedAtMs":1000
        });
        let view: QuotaStatusView = from_value(wire.clone()).unwrap();
        assert_eq!(view.sources[0].used_pct, Some(80.5));
        assert_eq!(view.sources[1].used_pct, None);
        let response = HostResponse::QuotaStatus { view: view.clone() };
        let event = HostEvent::QuotaChanged { view };
        let reply = json!({"kind":"quotaStatus", "view":wire});
        let change = json!({"event":"quotaChanged", "view":wire});
        assert_eq!(to_value(&response).unwrap(), reply);
        assert_eq!(from_value::<HostResponse>(reply).unwrap(), response);
        assert_eq!(to_value(&event).unwrap(), change);
        assert_eq!(from_value::<HostEvent>(change).unwrap(), event);
    }

    #[test]
    fn member_mcp_wire_round_trips() {
        use serde_json::{from_value, json, to_value};

        // A v32 Hello that names no capabilities negotiates, but grants no member MCP capability.
        assert_eq!((MIN_PROTOCOL_VERSION, PROTOCOL_VERSION), (32, 32));
        assert_eq!(MEMBER_MCP_CAPABILITY, "member-mcp");
        let hello = json!({"kind":"hello", "protocol_version":32, "host_version":"4", "host_pid":1});
        assert!(matches!(
            from_value::<HostResponse>(hello).unwrap(),
            HostResponse::Hello { min_protocol, max_protocol, capabilities, .. }
                if capabilities.is_empty()
                    && negotiate_protocol(MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, min_protocol, max_protocol) == Some(32)
        ));

        let empty = HostRequest::MemberMcpBind { member: None, role: None, prior: None };
        assert_eq!(to_value(&empty).unwrap(), json!({"op":"memberMcpBind"}));
        assert_eq!(from_value::<HostRequest>(json!({"op":"memberMcpBind"})).unwrap(), empty);
        assert_eq!(
            from_value::<HostRequest>(json!({"op":"memberMcpBind", "member":null, "role":null, "prior":null})).unwrap(),
            empty
        );
        for (role, prior, expected) in [
            (MemberRole::Chief, None, json!({"op":"memberMcpBind", "member":"fixture", "role":"chief"})),
            (
                MemberRole::Worker,
                Some(u64::MAX),
                json!({"op":"memberMcpBind", "member":"fixture", "role":"worker", "prior":u64::MAX}),
            ),
        ] {
            let bind = HostRequest::MemberMcpBind { member: Some("fixture".into()), role: Some(role), prior };
            assert_eq!(to_value(&bind).unwrap(), expected);
            assert_eq!(from_value::<HostRequest>(expected).unwrap(), bind);
        }
        let ready = json!({"op":"memberMcpReady"});
        assert_eq!(to_value(HostRequest::MemberMcpReady).unwrap(), ready);
        assert_eq!(from_value::<HostRequest>(ready).unwrap(), HostRequest::MemberMcpReady);
        let bound = HostResponse::MemberMcpBound { link: u64::MAX };
        let reply = json!({"kind":"memberMcpBound", "link":u64::MAX});
        assert_eq!(to_value(&bound).unwrap(), reply);
        assert_eq!(from_value::<HostResponse>(reply).unwrap(), bound);
        assert!(from_value::<HostRequest>(json!({"op":"memberMcpBind", "prior":-1})).is_err());
        assert!(from_value::<HostResponse>(json!({"kind":"memberMcpBound"})).is_err());

        for (code, wire) in [
            (HostErrorCode::MemberContextMissing, "member-context-missing"),
            (HostErrorCode::GrantInvalid, "grant-invalid"),
            (HostErrorCode::ScopeMismatch, "scope-mismatch"),
            (HostErrorCode::PaneGone, "pane-gone"),
            (HostErrorCode::PeerUnverified, "peer-unverified"),
            (HostErrorCode::ConnectionReplaced, "connection-replaced"),
            (HostErrorCode::LinkNotReady, "link-not-ready"),
        ] {
            assert_eq!(code.as_str(), wire);
            assert_eq!(to_value(code).unwrap(), wire);
            assert_eq!(from_value::<HostErrorCode>(json!(wire)).unwrap(), code);
        }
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

    #[test]
    fn alpha35_capabilities_browser_and_native_specs_wire_round_trips() {
        use super::{
            HostEvent, BROWSER_USE_CAPABILITY, COMPUTER_USE_CAPABILITY, COMPUTER_USE_EXTENDED_CAPABILITY,
            HOST_CAPABILITIES_CAPABILITY, NATIVE_SPECS_CAPABILITY,
        };
        use crate::capabilities::{
            BrowserAuthSessionView, BrowserAuthState, BrowserRuntimeState, BrowserRuntimeStatusView,
            BrowserViewerInputEvent, BrowserViewerView, CapabilityMode, HostCapabilitiesSettings, HostCapabilitiesView,
            PersistentBrowserKind,
        };
        use crate::desktop::DesktopReadinessView;
        use crate::lease::{DesktopLeaseSnapshot, DesktopLeaseState};

        assert_eq!((MIN_PROTOCOL_VERSION, PROTOCOL_VERSION), (32, 32));
        assert_eq!(HOST_CAPABILITIES_CAPABILITY, "host-capabilities");
        assert_eq!(BROWSER_USE_CAPABILITY, "browser-use");
        assert_eq!(NATIVE_SPECS_CAPABILITY, "native-specs");
        assert_eq!(COMPUTER_USE_CAPABILITY, "computer-use");
        assert_eq!(COMPUTER_USE_EXTENDED_CAPABILITY, "computer-use-v2");
        assert_eq!(CONSENSUS_GROUP_CAPABILITY, "consensus-group");
        assert_eq!(CONSENSUS_SEARCH_CAPABILITY, "consensus-search");
        assert_eq!(ROUTINES_CAPABILITY, "routines");
        assert_eq!(ROUTINE_DRAFT_CAPABILITY, "routine-draft");
        assert_eq!(ROUTINE_ON_DEMAND_CAPABILITY, "routine-on-demand");
        assert_eq!(PROJECT_THREADS_CAPABILITY, "project-threads");

        // Legacy unauthenticated DesktopLeaseAcquire / Renew / Release and DesktopLeaseGranted are retired.
        for retired in [
            serde_json::json!({"op":"desktopLeaseAcquire","task_id":"T-1","participant":"w1","ttl_ms":null}),
            serde_json::json!({"op":"desktopLeaseRenew","lease_id":"l-1","ttl_ms":null}),
            serde_json::json!({"op":"desktopLeaseRelease","lease_id":"l-1"}),
        ] {
            assert!(serde_json::from_value::<HostRequest>(retired).is_err());
        }
        assert!(serde_json::from_value::<HostResponse>(serde_json::json!({
            "kind": "desktopLeaseGranted",
            "lease_id": "l-1",
            "snapshot": {}
        }))
        .is_err());

        let requests = [
            HostRequest::DesktopLeaseStatus,
            HostRequest::DesktopLeaseForceStop { expected_host_id: Some("h-1".into()), expected_boot_id: None },
            HostRequest::DesktopSuperviseArm {
                expected_host_id: Some("h-1".into()),
                expected_boot_id: Some("b-1".into()),
                ttl_ms: Some(3_000),
                auto_restore: false,
            },
            HostRequest::DesktopSuperviseArm {
                expected_host_id: Some("h-1".into()),
                expected_boot_id: Some("b-1".into()),
                ttl_ms: Some(3_000),
                auto_restore: true,
            },
            HostRequest::DesktopSuperviseRenew { expected_host_id: None, expected_boot_id: None, ttl_ms: Some(3_000) },
            HostRequest::HostCapabilitiesGet,
            HostRequest::HostCapabilitiesSet { browser_use: Some(CapabilityMode::ConsensFlow), computer_use: None },
            HostRequest::HostCapabilitiesVerify,
            HostRequest::HostBrowserProvision,
            HostRequest::BrowserAuthStatus,
            HostRequest::BrowserAuthOpen { url: Some("https://example.test".into()), focus_if_open: false },
            HostRequest::BrowserAuthOpen { url: Some("https://example.test".into()), focus_if_open: true },
            HostRequest::BrowserAuthResume,
            HostRequest::BrowserAuthStop,
            HostRequest::BrowserAuthClear,
            HostRequest::BrowserViewerStart { cols: Some(1280), rows: Some(800) },
            HostRequest::BrowserViewerInput {
                viewer_id: "v-1".into(),
                event: BrowserViewerInputEvent::MouseMove { x: 10, y: 20 },
            },
            HostRequest::BrowserViewerStop { viewer_id: "v-1".into() },
        ];
        for req in requests {
            let val = serde_json::to_value(&req).unwrap();
            assert_eq!(serde_json::from_value::<HostRequest>(val).unwrap(), req);
        }

        let responses = [
            HostResponse::DesktopLeaseStatus { snapshot: DesktopLeaseSnapshot::default() },
            HostResponse::DesktopStopAck {
                received: true,
                completed: true,
                snapshot: DesktopLeaseSnapshot {
                    host_id: "h-1".into(),
                    boot_id: "b-1".into(),
                    controller_epoch: 2,
                    state_revision: 5,
                    state: DesktopLeaseState::StoppedLatched,
                    armed: false,
                    enabled: false,
                    recovery_needed: false,
                    stop_latched: true,
                    cleanup_pending: false,
                    session_label: None,
                    holder: None,
                    queue: Vec::new(),
                    detail: Some("stopped by person".into()),
                },
            },
            HostResponse::HostCapabilities {
                view: HostCapabilitiesView {
                    settings: HostCapabilitiesSettings::default(),
                    rows: Vec::new(),
                    verified_at_ms: None,
                    host_platform: "macos/aarch64".into(),
                    is_headless: false,
                    auth_browser_supported: true,
                    browser_runtime: Some(BrowserRuntimeStatusView {
                        state: BrowserRuntimeState::Ready,
                        can_auto_provision: false,
                        pinned_playwright_version: "1.66.0".into(),
                        installed_playwright_version: Some("1.66.0".into()),
                        expected_chromium_revision: Some("1259".into()),
                        installed_chromium_revision: Some("1259".into()),
                        persistent_browser_kind: PersistentBrowserKind::VendorSigned,
                        persistent_browser_label: Some("Google Chrome".into()),
                        persistent_browser_notice: None,
                        disposable_verified: true,
                        manual_prerequisite: None,
                        detail: None,
                    }),
                    computer_runtime: Some(DesktopReadinessView {
                        session_class: "macos-aqua".into(),
                        engine_available: false,
                        engine_name: "none".into(),
                        engine_version: None,
                        semantic_supported: false,
                        image_supported: false,
                        input_supported: false,
                        availability: None,
                        accessibility_granted: None,
                        screen_recording_granted: None,
                        responsible_app: None,
                        evidence_level: "probe-only".into(),
                        relaunch_required: false,
                        reason: Some("adapter not installed".into()),
                        remediation: None,
                    }),
                },
            },
            HostResponse::BrowserAuth {
                session: BrowserAuthSessionView {
                    state: BrowserAuthState::Idle,
                    same_user_notice: None,
                    persistent_browser_kind: Some(PersistentBrowserKind::CftTrustedOnly),
                    persistent_browser_label: Some("Chrome for Testing".into()),
                    persistent_browser_notice: Some(
                        "Using Chrome for Testing (trusted content only; no vendor auto-updates).".into(),
                    ),
                    interactive_viewer_available: false,
                    viewer_token_active: false,
                    updated_at_ms: 42,
                    pending_login_requests: Vec::new(),
                    active_login_origin: None,
                },
            },
            HostResponse::BrowserViewer {
                session: BrowserViewerView { viewer_id: "v-1".into(), active: true, width: 1280, height: 800 },
            },
            HostResponse::BrowserViewerAck,
            HostResponse::BrowserViewerStopped,
        ];
        for res in responses {
            let val = serde_json::to_value(&res).unwrap();
            assert_eq!(serde_json::from_value::<HostResponse>(val).unwrap(), res);
        }

        let frame = HostEvent::BrowserViewerFrame {
            viewer_id: "v-1".into(),
            seq: 7,
            width: 1280,
            height: 800,
            mime: "image/png".into(),
            data_base64: "AAAA".into(),
        };
        let frame_val = serde_json::to_value(&frame).unwrap();
        assert_eq!(frame_val["event"], "browserViewerFrame");
        assert_eq!(serde_json::from_value::<HostEvent>(frame_val).unwrap(), frame);

        let dismiss = HostRequest::BrowserLoginDismiss { request_id: "login-1".into() };
        let dismiss_val = serde_json::to_value(&dismiss).unwrap();
        assert_eq!(dismiss_val["op"], "browserLoginDismiss");
        assert_eq!(dismiss_val["request_id"], "login-1");
        assert_eq!(serde_json::from_value::<HostRequest>(dismiss_val).unwrap(), dismiss);

        // `DesktopSuperviseArm.auto_restore` is additive and omitted when false for wire compatibility.
        let explicit_arm = HostRequest::DesktopSuperviseArm {
            expected_host_id: Some("h-1".into()),
            expected_boot_id: Some("b-1".into()),
            ttl_ms: Some(3_000),
            auto_restore: false,
        };
        let explicit_val = serde_json::to_value(&explicit_arm).unwrap();
        assert!(explicit_val.get("auto_restore").is_none());
        assert_eq!(serde_json::from_value::<HostRequest>(explicit_val).unwrap(), explicit_arm);
        let auto_arm = HostRequest::DesktopSuperviseArm {
            expected_host_id: Some("h-1".into()),
            expected_boot_id: Some("b-1".into()),
            ttl_ms: Some(3_000),
            auto_restore: true,
        };
        let auto_val = serde_json::to_value(&auto_arm).unwrap();
        assert_eq!(auto_val["auto_restore"], true);
        assert_eq!(serde_json::from_value::<HostRequest>(auto_val).unwrap(), auto_arm);

        let auth_ev = HostEvent::BrowserAuthChanged {
            session: BrowserAuthSessionView {
                state: BrowserAuthState::Idle,
                same_user_notice: None,
                persistent_browser_kind: None,
                persistent_browser_label: None,
                persistent_browser_notice: None,
                interactive_viewer_available: false,
                viewer_token_active: false,
                updated_at_ms: 99,
                pending_login_requests: Vec::new(),
                active_login_origin: None,
            },
        };
        let auth_ev_val = serde_json::to_value(&auth_ev).unwrap();
        assert_eq!(auth_ev_val["event"], "browserAuthChanged");
        assert_eq!(serde_json::from_value::<HostEvent>(auth_ev_val).unwrap(), auth_ev);

        // `BrowserAuthOpen.focus_if_open` is additive and omitted when false for wire compatibility.
        let open_default =
            HostRequest::BrowserAuthOpen { url: Some("https://example.test/login".into()), focus_if_open: false };
        let open_default_val = serde_json::to_value(&open_default).unwrap();
        assert!(open_default_val.get("focus_if_open").is_none());
        assert_eq!(serde_json::from_value::<HostRequest>(open_default_val).unwrap(), open_default);
        let open_focus =
            HostRequest::BrowserAuthOpen { url: Some("https://example.test/login".into()), focus_if_open: true };
        let open_focus_val = serde_json::to_value(&open_focus).unwrap();
        assert_eq!(open_focus_val["focus_if_open"], true);
        assert_eq!(serde_json::from_value::<HostRequest>(open_focus_val).unwrap(), open_focus);
    }
}
