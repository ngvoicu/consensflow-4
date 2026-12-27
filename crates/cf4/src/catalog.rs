//! Single member-facing command catalog for CLI and MCP parity (`ARCH-18`).
//!
//! Every board operation available to a team member is declared once here with its MCP tool name,
//! CLI verb, role visibility, JSON schema, argument validation, and structured error code. Both
//! `cf4 mcp` and parity tests read from this single table so CLI and MCP can never drift apart.

use cf_engine::text::BriefRole;
use cf_proto::{
    BoardCall, BoardTaskFilter, MemberRole, MemoryContribution, MemoryKind, MemoryLimitation, MemoryTopic,
    MemoryVerdict, TaskOutcome, Tier,
};
use serde_json::{json, Value};

/// Structured error returned when validating or dispatching a catalog operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogError {
    pub code: &'static str,
    pub message: String,
    /// A genuine board refusal's own code from the host (`_meta.hostCode`), allowlisted in
    /// [`HOST_REASONS`]; none for anything else.
    pub host_code: Option<&'static str>,
}

impl CatalogError {
    pub const UNKNOWN_TOOL: &'static str = "UNKNOWN_TOOL";
    pub const MISSING_ARGUMENT: &'static str = "MISSING_ARGUMENT";
    pub const INVALID_ARGUMENT: &'static str = "INVALID_ARGUMENT";
    pub const BOARD_REFUSED: &'static str = "BOARD_REFUSED";
    /// The board's store or the host's own handling failed, or the host gave a code this `cf4`
    /// does not know.
    pub const BOARD_FAILED: &'static str = "BOARD_FAILED";
    /// The host on the socket runs no board.
    pub const NO_BOARD: &'static str = "NO_BOARD";
    // The member's own board connection (`board-connection` reason table).
    pub const MEMBER_CONTEXT_MISSING: &'static str = "MEMBER_CONTEXT_MISSING";
    pub const GRANT_INVALID: &'static str = "GRANT_INVALID";
    pub const SCOPE_MISMATCH: &'static str = "SCOPE_MISMATCH";
    pub const PANE_GONE: &'static str = "PANE_GONE";
    pub const PEER_UNVERIFIED: &'static str = "PEER_UNVERIFIED";
    pub const CONNECTION_REPLACED: &'static str = "CONNECTION_REPLACED";
    pub const LINK_NOT_READY: &'static str = "LINK_NOT_READY";
    // `cf4`'s own: what happened to the connection, with no word from the host.
    pub const HOST_UNAVAILABLE: &'static str = "HOST_UNAVAILABLE";
    pub const HOST_CLOSED: &'static str = "HOST_CLOSED";
    pub const HOST_TIMEOUT: &'static str = "HOST_TIMEOUT";
    pub const HOST_PROTOCOL: &'static str = "HOST_PROTOCOL";
    pub const HOST_UNSUPPORTED: &'static str = "HOST_UNSUPPORTED";
    /// `cf4 spec export --out`: the bundle came back, and was not written whole.
    pub const EXPORT_NOT_WRITTEN: &'static str = "EXPORT_NOT_WRITTEN";

    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), host_code: None }
    }

    /// Formats the error as `[CODE] message` for tool output text.
    pub fn display_text(&self) -> String {
        format!("[{}] {}", self.code, self.message)
    }
}

/// One error code the host may answer a board call with (`HostResponse::Error { code }`), as
/// `cf4` serves it. Only a code in [`HOST_REASONS`] is ever passed on; any other is served as
/// [`UNKNOWN_HOST_CODE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostReason {
    /// The host's word on the wire, matched exactly.
    pub wire: &'static str,
    /// What MCP gives as `_meta.errorCode`, and the command line as the code.
    pub code: &'static str,
    /// What is said in place of the host's own words. `None` only for a genuine board refusal,
    /// whose words are the board's answer and are kept, and whose `wire` goes as `hostCode`.
    pub says: Option<&'static str>,
}

/// Every host code `cf4` knows, and how it is served. The genuine refusals are
/// `BoardError::code` (`cf-engine` `board/mod.rs`) and the server's refusal of a call only the
/// person may make; the route codes are `board-connection`'s; the rest are the host's own
/// (`HostErrorCode`, and the remote proxy's `proxy-disconnected`).
///
/// The words are of this attempt alone: where the host did not take it, that it did not;
/// where it may have, that this is not known and the board is to be looked at first. They name
/// no remedy that may not be the one (no restart, no blind call again).
pub const HOST_REASONS: &[HostReason] = &[
    // A genuine board refusal: the board's own words, with its code.
    HostReason { wire: "not-allowed", code: CatalogError::BOARD_REFUSED, says: None },
    HostReason { wire: "not-found", code: CatalogError::BOARD_REFUSED, says: None },
    HostReason { wire: "refused", code: CatalogError::BOARD_REFUSED, says: None },
    HostReason { wire: "slot-taken", code: CatalogError::BOARD_REFUSED, says: None },
    // The member's own board connection, refused before the call was looked at.
    HostReason {
        wire: "member-context-missing",
        code: CatalogError::MEMBER_CONTEXT_MISSING,
        says: Some(
            "this connection carries no team member's pass, so the board cannot tell who is calling and did not \
             take this attempt.",
        ),
    },
    HostReason {
        wire: "grant-invalid",
        code: CatalogError::GRANT_INVALID,
        says: Some(
            "this connection's pass is not this terminal's current one, so the board did not take this attempt.",
        ),
    },
    HostReason {
        wire: "scope-mismatch",
        code: CatalogError::SCOPE_MISMATCH,
        says: Some(
            "this connection is not for the task or role this terminal now holds, so the board did not take this \
             attempt.",
        ),
    },
    HostReason {
        wire: "pane-gone",
        code: CatalogError::PANE_GONE,
        says: Some(
            "this team member's terminal run has ended, or the host is closing, so the board did not take this \
             attempt.",
        ),
    },
    HostReason {
        wire: "peer-unverified",
        code: CatalogError::PEER_UNVERIFIED,
        says: Some(
            "the board could not confirm that this connection comes from this team member's own terminal, so it \
             did not take this attempt.",
        ),
    },
    HostReason {
        wire: "connection-replaced",
        code: CatalogError::CONNECTION_REPLACED,
        says: Some(
            "a newer board connection of this terminal replaced this one, so the board did not take this attempt.",
        ),
    },
    HostReason {
        wire: "link-not-ready",
        code: CatalogError::LINK_NOT_READY,
        says: Some("this board connection was not ready yet, so the board did not take this attempt."),
    },
    // The board's store, or the host's own handling.
    HostReason {
        wire: "store-failed",
        code: CatalogError::BOARD_FAILED,
        says: Some(
            "the board could not read or save its records. Whether this attempt was done is not known: \
             look at the board before sending it again.",
        ),
    },
    HostReason {
        wire: "board-failed",
        code: CatalogError::BOARD_FAILED,
        says: Some(
            "the board failed while handling this attempt. Whether this attempt was done is not known: \
             look at the board before sending it again.",
        ),
    },
    HostReason {
        wire: "no-board",
        code: CatalogError::NO_BOARD,
        says: Some("the host on this socket runs no board, so it did not take this attempt."),
    },
    // The host could not take the request as it was sent.
    HostReason {
        wire: "handshake-required",
        code: CatalogError::HOST_PROTOCOL,
        says: Some("the host did not take this attempt as cf4 sent it."),
    },
    HostReason {
        wire: "protocol-mismatch",
        code: CatalogError::HOST_PROTOCOL,
        says: Some("the host is of another ConsensFlow 4 and did not take this attempt."),
    },
    HostReason {
        wire: "invalid-frame",
        code: CatalogError::HOST_PROTOCOL,
        says: Some("the host did not take this attempt as cf4 sent it."),
    },
    HostReason {
        wire: "frame-too-large",
        code: CatalogError::HOST_PROTOCOL,
        says: Some("the request is larger than the host takes, so it did not take this attempt."),
    },
    // A remote machine's proxy lost its line to the host under the call.
    HostReason {
        wire: "proxy-disconnected",
        code: CatalogError::HOST_CLOSED,
        says: Some(
            "the remote host's line closed before it answered. Whether this attempt was done is not known: \
             look at the board before sending it again.",
        ),
    },
];

/// What is said for a code the host gave that is not in [`HOST_REASONS`] (unknown, empty or
/// malformed): its words are not shown, and its code is not passed on.
pub const UNKNOWN_HOST_CODE: HostReason = HostReason {
    wire: "",
    code: CatalogError::BOARD_FAILED,
    says: Some(
        "the host refused this attempt for a reason this cf4 does not know. Whether this attempt was done is \
         not known: look at the board before sending it again.",
    ),
};

/// The host's `wire` code as `cf4` knows it: its entry in [`HOST_REASONS`], matched exactly (no
/// trimming, no case folding). None for any other, which is served as [`UNKNOWN_HOST_CODE`].
pub fn host_reason(wire: &str) -> Option<HostReason> {
    HOST_REASONS.iter().find(|reason| reason.wire == wire).copied()
}

/// Which team roles are offered an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    /// Every classified member.
    All,
    /// Chief only.
    ChiefOnly,
    /// Standing persistent seats (Chief and Counsel).
    Standing,
    /// Counsel only (read-only advisor: paged message history, its own drafts to the Chief, and
    /// routines drafted for the user).
    CounselOnly,
    /// All task-taking roles.
    Holders,
    /// Everyone except Counsel.
    NotCounsel,
    /// The Consensus Coordinator only.
    ConsensusCoordinator,
    /// A Counsel that takes part in the Consensus Group only.
    ConsensusParticipant,
    /// Every Counsel but the Consensus Coordinator: a round, or a routine, may ask it.
    AskedCounsel,
}

impl Visibility {
    pub fn allows(self, seat: impl Into<BriefRole>) -> bool {
        let seat = seat.into();
        let role = seat.role();
        match self {
            Self::All => true,
            Self::ChiefOnly => role == MemberRole::Chief,
            Self::Standing => role.outlives_tasks(),
            Self::CounselOnly => role.is_counsel(),
            Self::Holders => role.takes_tasks(),
            Self::NotCounsel => !role.is_counsel(),
            Self::ConsensusCoordinator => seat == BriefRole::ConsensusCoordinator,
            Self::ConsensusParticipant => seat == BriefRole::ConsensusParticipant,
            Self::AskedCounsel => role.is_counsel() && seat != BriefRole::ConsensusCoordinator,
        }
    }
}

/// One member-facing board operation in the canonical catalog.
#[derive(Debug, Clone, Copy)]
pub struct Operation {
    pub mcp_name: &'static str,
    pub cli_verb: &'static [&'static str],
    pub visibility: Visibility,
}

impl Operation {
    /// Whether `seat` is offered it: by its role, and `browser` and `desktop` only where the
    /// session has them.
    fn is_offered(&self, seat: BriefRole, browser_use: bool, computer_use: bool) -> bool {
        self.visibility.allows(seat)
            && match self.mcp_name {
                "browser" => browser_use,
                "desktop" => computer_use,
                _ => true,
            }
    }
}

/// All member-facing board operations, in canonical display order.
pub const OPERATIONS: &[Operation] = &[
    Operation { mcp_name: "inbox_read", cli_verb: &["inbox"], visibility: Visibility::All },
    Operation { mcp_name: "role_read", cli_verb: &["role"], visibility: Visibility::All },
    Operation { mcp_name: "board_show", cli_verb: &["board"], visibility: Visibility::Standing },
    Operation { mcp_name: "history", cli_verb: &["history"], visibility: Visibility::Standing },
    Operation { mcp_name: "messages_log", cli_verb: &["messages", "--all"], visibility: Visibility::CounselOnly },
    Operation { mcp_name: "task_new", cli_verb: &["task", "new"], visibility: Visibility::ChiefOnly },
    Operation { mcp_name: "task_edit", cli_verb: &["task", "edit"], visibility: Visibility::ChiefOnly },
    Operation { mcp_name: "task_show", cli_verb: &["task", "show"], visibility: Visibility::All },
    Operation { mcp_name: "task_finish", cli_verb: &["task", "finish"], visibility: Visibility::Holders },
    Operation { mcp_name: "task_accept", cli_verb: &["task", "accept"], visibility: Visibility::ChiefOnly },
    Operation { mcp_name: "task_rework", cli_verb: &["task", "rework"], visibility: Visibility::ChiefOnly },
    Operation { mcp_name: "task_cancel", cli_verb: &["task", "cancel"], visibility: Visibility::ChiefOnly },
    Operation { mcp_name: "answer", cli_verb: &["answer"], visibility: Visibility::ChiefOnly },
    Operation { mcp_name: "ask", cli_verb: &["ask"], visibility: Visibility::NotCounsel },
    Operation { mcp_name: "say", cli_verb: &["say"], visibility: Visibility::All },
    Operation { mcp_name: "message_revise", cli_verb: &["message", "revise"], visibility: Visibility::CounselOnly },
    // Consensus rounds: the group's Coordinator asks, its participants reply. A routine asks any Counsel.
    Operation {
        mcp_name: "consensus_ask",
        cli_verb: &["consensus", "ask"],
        visibility: Visibility::ConsensusCoordinator,
    },
    Operation {
        mcp_name: "consensus_amend",
        cli_verb: &["consensus", "amend"],
        visibility: Visibility::ConsensusCoordinator,
    },
    Operation {
        mcp_name: "consensus_note",
        cli_verb: &["consensus", "note"],
        visibility: Visibility::ConsensusCoordinator,
    },
    Operation {
        mcp_name: "consensus_close",
        cli_verb: &["consensus", "close"],
        visibility: Visibility::ConsensusCoordinator,
    },
    Operation {
        mcp_name: "consensus_list",
        cli_verb: &["consensus", "list"],
        visibility: Visibility::ConsensusCoordinator,
    },
    Operation { mcp_name: "consensus_show", cli_verb: &["consensus", "show"], visibility: Visibility::CounselOnly },
    Operation { mcp_name: "consensus_reply", cli_verb: &["consensus", "reply"], visibility: Visibility::AskedCounsel },
    Operation {
        mcp_name: "consensus_clarify",
        cli_verb: &["consensus", "clarify"],
        visibility: Visibility::ConsensusParticipant,
    },
    Operation { mcp_name: "routine_list", cli_verb: &["routine", "list"], visibility: Visibility::CounselOnly },
    Operation { mcp_name: "routine_draft", cli_verb: &["routine", "draft"], visibility: Visibility::CounselOnly },
    Operation { mcp_name: "memory_search", cli_verb: &["memory", "search"], visibility: Visibility::All },
    Operation { mcp_name: "memory_save", cli_verb: &["memory", "save"], visibility: Visibility::NotCounsel },
    Operation { mcp_name: "memory_withdraw", cli_verb: &["memory", "withdraw"], visibility: Visibility::NotCounsel },
    // Native Specs are visible to all roles and maintained by the Chief.
    Operation { mcp_name: "spec_list", cli_verb: &["spec", "list"], visibility: Visibility::All },
    Operation { mcp_name: "spec_get", cli_verb: &["spec", "get"], visibility: Visibility::All },
    Operation { mcp_name: "spec_create", cli_verb: &["spec", "create"], visibility: Visibility::ChiefOnly },
    Operation { mcp_name: "spec_update", cli_verb: &["spec", "update"], visibility: Visibility::ChiefOnly },
    Operation { mcp_name: "spec_status", cli_verb: &["spec", "status"], visibility: Visibility::ChiefOnly },
    Operation { mcp_name: "spec_accept", cli_verb: &["spec", "accept"], visibility: Visibility::ChiefOnly },
    Operation { mcp_name: "spec_link", cli_verb: &["spec", "link"], visibility: Visibility::ChiefOnly },
    // Single ConsensFlow Browser interface (`BCU-08`): exposed ONLY when `CF4_BROWSER_USE=consensflow`.
    // Its schema, strict no-echo decoder, and rendering are `browser_cmd`'s.
    Operation { mcp_name: "browser", cli_verb: &["browser"], visibility: Visibility::All },
    // Single ConsensFlow Computer Use interface (`BCU-09`): exposed ONLY when
    // `CF4_COMPUTER_USE=consensflow`. Its schema, strict no-echo decoder, and rendering are
    // `desktop_cmd`'s.
    Operation { mcp_name: "desktop", cli_verb: &["desktop"], visibility: Visibility::All },
];

/// Returns every operation visible to `role`, including `browser` and/or `desktop` ONLY when
/// enabled.
pub fn operations_for_capabilities(
    role: impl Into<BriefRole>,
    browser_use: bool,
    computer_use: bool,
) -> Vec<Operation> {
    let role = role.into();
    OPERATIONS.iter().copied().filter(|op| op.is_offered(role, browser_use, computer_use)).collect()
}

/// Returns the MCP tool names visible to `role`, in canonical order (excluding conditional
/// `browser` and `desktop`; see [`tool_names_for_capabilities`]).
pub fn tool_names_for(role: impl Into<BriefRole>) -> Vec<&'static str> {
    tool_names_for_capabilities(role, false, false)
}

/// Returns the MCP tool names visible to `role`, including `browser` ONLY when `browser_use` is
/// `true`.
pub fn tool_names_for_with(role: impl Into<BriefRole>, browser_use: bool) -> Vec<&'static str> {
    tool_names_for_capabilities(role, browser_use, false)
}

/// Returns the MCP tool names visible to `role`, including `browser` and/or `desktop` ONLY when
/// enabled.
pub fn tool_names_for_capabilities(
    role: impl Into<BriefRole>,
    browser_use: bool,
    computer_use: bool,
) -> Vec<&'static str> {
    operations_for_capabilities(role, browser_use, computer_use).into_iter().map(|op| op.mcp_name).collect()
}

fn task_role_words() -> Vec<&'static str> {
    MemberRole::TAKING.into_iter().map(MemberRole::word).collect()
}

/// Every work tier's word, the most critical first.
fn tier_words() -> Vec<&'static str> {
    Tier::ALL.into_iter().map(Tier::word).collect()
}

/// Returns the JSON array of MCP tool definitions visible to `role` (excluding conditional
/// `browser`; see [`tools_for_with`]).
pub fn tools_for(role: impl Into<BriefRole>) -> Value {
    tools_for_with(role, false)
}

/// Returns the JSON array of MCP tool definitions visible to `role`, including the single
/// `browser` tool ONLY when `browser_use` is `true`.
pub fn tools_for_with(role: impl Into<BriefRole>, browser_use: bool) -> Value {
    tools_for_capabilities(role, browser_use, false)
}

/// Returns the JSON array of MCP tool definitions visible to `role`, including `browser` and/or
/// `desktop` ONLY when enabled.
pub fn tools_for_capabilities(role: impl Into<BriefRole>, browser_use: bool, computer_use: bool) -> Value {
    let role = role.into();
    Value::Array(
        operations_for_capabilities(role, browser_use, computer_use)
            .into_iter()
            .map(|op| tool_schema(role.role(), op.mcp_name))
            .collect(),
    )
}

fn text_prop(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn outcome_prop(description: &str) -> Value {
    json!({
        "type": "string",
        "enum": ["success", "partial", "blocked"],
        "description": description
    })
}

fn memory_contribution_prop() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "description": "Save one lesson in the same transaction. State it first, as tasks see only about 200 characters.",
        "properties": {
            "kind": {
                "type": "string",
                "enum": crate::args::MEMORY_KINDS.map(MemoryKind::word),
                "description": "Memory record kind"
            },
            "topic": {
                "type": "string",
                "enum": ["requirement", "choice", "change", "risk", "test", "gap"],
                "description": "Memory record topic"
            },
            "summary": text_prop("Optional plain-text summary (at most 1024 UTF-8 bytes; no secrets, tokens, or quota/diagnostic output)"),
            "limitation": {
                "type": "string",
                "enum": ["unknown", "partial", "sample", "environment", "none_stated"],
                "description": "Known scope limitation (default unknown)"
            },
            "verdict": {
                "type": "string",
                "enum": ["pass", "fail", "inconclusive", "not_run"],
                "description": "Verification verdict (required when kind is verification; omitted for other kinds)"
            },
            "supersedes": text_prop("Optional earlier memory handle (M-<n>) that this record atomically supersedes")
        },
        "required": ["kind", "topic"]
    })
}

/// `inbox_read` as every role is offered it, the same for each: it takes nothing and says
/// nothing of a role. A member's own server whose launch names no usable role lists it alone, so
/// that a client that lists before it calls reaches why nothing is served.
pub fn inbox_read_tool() -> Value {
    json!({
        "name": "inbox_read",
        "description": "Read your board inbox once when notified.",
        "inputSchema": { "type": "object", "properties": {} }
    })
}

fn tool_schema(role: MemberRole, name: &str) -> Value {
    let nothing = json!({ "type": "object", "properties": {} });
    match name {
        "inbox_read" => inbox_read_tool(),
        "role_read" => json!({
            "name": "role_read",
            "description": "Read your current role brief and team capabilities live from the board.",
            "inputSchema": nothing
        }),
        "board_show" => json!({
            "name": "board_show",
            "description": "See live team status and tasks. Filter by `active` for open tasks or `waiting` for work or review.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tasks": {
                        "type": "string",
                        "enum": ["active", "waiting"],
                        "description": "Optional task filter: \"active\" (open tasks) or \"waiting\" (backlog, lined, queued, waiting, or done tasks)"
                    }
                }
            }
        }),
        "history" => {
            if role.is_counsel() {
                json!({
                    "name": "history",
                    "description": "Read your own or any teammate's saved conversations (newest page first), or read any permitted project log message in full by `message_id` without `of`. Pass `of` with a teammate's handle to inspect their transcript, `participant` or `dialogue` to filter, `find` to search, or `tools` to include tool calls.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "of": text_prop("Optional team member handle whose conversation transcript to read; omit for your own, or omit with `message_id` to read any permitted project log message"),
                            "message_id": text_prop("Read one board message (m-<n>) in full, without page, find, tools, participant, or dialogue. Omit `of` to read any permitted project log message by ID"),
                            "page": { "type": "integer", "minimum": 1, "description": "Page number (1 is the most recent)" },
                            "find": text_prop("Search words to filter matching conversation entries"),
                            "tools": { "type": "boolean", "description": "Include compact one-line tool-call summaries (tool name and arguments only; tool outputs are never included); cannot be combined with `dialogue`" },
                            "participant": text_prop("Optional party filter: a team member handle, \"user\", or \"board\""),
                            "dialogue": { "type": "boolean", "description": "Keep only human/agent dialogue (excludes tool calls, reasoning, compactions, and board hand-overs/nudges); cannot be combined with `tools`" }
                        }
                    }
                })
            } else {
                json!({
                    "name": "history",
                    "description": "Read your past and current conversations (newest page first), filter them with `participant` or `dialogue`, search them with `find`, include tool calls with `tools`, or read one message in full with `message_id`.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "message_id": text_prop("Read one board message (m-<n>) in full, without page, find, tools, participant, or dialogue"),
                            "page": { "type": "integer", "minimum": 1, "description": "Page number (1 is the most recent)" },
                            "find": text_prop("Search words to filter matching conversation entries"),
                            "tools": { "type": "boolean", "description": "Include compact one-line tool-call summaries (tool name and arguments only; tool outputs are never included); cannot be combined with `dialogue`" },
                            "participant": text_prop("Optional party filter: a team member handle, \"user\", or \"board\""),
                            "dialogue": { "type": "boolean", "description": "Keep only human/agent dialogue (excludes tool calls, reasoning, compactions, and board hand-overs/nudges); cannot be combined with `tools`" }
                        }
                    }
                })
            }
        }
        "messages_log" => json!({
            "name": "messages_log",
            "description": "Read one page of the project's message history (newest messages, rendered oldest-first; read-only). Defaults to the latest 50 messages; pass `task_id`, `before_id`, or `limit` (up to 500) to filter or paginate, `find` for a case-insensitive substring search of message bodies, `compact: true` for single-line ~120-char previews, or `message_id` alone to read one permitted message in full.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": text_prop("Optional task (T-<n>) to restrict messages to"),
                    "before_id": text_prop("Optional cursor (m-<n>) to read messages strictly older than it"),
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum messages to return (default 50, max 500)" },
                    "find": text_prop("Optional case-insensitive text substring to filter message bodies by"),
                    "compact": { "type": "boolean", "description": "Return compact single-line previews (~120 chars) with id, kind, participants, task, and read/unread status" },
                    "message_id": text_prop("Read one permitted project message (m-<n>) in full; cannot be combined with task_id, before_id, limit, find, or compact")
                }
            }
        }),
        "task_new" => json!({
            "name": "task_new",
            "description": "Route by `tier` and `role` (defaults to `worker`) to the first available member there, in a stable order. Busy teams queue tasks. Omit tier only for a single staffed tier. Use `after` to continue a session. Without routing or `after`, work stays in backlog. Only the user gives a task to a member by name.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "title": text_prop("A short title"),
                    "brief": text_prop("Responsibility, paths, constraints and expected output"),
                    "tier": { "type": "string", "enum": tier_words(), "description": "Choose the lowest tier that can do the work well. Use critical when a mistake would be costly or the work is unusually hard. Cannot be combined with `after`." },
                    "role": { "type": "string", "enum": task_role_words(), "description": "Worker implements features and tests. Frontend builds and tests UI. The Architect / Advisor is read-only by default and writes design files only when asked. Worker and Frontend handle implementation. Reviewer reviews and reports. Tester tests. Designer generates images. Video generates videos. Defaults to worker." },
                    "needs": { "type": "array", "items": { "type": "string" }, "description": "Optional prerequisite tasks (e.g. [\"T-12\", \"T-19\"]) that must finish before this task starts: IDs returned by the board, which are not consecutive; create prerequisite tasks in an earlier call" },
                    "checks": { "type": "array", "items": { "type": "string" }, "description": "Optional non-blocking review/inspection target task IDs (at most 8, e.g. [\"T-1\", \"T-2\"]); never holds dispatch" },
                    "specs": { "type": "array", "items": { "type": "string" }, "description": "Link up to 8 spec slugs at creation before dispatch. A paused spec holds the task in line." },
                    "blind": { "type": "boolean", "description": "Optional blind-task isolation (default false). Enforces CF4 host/board/memory isolation only; shared workspace files, external tools, and personal harness memory lie outside CF4's host boundary. Cannot be combined with `after` or standing roles." },
                    "after": text_prop("Optional earlier task (T-1) whose archived conversation this task continues. It is bound to that member, never another. Cannot be combined with `tier` or `blind`. Use optional `role` and `needs` as needed.")
                },
                "required": ["title", "brief"]
            }
        }),
        "task_edit" => json!({
            "name": "task_edit",
            "description": "Correct a task's brief, needs, or non-blocking checks, in one change, while it is in the backlog or in line (`lined`): a task you own only. `needs` and `checks` replace their whole list, and `[]` clears them; leave out what stays as it is. A task continuing another (`after`) keeps it in its needs while it is unfinished. To add to a brief instead, `say` to the task.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": text_prop("The task (T-<n>)"),
                    "brief": text_prop("The whole new brief, replacing the old"),
                    "needs": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Every task (e.g. [\"T-3\"]) it needs from now on, replacing the old; [] clears them"
                    },
                    "checks": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Every non-blocking review/inspection target task ID (at most 8, e.g. [\"T-1\"]), replacing the old; [] clears them"
                    }
                },
                "required": ["task_id"]
            }
        }),
        "task_show" => match role {
            MemberRole::Chief | MemberRole::Counsel => json!({
                "name": "task_show",
                "description": "Read a task's brief, state, dependencies, and result.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "task_id": text_prop("The task (T-<n>)") },
                    "required": ["task_id"]
                }
            }),
            _ => json!({
                "name": "task_show",
                "description": "Read the task you hold (or another task by id): its brief, state, dependencies, and result.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "task_id": text_prop("Optional task (T-<n>); omit for the task you hold") }
                }
            }),
        },
        "task_finish" => json!({
            "name": "task_finish",
            "description": "Report your task result, verification and gaps. Optionally set `outcome` and save a new `memory` entry atomically.",
            "inputSchema": {
                "additionalProperties": false,
                "type": "object",
                "properties": {
                    "task_id": text_prop("Optional task ID (T-<n>) that must match the task you hold"),
                    "result": text_prop("Your complete task result (concise summary, verification, or findings)"),
                    "outcome": outcome_prop("How the work came out: success (default), partial, or blocked."),
                    "memory": memory_contribution_prop()
                },
                "required": ["result"]
            }
        }),
        "task_accept" => json!({
            "name": "task_accept",
            "description": "Accept a done task's result: the task is finished. The work is in the project's folder already, and accepting changes nothing there. Optional `outcome` confirms or overrides what the worker reported (`success`, `partial`, or `blocked`); omit to preserve it. Partial and blocked hold dependent tasks until resolved.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": text_prop("The task (T-<n>)"),
                    "outcome": outcome_prop("Optional outcome override: success, partial, or blocked. Omit to preserve what the worker reported.")
                },
                "required": ["task_id"]
            }
        }),
        "task_rework" => json!({
            "name": "task_rework",
            "description": "Send a done task back to its member with what to change.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": text_prop("The task (T-<n>)"),
                    "note": text_prop("What to change")
                },
                "required": ["task_id", "note"]
            }
        }),
        "task_cancel" => json!({
            "name": "task_cancel",
            "description": "Cancel an unfinished task, revoking its terminal grant and freeing any blocked slot. Any other task that needs it (`needs`) stays blocked, and reassigning that task does not release it, until its needs are edited (`task_edit`) or it is cancelled.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": text_prop("The task (T-<n>)"),
                    "reason": text_prop("Optional reason for cancelling")
                },
                "required": ["task_id"]
            }
        }),
        "answer" => json!({
            "name": "answer",
            "description": "Answer a question that was put to you.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "message_id": text_prop("The question (m-<n>)"),
                    "body": text_prop("Your answer")
                },
                "required": ["message_id", "body"]
            }
        }),
        "ask" => {
            let description = match role {
                MemberRole::Chief => {
                    "Ask the user a question. The reply arrives in your inbox after your current turn ends."
                }
                _ => "Ask the Chief a question when you are blocked, then end your turn to wait for the answer.",
            };
            let mut schema = json!({
                "type": "object",
                "properties": { "question": text_prop("Your question") },
                "required": ["question"]
            });
            if role.takes_tasks() {
                schema["properties"]["task_id"] =
                    text_prop("Optional task ID (T-<n>) that must match the task you hold");
            }
            json!({ "name": "ask", "description": description, "inputSchema": schema })
        }
        "say" => {
            let description = if role == MemberRole::Chief {
                format!(
                    "Write to a team member by its name (pass `task_id` when a taking member holds multiple open tasks), or to the user as \"person\" (\"you\" and \"human\" are accepted aliases). {} Write to a task as `to: \"T-<n>\"`: added to its brief until its member reads it, then to whoever holds it.",
                    cf_engine::text::SAY_PERSON_INBOX
                )
            } else if role.is_counsel() {
                format!(
                    "Write directly to the user (\"person\" / \"you\"), or draft a note to the Chief — held pending user approval before delivery; its message id is returned, to revise it with `message_revise` while it waits. {} Other team members cannot receive your messages.",
                    cf_engine::text::SAY_PERSON_INBOX
                )
            } else {
                format!(
                    "Write to whoever gave you your task something that needs no answer. {}",
                    cf_engine::text::NOTES_GO
                )
            };
            let to = match role {
                MemberRole::Chief => "A team member's name, \"person\" for the user, or a task (T-<n>)",
                MemberRole::Counsel => "\"person\" for the user, or the Chief's name",
                _ => "Your delegator's name (your note goes to whoever gave you your task)",
            };
            let schema = if role.coordinates() {
                json!({
                    "type": "object",
                    "properties": {
                        "to": text_prop(to),
                        "body": text_prop("The text"),
                        "task_id": text_prop("Optional target task (T-<n>) when messaging a member holding multiple open tasks")
                    },
                    "required": ["to", "body"]
                })
            } else {
                json!({
                    "type": "object",
                    "properties": {
                        "to": text_prop(to),
                        "body": text_prop("The text")
                    },
                    "required": ["to", "body"]
                })
            };
            json!({ "name": "say", "description": description, "inputSchema": schema })
        }
        "message_revise" => json!({
            "name": "message_revise",
            "description": "Rewrite your own draft to the Chief in place while it still awaits the user's approval: the same message id (returned when you drafted it), still held; nothing is delivered until the user approves it, and the user approves only the revision they reviewed. Refused once the draft is approved or declined: write a new one instead.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "message_id": text_prop("Your pending draft to the Chief (m-<n>)"),
                    "body": text_prop("The whole new text of the draft")
                },
                "required": ["message_id", "body"]
            }
        }),
        "memory_search" => json!({
            "name": "memory_search",
            "description": "Find project memory by ID, task, topic, kind or keywords. Include history for superseded, withdrawn or cancelled entries. Unavailable on blind or unclassified tasks.",
            "inputSchema": {
                "additionalProperties": false,
                "type": "object",
                "properties": {
                    "query": text_prop("Optional free-text search query (at most 256 bytes, 12 terms)"),
                    "task_id": text_prop("Optional source task filter (T-<n>)"),
                    "kind": {
                        "type": "string",
                        "enum": crate::args::MEMORY_KINDS.map(MemoryKind::word),
                        "description": "Optional memory kind filter"
                    },
                    "topic": {
                        "type": "string",
                        "enum": ["requirement", "choice", "change", "risk", "test", "gap"],
                        "description": "Optional memory topic filter"
                    },
                    "id": text_prop("Optional exact memory record handle (M-<n>)"),
                    "history": {
                        "type": "boolean",
                        "description": "Include superseded, withdrawn, and cancelled memory entries alongside current memory (never raw board history; default false)"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 20,
                        "description": "Maximum hits to return (default 5, max 20)"
                    }
                }
            }
        }),
        "memory_save" => {
            let mut input = memory_contribution_prop();
            input["properties"]["task_id"] =
                text_prop("Optional source task (T-<n>), defaulting to project scope for Chief or the task you hold");
            json!({
                "name": "memory_save",
                "description": "Save one lesson, stated first. Tasks see only about 200 characters. Keep the summary within 1024 UTF-8 bytes and exclude secrets and diagnostics. Returns a handle without echoing the summary.",
                "inputSchema": input
            })
        }
        "memory_withdraw" => json!({
            "name": "memory_withdraw",
            "description": "Withdraw an outdated or mistaken CF4 Memory entry from default search while keeping it auditable in history (never deletes history; denied on blind or unclassified tasks).",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "handle": text_prop("Memory record handle to withdraw (M-<n>)")
                },
                "required": ["handle"]
            }
        }),
        consensus if consensus.starts_with("consensus_") => crate::consensus_cmd::tool_schema(consensus),
        routine if routine.starts_with("routine_") => crate::routines_cmd::tool_schema(routine),
        spec if spec.starts_with("spec_") => crate::specs_cmd::tool_schema(spec),
        "browser" => crate::browser_cmd::tool_schema(),
        "desktop" => crate::desktop_cmd::tool_schema(),
        other => unreachable!("unknown catalog tool: {other}"),
    }
}

/// Validates and converts an MCP tool call into a [`BoardCall`], enforcing role visibility and
/// strict argument typing (with conditional `browser` and `desktop` disabled; see
/// [`call_for_capabilities`]).
pub fn call_for(role: impl Into<BriefRole>, name: &str, arguments: &Value) -> Result<BoardCall, CatalogError> {
    call_for_capabilities(role, false, false, name, arguments)
}

/// Validates and converts an MCP tool call into a [`BoardCall`], enforcing role visibility,
/// per-session ConsensFlow Browser Use gating (`browser_use`), and strict argument typing.
pub fn call_for_with(
    role: impl Into<BriefRole>,
    browser_use: bool,
    name: &str,
    arguments: &Value,
) -> Result<BoardCall, CatalogError> {
    call_for_capabilities(role, browser_use, false, name, arguments)
}

/// Validates and converts an MCP tool call into a [`BoardCall`], enforcing role visibility,
/// per-session ConsensFlow Browser Use (`browser_use`) and Computer Use (`computer_use`) gating,
/// and strict argument typing.
pub fn call_for_capabilities(
    role: impl Into<BriefRole>,
    browser_use: bool,
    computer_use: bool,
    name: &str,
    arguments: &Value,
) -> Result<BoardCall, CatalogError> {
    tool_call_for(role, browser_use, computer_use, name, arguments).map(|request| request.call)
}

/// Reads the field `key` of `fields` with `read`; `null` is as left out. A value it cannot read is
/// refused in the words `wrong` has for it.
fn read_field<T>(
    fields: &Value,
    key: &str,
    read: impl Fn(&Value) -> Option<T>,
    wrong: impl Fn(&Value) -> String,
) -> Result<Option<T>, CatalogError> {
    match fields.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            read(value).map(Some).ok_or_else(|| CatalogError::new(CatalogError::INVALID_ARGUMENT, wrong(value)))
        }
    }
}

fn text_of(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn positive_of(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0)
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Only `call` travels to the board. The client keeps the requested view for its reply.
pub struct ToolCall {
    pub call: BoardCall,
    pub spec_body: crate::specs_cmd::SpecBodyMode,
}

pub(crate) fn tool_call_for(
    role: impl Into<BriefRole>,
    browser_use: bool,
    computer_use: bool,
    name: &str,
    arguments: &Value,
) -> Result<ToolCall, CatalogError> {
    let seat = role.into();
    let role = seat.role();
    let offered = OPERATIONS.iter().any(|op| op.mcp_name == name && op.is_offered(seat, browser_use, computer_use));
    if !offered {
        if name == "browser" {
            return Err(CatalogError::new(
                CatalogError::UNKNOWN_TOOL,
                "the browser tool is not enabled for this session (ConsensFlow Browser Use is not active)",
            ));
        }
        if name == "desktop" {
            return Err(CatalogError::new(
                CatalogError::UNKNOWN_TOOL,
                "the desktop tool is not enabled for this session (ConsensFlow Computer Use is not active)",
            ));
        }
        return Err(CatalogError::new(
            CatalogError::UNKNOWN_TOOL,
            format!("the board has no tool named {name} for this team member"),
        ));
    }
    let missing = |key: &str| CatalogError::new(CatalogError::MISSING_ARGUMENT, format!("{name} needs {key}"));
    let need = |key: &str| {
        let not_text = |other: &Value| format!("{name}'s {key} must be a string; got {other}. Nothing was done.");
        read_field(arguments, key, text_of, not_text)?.ok_or_else(|| missing(key))
    };
    let may = |key: &str| {
        read_field(arguments, key, text_of, |other| {
            format!("{name}'s {key} is given as text, in quotes; it was given as {other}. Nothing was done.")
        })
    };
    let may_bool = |key: &str| {
        let not_bool = |other: &Value| format!("{name}'s {key} must be a boolean; got {other}. Nothing was done.");
        read_field(arguments, key, Value::as_bool, not_bool).map(Option::unwrap_or_default)
    };
    let may_positive = |key: &str, hint: &str| {
        read_field(arguments, key, positive_of, |other| {
            let hint = if other.is_number() { hint } else { "" };
            format!("{name}'s {key} must be a positive integer{hint}; got {other}.")
        })
    };
    let may_page = |key: &str| may_positive(key, " (1 is the most recent)");
    let may_pos_u32 = |key: &str| may_positive(key, "");
    // Kept as given: `[]` is a list of none, apart from a list left out (`task_edit` clears its
    // needs with it).
    let may_string_list_keep_empty = |key: &str| match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item.as_str() {
                    Some(text) if !text.trim().is_empty() => out.push(text.trim().to_owned()),
                    _ => {
                        return Err(CatalogError::new(
                            CatalogError::INVALID_ARGUMENT,
                            format!("{name}'s {key} must be an array of task IDs like [\"T-1\"]; got {item}."),
                        ));
                    }
                }
            }
            Ok(Some(out))
        }
        Some(other) => Err(CatalogError::new(
            CatalogError::INVALID_ARGUMENT,
            format!("{name}'s {key} must be an array of task IDs like [\"T-1\"]; got {other}."),
        )),
    };
    let may_string_list = |key: &str| may_string_list_keep_empty(key).map(|list| list.filter(|ids| !ids.is_empty()));
    // A tier and a role as a task is given by them (`task_new`).
    let may_tier = || {
        may("tier")?
            .map(|word| {
                Tier::from_word(&word).ok_or_else(|| {
                    CatalogError::new(
                        CatalogError::INVALID_ARGUMENT,
                        format!("a work tier is critical, complex, standard or light, not {word}"),
                    )
                })
            })
            .transpose()
    };
    let may_task_role = || {
        may("role")?
            .map(|word| {
                let unknown = || format!("a task's role is {}, not {word}", MemberRole::taking_words());
                crate::args::selectable_role(&word, unknown)
                    .and_then(|role| if role.takes_tasks() { Ok(role) } else { Err(unknown()) })
                    .map_err(|why| CatalogError::new(CatalogError::INVALID_ARGUMENT, why))
            })
            .transpose()
    };
    let may_outcome = || {
        may("outcome")?
            .map(|word| {
                TaskOutcome::from_word(&word).ok_or_else(|| {
                    CatalogError::new(
                        CatalogError::INVALID_ARGUMENT,
                        format!("a task outcome is success, partial or blocked, not {word}"),
                    )
                })
            })
            .transpose()
    };
    // The `_no_echo` readers name a wrong value's type alone, never the value.
    let may_no_echo = |key: &str| {
        read_field(arguments, key, text_of, |other| {
            format!("{name}'s {key} must be a string; got {}. Nothing was done.", json_type_name(other))
        })
    };
    let need_no_echo = |key: &str| may_no_echo(key)?.ok_or_else(|| missing(key));
    let may_bool_no_echo = |key: &str| {
        read_field(arguments, key, Value::as_bool, |other| {
            format!("{name}'s {key} must be a boolean; got {}. Nothing was done.", json_type_name(other))
        })
        .map(Option::unwrap_or_default)
    };
    let may_positive_no_echo = |key: &str| {
        read_field(arguments, key, positive_of, |other| match other {
            Value::Number(_) => format!("{name}'s {key} must be a positive integer. Nothing was done."),
            _ => format!("{name}'s {key} must be a positive integer; got {}. Nothing was done.", json_type_name(other)),
        })
    };
    let may_string_list_keep_empty_no_echo = |key: &str| match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item.as_str() {
                    Some(text) if cf_proto::board::parse_label('T', text.trim()).is_some() => {
                        out.push(text.trim().to_owned());
                    }
                    Some(_) => {
                        return Err(CatalogError::new(
                            CatalogError::INVALID_ARGUMENT,
                            format!(
                                "{name}'s {key} must be an array of valid task IDs like [\"T-1\"]. Nothing was done."
                            ),
                        ));
                    }
                    None => {
                        return Err(CatalogError::new(
                            CatalogError::INVALID_ARGUMENT,
                            format!(
                                "{name}'s {key} must be an array of task IDs like [\"T-1\"]; got element of type {}. \
                                 Nothing was done.",
                                json_type_name(item)
                            ),
                        ));
                    }
                }
            }
            Ok(Some(out))
        }
        Some(other) => Err(CatalogError::new(
            CatalogError::INVALID_ARGUMENT,
            format!(
                "{name}'s {key} must be an array of task IDs like [\"T-1\"]; got {}. Nothing was done.",
                json_type_name(other)
            ),
        )),
    };
    let may_string_list_no_echo =
        |key: &str| may_string_list_keep_empty_no_echo(key).map(|list| list.filter(|ids| !ids.is_empty()));
    let may_task_id_no_echo = |key: &str| match may_no_echo(key)? {
        None => Ok(None),
        Some(text) if cf_proto::board::parse_label('T', text.trim()).is_some() => Ok(Some(text.trim().to_owned())),
        Some(_) => Err(CatalogError::new(
            CatalogError::INVALID_ARGUMENT,
            format!("{name}'s {key} must be a valid task ID like T-1. Nothing was done."),
        )),
    };
    let may_memory_handle_no_echo = |key: &str| match may_no_echo(key)? {
        None => Ok(None),
        Some(text) if cf_proto::parse_memory_label(text.trim()).is_some() => Ok(Some(text.trim().to_owned())),
        Some(_) => Err(CatalogError::new(
            CatalogError::INVALID_ARGUMENT,
            format!("{name}'s {key} must be a valid memory handle like M-1. Nothing was done."),
        )),
    };
    let need_memory_handle_no_echo = |key: &str| {
        let text = need_no_echo(key)?;
        if cf_proto::parse_memory_label(text.trim()).is_some() {
            Ok(text.trim().to_owned())
        } else {
            Err(CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                format!("{name}'s {key} must be a valid memory handle like M-1. Nothing was done."),
            ))
        }
    };
    let parse_kind = |word: &str| {
        crate::args::memory_kind_of(word).map_err(|why| CatalogError::new(CatalogError::INVALID_ARGUMENT, why))
    };
    let parse_topic = |word: &str| {
        MemoryTopic::from_word(word).ok_or_else(|| {
            CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                "a memory topic must be one of: requirement, choice, change, risk, test, gap",
            )
        })
    };
    let parse_limitation = |word: &str| {
        MemoryLimitation::from_word(word).ok_or_else(|| {
            CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                "a memory limitation must be one of: unknown, partial, sample, environment, none_stated",
            )
        })
    };
    let parse_verdict = |word: &str| {
        MemoryVerdict::from_word(word).ok_or_else(|| {
            CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                "a memory verdict must be one of: pass, fail, inconclusive, not_run",
            )
        })
    };
    let may_memory_contribution = || -> Result<Option<MemoryContribution>, CatalogError> {
        let memory = match arguments.get("memory") {
            None | Some(Value::Null) => return Ok(None),
            Some(memory @ Value::Object(_)) => memory,
            Some(other) => {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    format!("{name}'s memory must be a JSON object; got {}. Nothing was done.", json_type_name(other)),
                ));
            }
        };
        let field_str = |key: &str| {
            read_field(memory, key, text_of, |other| {
                format!("{name}'s memory.{key} must be a string; got {}. Nothing was done.", json_type_name(other))
            })
        };
        let kind_word = field_str("kind")?
            .ok_or_else(|| CatalogError::new(CatalogError::MISSING_ARGUMENT, format!("{name}'s memory needs kind")))?;
        let topic_word = field_str("topic")?
            .ok_or_else(|| CatalogError::new(CatalogError::MISSING_ARGUMENT, format!("{name}'s memory needs topic")))?;
        let supersedes = match memory.get("supersedes") {
            None => None,
            Some(Value::String(text)) if cf_proto::parse_memory_label(text.trim()).is_some() => {
                Some(text.trim().to_owned())
            }
            Some(Value::String(_)) => {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    format!("{name}'s memory.supersedes must be a valid memory handle like M-1. Nothing was done."),
                ));
            }
            Some(other) => {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    format!(
                        "{name}'s memory.supersedes must be a string; got {}. Nothing was done.",
                        json_type_name(other)
                    ),
                ));
            }
        };
        Ok(Some(MemoryContribution {
            kind: parse_kind(&kind_word)?,
            topic: parse_topic(&topic_word)?,
            summary: field_str("summary")?,
            basis: None,
            limitation: field_str("limitation")?.as_deref().map(parse_limitation).transpose()?,
            attempt: None,
            verdict: field_str("verdict")?.as_deref().map(parse_verdict).transpose()?,
            supersedes,
        }))
    };

    // Reject retired and misspelled fields before saving a record or completing a task.
    if matches!(name, "memory_save" | "memory_search" | "task_finish") {
        if name == "task_finish" && arguments.get("supersedes").is_some() {
            return Err(CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                "task_finish does not accept top-level supersedes; pass memory.supersedes inside the memory \
                     object. Nothing was done.",
            ));
        }
        let schema = tool_schema(role, name);
        let properties = &schema["inputSchema"]["properties"];
        let reject_unknown = |fields: &Value, allowed: &Value, label: &str| {
            if fields.as_object().is_some_and(|obj| obj.keys().any(|key| allowed.get(key).is_none())) {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    format!("{label} has an unknown field. Nothing was done."),
                ));
            }
            Ok(())
        };
        reject_unknown(arguments, properties, name)?;
        if let Some(memory) = arguments.get("memory") {
            reject_unknown(memory, &properties["memory"]["properties"], "task_finish's memory")?;
        }
    }

    let call = match name {
        "inbox_read" => BoardCall::Inbox,
        "role_read" => BoardCall::RoleBrief,
        "board_show" => {
            let tasks = may("tasks")?
                .map(|word| {
                    BoardTaskFilter::from_word(&word).ok_or_else(|| {
                        CatalogError::new(
                            CatalogError::INVALID_ARGUMENT,
                            format!("board_show's tasks must be active or waiting, not {word}"),
                        )
                    })
                })
                .transpose()?;
            BoardCall::Show { tasks }
        }
        "history" => {
            let message_id = may("message_id")?;
            let of = may("of")?;
            let page = may_page("page")?;
            let find = may("find")?;
            let tools = may_bool("tools")?;
            let participant = may("participant")?;
            let dialogue = may_bool("dialogue")?;
            if message_id.is_some() && (page.is_some() || find.is_some() || tools || participant.is_some() || dialogue)
            {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    "history's message_id cannot be combined with page, find, tools, participant, or dialogue",
                ));
            }
            if dialogue && tools {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    "history's dialogue cannot be combined with tools",
                ));
            }
            BoardCall::History { message_id, of, page, find, tools, before: None, limit: None, participant, dialogue }
        }
        "messages_log" => {
            let task_id = may("task_id")?;
            let before_id = may("before_id")?;
            let limit = may_pos_u32("limit")?;
            let find = may("find")?;
            let compact = may_bool("compact")?;
            let message_id = may("message_id")?;
            if message_id.is_some()
                && (task_id.is_some() || before_id.is_some() || limit.is_some() || find.is_some() || compact)
            {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    "messages_log's message_id cannot be combined with task_id, before_id, limit, find, or compact",
                ));
            }
            BoardCall::LogPage { task_id, before_id, limit, find, compact, message_id }
        }
        "task_new" => {
            if arguments.get("to").is_some() || arguments.get("assignee").is_some() {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    "only the user gives a task to a member by name. Give it by `role` and `tier`. Nothing was done.",
                ));
            }
            if arguments.as_object().is_some_and(|args| {
                args.keys().any(|key| {
                    !matches!(
                        key.as_str(),
                        "title" | "brief" | "tier" | "role" | "needs" | "after" | "checks" | "specs" | "blind"
                    )
                })
            }) {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    "task_new has an unknown field. Nothing was done.",
                ));
            }
            let specs = match arguments.get("specs") {
                None => None,
                Some(value) => {
                    let invalid = || {
                        CatalogError::new(
                            CatalogError::INVALID_ARGUMENT,
                            "task_new's specs must be an array of spec slugs. Nothing was done.",
                        )
                    };
                    let items = value.as_array().ok_or_else(invalid)?;
                    let slugs = items.iter().map(Value::as_str).collect::<Option<Vec<_>>>().ok_or_else(invalid)?;
                    crate::specs_cmd::task_specs(slugs.into_iter())
                        .map_err(|why| CatalogError::new(CatalogError::INVALID_ARGUMENT, why))?
                }
            };
            BoardCall::TaskNew {
                title: need("title")?,
                brief: need("brief")?,
                assignee: None,
                tier: may_tier()?,
                role: may_task_role()?,
                needs: may_string_list("needs")?,
                after: may("after")?,
                checks: may_string_list_no_echo("checks")?,
                specs,
                blind: may_bool_no_echo("blind")?,
            }
        }
        "task_edit" => {
            let (task_id, brief, needs, checks) = (
                need("task_id")?,
                may("brief")?,
                may_string_list_keep_empty("needs")?,
                may_string_list_keep_empty_no_echo("checks")?,
            );
            if brief.is_none() && needs.is_none() && checks.is_none() {
                return Err(CatalogError::new(
                    CatalogError::MISSING_ARGUMENT,
                    format!("{name} needs brief, needs, checks, or any combination. Nothing was done."),
                ));
            }
            BoardCall::TaskEdit { task_id, brief, needs, checks }
        }
        "task_show" => {
            let task_id = if matches!(role, MemberRole::Chief | MemberRole::Counsel) {
                Some(need("task_id")?)
            } else {
                may("task_id")?
            };
            BoardCall::TaskShow { task_id }
        }
        "task_finish" => BoardCall::TaskFinish {
            task_id: may("task_id")?,
            result: need("result")?,
            outcome: may_outcome()?,
            memory: may_memory_contribution()?,
        },
        "task_accept" => BoardCall::TaskAccept { task_id: need("task_id")?, outcome: may_outcome()? },
        "task_rework" => BoardCall::TaskRework { task_id: need("task_id")?, note: need("note")? },
        "task_cancel" => BoardCall::TaskCancel { task_id: need("task_id")?, reason: may("reason")? },
        "answer" => BoardCall::Answer { message_id: need("message_id")?, body: need("body")? },
        "ask" => BoardCall::Ask { question: need("question")?, task_id: may("task_id")? },
        "say" => BoardCall::Say { to: need("to")?, body: need("body")?, task_id: may("task_id")? },
        "message_revise" => BoardCall::MessageRevise { message_id: need("message_id")?, body: need("body")? },
        "memory_search" => BoardCall::MemorySearch {
            query: may_no_echo("query")?.filter(|q| !q.trim().is_empty()),
            task_id: may_task_id_no_echo("task_id")?,
            kind: may_no_echo("kind")?.as_deref().map(parse_kind).transpose()?,
            topic: may_no_echo("topic")?.as_deref().map(parse_topic).transpose()?,
            handle: may_memory_handle_no_echo("id")?,
            history: may_bool_no_echo("history")?,
            limit: may_positive_no_echo("limit")?,
        },
        "memory_save" => BoardCall::MemorySave {
            kind: parse_kind(&need_no_echo("kind")?)?,
            topic: parse_topic(&need_no_echo("topic")?)?,
            summary: may_no_echo("summary")?,
            basis: None,
            limitation: may_no_echo("limitation")?.as_deref().map(parse_limitation).transpose()?,
            attempt: None,
            verdict: may_no_echo("verdict")?.as_deref().map(parse_verdict).transpose()?,
            task_id: may_task_id_no_echo("task_id")?,
            supersedes: may_memory_handle_no_echo("supersedes")?,
        },
        "memory_withdraw" => {
            let Some(obj) = arguments.as_object() else {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    format!(
                        "memory_withdraw arguments must be a JSON object; got {}. Nothing was done.",
                        json_type_name(arguments)
                    ),
                ));
            };
            for key in obj.keys() {
                if key != "handle" {
                    return Err(CatalogError::new(
                        CatalogError::INVALID_ARGUMENT,
                        "memory_withdraw has an unknown field (allowed fields: handle). Nothing was done.",
                    ));
                }
            }
            BoardCall::MemoryWithdraw { handle: need_memory_handle_no_echo("handle")? }
        }
        consensus if consensus.starts_with("consensus_") => crate::consensus_cmd::call_for(consensus, arguments)?,
        routine if routine.starts_with("routine_") => crate::routines_cmd::call_for(routine, arguments)?,
        spec if spec.starts_with("spec_") => return crate::specs_cmd::call_for(spec, arguments),
        "browser" => crate::browser_cmd::call_for(arguments)?,
        "desktop" => crate::desktop_cmd::call_for(arguments)?,
        other => {
            return Err(CatalogError::new(
                CatalogError::UNKNOWN_TOOL,
                format!("the board has no tool named {other} for this team member"),
            ));
        }
    };
    Ok(ToolCall { call, spec_body: crate::specs_cmd::SpecBodyMode::Compact })
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
