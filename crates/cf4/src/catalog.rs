//! Single member-facing command catalog for CLI and MCP parity (`ARCH-18`).
//!
//! Every board operation available to a team member is declared once here with its MCP tool name,
//! CLI verb, role visibility, JSON schema, argument validation, and structured error code. Both
//! `cf4 mcp` and parity tests read from this single table so CLI and MCP can never drift apart.

use cf_proto::{
    BoardCall, BoardTaskFilter, MemberRole, MemoryAttempt, MemoryBasis, MemoryContribution, MemoryKind,
    MemoryLimitation, MemoryTopic, MemoryVerdict, TaskOutcome, Tier,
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
    /// Every team member (Chief, Lead, and all taking roles).
    All,
    /// Coordinators only (Chief and Lead).
    Coordinators,
    /// Chief only.
    ChiefOnly,
    /// Standing persistent seats (Chief, Lead, and Counsel).
    Standing,
    /// Counsel only (read-only advisor: paged message history, its own drafts to the Chief).
    CounselOnly,
    /// Members that hold a task or feature (Lead and all taking roles).
    Holders,
    /// Everyone except Counsel (Chief, Lead, and all taking roles).
    NotCounsel,
}

impl Visibility {
    pub fn allows(self, role: MemberRole) -> bool {
        match self {
            Self::All => true,
            Self::Coordinators => role.coordinates(),
            Self::ChiefOnly => role == MemberRole::Chief,
            Self::Standing => role.outlives_tasks(),
            Self::CounselOnly => role.is_counsel(),
            Self::Holders => role.holds_work(),
            Self::NotCounsel => !role.is_counsel(),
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

/// All member-facing board operations, in canonical display order.
pub const OPERATIONS: &[Operation] = &[
    Operation { mcp_name: "inbox_read", cli_verb: &["inbox"], visibility: Visibility::All },
    Operation { mcp_name: "role_read", cli_verb: &["role"], visibility: Visibility::All },
    Operation { mcp_name: "board_show", cli_verb: &["board"], visibility: Visibility::Standing },
    Operation { mcp_name: "history", cli_verb: &["history"], visibility: Visibility::Standing },
    Operation { mcp_name: "messages_log", cli_verb: &["messages", "--all"], visibility: Visibility::CounselOnly },
    Operation { mcp_name: "task_new", cli_verb: &["task", "new"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "task_assign", cli_verb: &["task", "assign"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "task_edit", cli_verb: &["task", "edit"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "task_show", cli_verb: &["task", "show"], visibility: Visibility::All },
    Operation { mcp_name: "task_finish", cli_verb: &["task", "finish"], visibility: Visibility::Holders },
    Operation { mcp_name: "task_accept", cli_verb: &["task", "accept"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "task_rework", cli_verb: &["task", "rework"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "task_check", cli_verb: &["task", "check"], visibility: Visibility::ChiefOnly },
    Operation { mcp_name: "task_cancel", cli_verb: &["task", "cancel"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "answer", cli_verb: &["answer"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "ask", cli_verb: &["ask"], visibility: Visibility::NotCounsel },
    Operation { mcp_name: "say", cli_verb: &["say"], visibility: Visibility::All },
    Operation { mcp_name: "message_revise", cli_verb: &["message", "revise"], visibility: Visibility::CounselOnly },
    Operation { mcp_name: "memory_search", cli_verb: &["memory", "search"], visibility: Visibility::All },
    Operation { mcp_name: "memory_save", cli_verb: &["memory", "save"], visibility: Visibility::NotCounsel },
    Operation { mcp_name: "memory_withdraw", cli_verb: &["memory", "withdraw"], visibility: Visibility::NotCounsel },
    // Native Specs (`[NS-02]`, `[NS-04]`): every member reads them on demand; the Chief and leads
    // keep them. Their schemas and arguments are `specs_cmd`'s.
    Operation { mcp_name: "spec_list", cli_verb: &["spec", "list"], visibility: Visibility::All },
    Operation { mcp_name: "spec_get", cli_verb: &["spec", "get"], visibility: Visibility::All },
    Operation { mcp_name: "spec_create", cli_verb: &["spec", "create"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "spec_update", cli_verb: &["spec", "update"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "spec_pause", cli_verb: &["spec", "pause"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "spec_resume", cli_verb: &["spec", "resume"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "spec_status", cli_verb: &["spec", "status"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "spec_accept", cli_verb: &["spec", "accept"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "spec_link_task", cli_verb: &["spec", "link-task"], visibility: Visibility::Coordinators },
    Operation {
        mcp_name: "spec_unlink_task",
        cli_verb: &["spec", "unlink-task"],
        visibility: Visibility::Coordinators,
    },
    Operation {
        mcp_name: "spec_link_memory",
        cli_verb: &["spec", "link-memory"],
        visibility: Visibility::Coordinators,
    },
    Operation {
        mcp_name: "spec_unlink_memory",
        cli_verb: &["spec", "unlink-memory"],
        visibility: Visibility::Coordinators,
    },
    Operation { mcp_name: "spec_export", cli_verb: &["spec", "export"], visibility: Visibility::Coordinators },
    // Single ConsensFlow Browser interface (`BCU-08`): exposed ONLY when `CF4_BROWSER_USE=consensflow`
    // and never to Counsel. Its schema, strict no-echo decoder, and rendering are `browser_cmd`'s.
    Operation { mcp_name: "browser", cli_verb: &["browser"], visibility: Visibility::NotCounsel },
    // Single ConsensFlow Computer Use interface (`BCU-09`): exposed ONLY when
    // `CF4_COMPUTER_USE=consensflow` and never to Counsel. Its schema, strict no-echo decoder, and
    // rendering are `desktop_cmd`'s.
    Operation { mcp_name: "desktop", cli_verb: &["desktop"], visibility: Visibility::NotCounsel },
];

/// Returns every operation visible to `role`, including the single `browser` tool ONLY when
/// `browser_use` is `true` and `!role.is_counsel()` (with `desktop` disabled).
pub fn operations_for_with(role: MemberRole, browser_use: bool) -> Vec<Operation> {
    operations_for_capabilities(role, browser_use, false)
}

/// Returns every operation visible to `role`, conditionally including `browser` and/or `desktop`
/// ONLY when enabled and `!role.is_counsel()`.
pub fn operations_for_capabilities(role: MemberRole, browser_use: bool, computer_use: bool) -> Vec<Operation> {
    OPERATIONS
        .iter()
        .copied()
        .filter(|op| {
            op.visibility.allows(role)
                && (op.mcp_name != "browser" || browser_use)
                && (op.mcp_name != "desktop" || computer_use)
        })
        .collect()
}

/// Returns the MCP tool names visible to `role`, in canonical order (excluding conditional
/// `browser` and `desktop`; see [`tool_names_for_capabilities`]).
pub fn tool_names_for(role: MemberRole) -> Vec<&'static str> {
    tool_names_for_capabilities(role, false, false)
}

/// Returns the MCP tool names visible to `role`, including `browser` ONLY when `browser_use` is
/// `true` and `!role.is_counsel()`.
pub fn tool_names_for_with(role: MemberRole, browser_use: bool) -> Vec<&'static str> {
    tool_names_for_capabilities(role, browser_use, false)
}

/// Returns the MCP tool names visible to `role`, conditionally including `browser` and/or
/// `desktop` ONLY when enabled and `!role.is_counsel()`.
pub fn tool_names_for_capabilities(role: MemberRole, browser_use: bool, computer_use: bool) -> Vec<&'static str> {
    operations_for_capabilities(role, browser_use, computer_use).into_iter().map(|op| op.mcp_name).collect()
}

/// The roles `task_new` and `task_assign` offer `role`, from the selectable ones that take tasks:
/// the Chief also gives features to leads.
fn task_role_words(role: MemberRole) -> Vec<&'static str> {
    let lead = (role == MemberRole::Chief).then_some(MemberRole::Lead);
    lead.into_iter().chain(MemberRole::TAKING).map(MemberRole::word).collect()
}

/// Every work tier's word, the most critical first.
fn tier_words() -> Vec<&'static str> {
    Tier::ALL.into_iter().map(Tier::word).collect()
}

/// Returns the JSON array of MCP tool definitions visible to `role` (excluding conditional
/// `browser`; see [`tools_for_with`]).
pub fn tools_for(role: MemberRole) -> Value {
    tools_for_with(role, false)
}

/// Returns the JSON array of MCP tool definitions visible to `role`, including the single
/// `browser` tool ONLY when `browser_use` is `true` and `!role.is_counsel()`.
pub fn tools_for_with(role: MemberRole, browser_use: bool) -> Value {
    tools_for_capabilities(role, browser_use, false)
}

/// Returns the JSON array of MCP tool definitions visible to `role`, conditionally including
/// `browser` and/or `desktop` ONLY when enabled and `!role.is_counsel()`.
pub fn tools_for_capabilities(role: MemberRole, browser_use: bool, computer_use: bool) -> Value {
    Value::Array(
        operations_for_capabilities(role, browser_use, computer_use)
            .into_iter()
            .map(|op| tool_schema(role, op.mcp_name))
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
        "description": "Optional atomic project-memory entry recorded in the same transaction. Keep secrets, tokens, and provider quota/diagnostics out of summary.",
        "properties": {
            "kind": {
                "type": "string",
                "enum": ["decision", "finding", "attempt", "verification"],
                "description": "Memory record kind"
            },
            "topic": {
                "type": "string",
                "enum": ["requirement", "choice", "change", "risk", "test", "gap"],
                "description": "Memory record topic"
            },
            "summary": text_prop("Optional plain-text summary (at most 1024 UTF-8 bytes; no secrets, tokens, or quota/diagnostic output)"),
            "basis": {
                "type": "string",
                "enum": ["reported", "observed"],
                "description": "Author-declared epistemic basis (default reported; observed means author-observed, never host-verified)"
            },
            "limitation": {
                "type": "string",
                "enum": ["unknown", "partial", "sample", "environment", "none_stated"],
                "description": "Known scope limitation (default unknown)"
            },
            "attempt": {
                "type": "string",
                "enum": ["tried", "failed", "succeeded", "cancelled"],
                "description": "Attempt status (required when kind is attempt; omitted for other kinds)"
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
        "description": "Read what is new for you on the ConsensFlow board. Call this when you are told to read your board inbox.",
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
            "description": "See the team members, their live status, and the tasks. Pass `tasks: \"active\"` for open tasks or `tasks: \"waiting\"` for tasks waiting on work or review.",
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
        "task_new" => {
            // What goes with `after` (`T-415`): the feature a task is for only where it can be named.
            let after = format!(
                "Optional earlier task (e.g. \"T-1\") whose taking member and archived conversation this task continues: it is bound to that member, never another, and waits while that member is not available. Cannot be combined with `tier`: use it alone, with only the optional `role` and `needs`{}",
                if role == MemberRole::Lead { " (and `for_feature`)." } else { "." }
            );
            let mut schema = json!({
                "name": "task_new",
                "description": "Create and route a task by `tier` and `role` (defaults to `worker`) to the first available member there, in a stable order (it waits in line while none is available), or as a tier-less feature to leads (`role: \"lead\"`, Chief only) or image designer (`role: \"designer\"`). Only the user gives a task to a member by name. Use `needs` for blocking prerequisite tasks, `checks` for up to 8 non-blocking review/inspection target IDs, `blind` for CF4 host/board/memory isolation only (shared workspace files, external tools, and personal harness memory lie outside CF4's host boundary), and `after` to continue a task's member and its archived session. Members work in the project's folder.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "title": text_prop("A short title"),
                        "brief": text_prop("What to do, complete enough to be done alone"),
                        "tier": { "type": "string", "enum": tier_words(), "description": "The work tier it needs. Cannot be combined with `after`." },
                        "role": { "type": "string", "enum": task_role_words(role), "description": "Who does it: lead owns a feature end-to-end (Chief only, no tier); worker changes files; frontend builds UI; architect is the Architect / Advisor: research, option analysis, and advice are read-only by default; when assigned architectural or system design work, may write design documents, schemas, contracts, and module skeletons where useful; explicit task restrictions always win; Worker/Frontend handle implementation; reviewer reviews and reports; tester tests; designer generates images (no tier). Defaults to worker." },
                        "needs": { "type": "array", "items": { "type": "string" }, "description": "Optional prerequisite tasks (e.g. [\"T-12\", \"T-19\"]) that must finish before this task starts: IDs returned by the board, which are not consecutive; create prerequisite tasks in an earlier call" },
                        "checks": { "type": "array", "items": { "type": "string" }, "description": "Optional non-blocking review/inspection target task IDs (at most 8, e.g. [\"T-1\", \"T-2\"]); never holds dispatch" },
                        "blind": { "type": "boolean", "description": "Optional blind-task isolation (default false). Enforces CF4 host/board/memory isolation only; shared workspace files, external tools, and personal harness memory lie outside CF4's host boundary. Cannot be combined with `after` or standing roles." },
                        "after": text_prop(&after)
                    },
                    "required": ["title", "brief"]
                }
            });
            // Only a lead names the feature a task is for, and only while it holds two or more.
            if role == MemberRole::Lead {
                schema["inputSchema"]["properties"]["for_feature"] = text_prop(
                    "The feature (e.g. \"T-3\") this task is for: needed only while you hold two or more features at once",
                );
            }
            schema
        }
        "task_assign" => {
            // A task's owner (`owner_of`) is the coordinator that gave it while it still
            // coordinates, otherwise the Chief: a lead owns only what it gave.
            let owned = if role == MemberRole::Lead {
                "a task you gave"
            } else {
                "a task (one you gave, or one no current lead gave)"
            };
            json!({
                "name": "task_assign",
                "description": format!(
                    "Give a task in the backlog to the first available member of a `role` and `tier`, in a stable order: its own route when neither is named. Only the user gives a task to a member by name. As the owner of {owned}, you may also reassign it while it is still in line (`lined`), or while it is under way (`queued`, `working` or `waiting`) and its member's block holds it (`held`) or its stop was not confirmed (`blocked`): it moves only once its run's end is proven, and its member stays blocked. You may also reassign an unread `queued` task once automatic delivery is exhausted (stopped, in-progress, waiting, or protected-input tasks are refused). A question asked or a rate limit alone never makes a task assignable."
                ),
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "task_id": text_prop("The task (T-<n>)"),
                        "role": { "type": "string", "enum": task_role_words(role), "description": "The role to give it to; its own route's when left out" },
                        "tier": { "type": "string", "enum": tier_words(), "description": "The work tier to give it to; its own route's when left out" }
                    },
                    "required": ["task_id"]
                }
            })
        }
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
            MemberRole::Lead => json!({
                "name": "task_show",
                "description": "Read a task or your open feature: its brief, state, dependencies, and result. Omit `task_id` for the feature you hold.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "task_id": text_prop("The task or feature (T-<n>); omit for the feature you hold") }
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
        "task_finish" => match role {
            MemberRole::Lead => json!({
                "name": "task_finish",
                "description": "Finish a feature of yours: summarize what was asked, what changed, what you verified and how, and any remaining gap. Its single result goes to the Chief, freeing you for the next feature. Optional `outcome` records whether the work is `success` (default), `partial`, or `blocked`; non-success outcomes hold dependent tasks until resolved. Optional `memory` atomically saves a project-memory entry.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "task_id": text_prop("The feature (T-<n>): needed when one was sent back to you; omit for the one you hold"),
                        "result": text_prop("Complete summary of what changed, what you verified, and any gap"),
                        "outcome": outcome_prop("How the work came out: success (default), partial, or blocked. Partial and blocked hold dependent tasks until resolved."),
                        "memory": memory_contribution_prop()
                    },
                    "required": ["result"]
                }
            }),
            _ => json!({
                "name": "task_finish",
                "description": "Report the result of the task you hold: summarize what you changed or found, how you verified it, and any remaining gap. Optional `outcome` records whether the work is `success` (default), `partial`, or `blocked`. Optional `memory` atomically saves a project-memory entry.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "result": text_prop("Your complete task result (concise summary, verification, or findings)"),
                        "outcome": outcome_prop("How the work came out: success (default), partial, or blocked."),
                        "memory": memory_contribution_prop()
                    },
                    "required": ["result"]
                }
            }),
        },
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
            "description": "Send a done task back to its member with what to change; or, for the Chief, send a lead's finished feature back to its lead with the defect, beside what it holds now.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": text_prop("The task (T-<n>)"),
                    "note": text_prop("What to change")
                },
                "required": ["task_id", "note"]
            }
        }),
        "task_check" => json!({
            "name": "task_check",
            "description": "Record what you verified yourself of a lead's finished feature: it is shown checked. Optional `outcome` confirms or overrides the feature's outcome (`success`, `partial`, or `blocked`); omit to preserve what the lead reported. Setting `success` releases waiting dependents; `partial` or `blocked` holds them. Optional `memory` atomically saves a project-memory entry.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": text_prop("The feature (T-<n>)"),
                    "what": text_prop("What you verified yourself, and how"),
                    "outcome": outcome_prop("Optional outcome override: success, partial, or blocked. Omit to preserve what the lead reported."),
                    "memory": memory_contribution_prop()
                },
                "required": ["task_id", "what"]
            }
        }),
        "task_cancel" => json!({
            "name": "task_cancel",
            "description": "Cancel an unfinished task or feature, revoking its terminal grant and freeing any blocked slot. A feature's unfinished tasks are cancelled with it. Any other task that needs it (`needs`) stays blocked, and reassigning that task does not release it, until its needs are edited (`task_edit`) or it is cancelled.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": text_prop("The task or feature (T-<n>)"),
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
                MemberRole::Lead => {
                    "Ask the Chief a question when you are blocked. The reply arrives in your inbox after your current turn ends."
                }
                _ => {
                    "Ask whoever gave you your task a question when you are blocked, then end your turn to wait for the answer."
                }
            };
            let schema = if role == MemberRole::Lead {
                json!({
                    "type": "object",
                    "properties": {
                        "question": text_prop("Your question"),
                        "task_id": text_prop("The feature it is about (T-<n>): needed when one was sent back to you; omit for the one you hold")
                    },
                    "required": ["question"]
                })
            } else {
                json!({
                    "type": "object",
                    "properties": { "question": text_prop("Your question") },
                    "required": ["question"]
                })
            };
            json!({ "name": "ask", "description": description, "inputSchema": schema })
        }
        "say" => {
            let description = if role == MemberRole::Chief {
                format!(
                    "Write to a team member by its name (pass `task_id` when a taking member holds multiple open tasks), or to the user as \"person\" (\"you\" and \"human\" are accepted aliases). {} Write to a task as `to: \"T-<n>\"`: added to its brief until its member reads it, then to whoever holds it.",
                    cf_engine::text::SAY_PERSON_INBOX
                )
            } else if role == MemberRole::Lead {
                "Write to the Chief, or to a worker holding a task you gave, by its name (pass `task_id` when that worker holds multiple open tasks). Write to a task you gave as `to: \"T-<n>\"`: added to its brief until its member reads it, then to whoever holds it.".to_owned()
            } else if role.is_counsel() {
                format!(
                    "Write directly to the user (\"person\" / \"you\"), or draft a note to the Chief — held pending user approval before delivery; its message id is returned, to revise it with `message_revise` while it waits. {} Cannot message leads, workers, or another Counsel.",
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
                MemberRole::Lead => {
                    "The Chief's name, the name of a worker holding a task you gave, or a task you gave (T-<n>)"
                }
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
            "description": "Search this project's CF4 Memory using diacritic- and case-normalized lexical search with strict filters (`task_id`, `kind`, `topic`, `id`, `history`). Default limit is 5 (max 20). Denied on blind or unclassified tasks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": text_prop("Optional free-text search query (at most 256 bytes, 12 terms)"),
                    "task_id": text_prop("Optional source task filter (T-<n>)"),
                    "kind": {
                        "type": "string",
                        "enum": ["decision", "finding", "attempt", "verification"],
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
        "memory_save" => json!({
            "name": "memory_save",
            "description": "Save an explicit project-scoped CF4 Memory entry (plain-text summary at most 1024 UTF-8 bytes; keep secrets, tokens, and provider quota/diagnostics out). Returns a non-sensitive confirmation handle without echoing summary.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["decision", "finding", "attempt", "verification"],
                        "description": "Memory record kind"
                    },
                    "topic": {
                        "type": "string",
                        "enum": ["requirement", "choice", "change", "risk", "test", "gap"],
                        "description": "Memory record topic"
                    },
                    "summary": text_prop("Optional plain-text summary (at most 1024 UTF-8 bytes; no secrets, tokens, or quota/diagnostic output)"),
                    "basis": {
                        "type": "string",
                        "enum": ["reported", "observed"],
                        "description": "Author-declared epistemic basis (default reported; observed means author-observed, never host-verified)"
                    },
                    "limitation": {
                        "type": "string",
                        "enum": ["unknown", "partial", "sample", "environment", "none_stated"],
                        "description": "Known scope limitation (default unknown)"
                    },
                    "attempt": {
                        "type": "string",
                        "enum": ["tried", "failed", "succeeded", "cancelled"],
                        "description": "Attempt status (required when kind is attempt; omitted for other kinds)"
                    },
                    "verdict": {
                        "type": "string",
                        "enum": ["pass", "fail", "inconclusive", "not_run"],
                        "description": "Verification verdict (required when kind is verification; omitted for other kinds)"
                    },
                    "task_id": text_prop("Optional source task (T-<n>); defaults to project scope for Chief, sole open feature for Lead, or own scoped task for taking roles"),
                    "supersedes": text_prop("Optional earlier memory handle (M-<n>) that this record supersedes")
                },
                "required": ["kind", "topic"]
            }
        }),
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
        spec if spec.starts_with("spec_") => crate::specs_cmd::tool_schema(spec),
        "browser" => crate::browser_cmd::tool_schema(),
        "desktop" => crate::desktop_cmd::tool_schema(),
        other => unreachable!("unknown catalog tool: {other}"),
    }
}

/// Validates and converts an MCP tool call into a [`BoardCall`], enforcing role visibility and
/// strict argument typing (with conditional `browser` and `desktop` disabled; see
/// [`call_for_capabilities`]).
pub fn call_for(role: MemberRole, name: &str, arguments: &Value) -> Result<BoardCall, CatalogError> {
    call_for_capabilities(role, false, false, name, arguments)
}

/// Validates and converts an MCP tool call into a [`BoardCall`], enforcing role visibility,
/// per-session ConsensFlow Browser Use gating (`browser_use`), and strict argument typing.
pub fn call_for_with(
    role: MemberRole,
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
    role: MemberRole,
    browser_use: bool,
    computer_use: bool,
    name: &str,
    arguments: &Value,
) -> Result<BoardCall, CatalogError> {
    tool_call_for(role, browser_use, computer_use, name, arguments).map(|request| request.call)
}

/// Only `call` travels to the board. The client keeps the requested view for its reply.
pub struct ToolCall {
    pub call: BoardCall,
    pub spec_body: crate::specs_cmd::SpecBodyMode,
}

pub(crate) fn tool_call_for(
    role: MemberRole,
    browser_use: bool,
    computer_use: bool,
    name: &str,
    arguments: &Value,
) -> Result<ToolCall, CatalogError> {
    let offered = OPERATIONS.iter().any(|op| {
        op.mcp_name == name
            && op.visibility.allows(role)
            && (op.mcp_name != "browser" || browser_use)
            && (op.mcp_name != "desktop" || computer_use)
    });
    if !offered {
        if name == "browser" {
            let message = if role.is_counsel() {
                "the browser tool is not available for Counsel (read-only advisor)"
            } else {
                "the browser tool is not enabled for this session (ConsensFlow Browser Use is not active)"
            };
            return Err(CatalogError::new(CatalogError::UNKNOWN_TOOL, message));
        }
        if name == "desktop" {
            let message = if role.is_counsel() {
                "the desktop tool is not available for Counsel (read-only advisor)"
            } else {
                "the desktop tool is not enabled for this session (ConsensFlow Computer Use is not active)"
            };
            return Err(CatalogError::new(CatalogError::UNKNOWN_TOOL, message));
        }
        return Err(CatalogError::new(
            CatalogError::UNKNOWN_TOOL,
            format!("the board has no tool named {name} for this team member"),
        ));
    }
    let need = |key: &str| match arguments.get(key) {
        None | Some(Value::Null) => {
            Err(CatalogError::new(CatalogError::MISSING_ARGUMENT, format!("{name} needs {key}")))
        }
        Some(Value::String(text)) => Ok(text.clone()),
        Some(other) => Err(CatalogError::new(
            CatalogError::INVALID_ARGUMENT,
            format!("{name}'s {key} must be a string; got {other}. Nothing was done."),
        )),
    };
    let may = |key: &str| match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(other) => Err(CatalogError::new(
            CatalogError::INVALID_ARGUMENT,
            format!("{name}'s {key} is given as text, in quotes; it was given as {other}. Nothing was done."),
        )),
    };
    let may_bool = |key: &str| match arguments.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(other) => Err(CatalogError::new(
            CatalogError::INVALID_ARGUMENT,
            format!("{name}'s {key} must be a boolean; got {other}. Nothing was done."),
        )),
    };
    let may_positive = |key: &str, suffix: &str| match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(num)) => match num.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0) {
            Some(n) => Ok(Some(n)),
            None => Err(CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                format!("{name}'s {key} must be a positive integer{suffix}; got {num}."),
            )),
        },
        Some(other) => Err(CatalogError::new(
            CatalogError::INVALID_ARGUMENT,
            format!("{name}'s {key} must be a positive integer; got {other}."),
        )),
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
    // A tier and a role as a task is given by them (`task_new`, `task_assign`).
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
                let unknown = || format!("a task's role is lead, {}, not {word}", MemberRole::taking_words());
                crate::args::selectable_role(&word, unknown)
                    .and_then(|role| if role.holds_work() { Ok(role) } else { Err(unknown()) })
                    .map_err(|why| CatalogError::new(CatalogError::INVALID_ARGUMENT, why))
            })
            .transpose()
    };
    // Only the person gives a task to a member by name (`TEAM-4`): an agent's call that names one
    // is refused here, with nothing sent, never sent on by its role and tier instead.
    let named_by_the_person_alone = |key: &str| match arguments.get(key) {
        None | Some(Value::Null) => Ok(()),
        Some(_) => Err(CatalogError::new(
            CatalogError::INVALID_ARGUMENT,
            format!(
                "{name}'s {key}: only the user gives a task to a member by name. Give it by `role` and `tier`. \
                 Nothing was done."
            ),
        )),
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
    let json_type_name = |val: &Value| match val {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    };
    let need_no_echo = |key: &str| match arguments.get(key) {
        None | Some(Value::Null) => {
            Err(CatalogError::new(CatalogError::MISSING_ARGUMENT, format!("{name} needs {key}")))
        }
        Some(Value::String(text)) => Ok(text.clone()),
        Some(other) => Err(CatalogError::new(
            CatalogError::INVALID_ARGUMENT,
            format!("{name}'s {key} must be a string; got {}. Nothing was done.", json_type_name(other)),
        )),
    };
    let may_no_echo = |key: &str| match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(other) => Err(CatalogError::new(
            CatalogError::INVALID_ARGUMENT,
            format!("{name}'s {key} must be a string; got {}. Nothing was done.", json_type_name(other)),
        )),
    };
    let may_bool_no_echo = |key: &str| match arguments.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(other) => Err(CatalogError::new(
            CatalogError::INVALID_ARGUMENT,
            format!("{name}'s {key} must be a boolean; got {}. Nothing was done.", json_type_name(other)),
        )),
    };
    let may_positive_no_echo = |key: &str| match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(num)) => match num.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0) {
            Some(n) => Ok(Some(n)),
            None => Err(CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                format!("{name}'s {key} must be a positive integer. Nothing was done."),
            )),
        },
        Some(other) => Err(CatalogError::new(
            CatalogError::INVALID_ARGUMENT,
            format!("{name}'s {key} must be a positive integer; got {}. Nothing was done.", json_type_name(other)),
        )),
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
        MemoryKind::from_word(word).ok_or_else(|| {
            CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                "a memory kind must be one of: decision, finding, attempt, verification",
            )
        })
    };
    let parse_topic = |word: &str| {
        MemoryTopic::from_word(word).ok_or_else(|| {
            CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                "a memory topic must be one of: requirement, choice, change, risk, test, gap",
            )
        })
    };
    let parse_basis = |word: &str| {
        MemoryBasis::from_word(word).ok_or_else(|| {
            CatalogError::new(CatalogError::INVALID_ARGUMENT, "a memory basis must be one of: reported, observed")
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
    let parse_attempt = |word: &str| {
        MemoryAttempt::from_word(word).ok_or_else(|| {
            CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                "a memory attempt status must be one of: tried, failed, succeeded, cancelled",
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
        let obj = match arguments.get("memory") {
            None | Some(Value::Null) => return Ok(None),
            Some(Value::Object(map)) => map,
            Some(other) => {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    format!("{name}'s memory must be a JSON object; got {}. Nothing was done.", json_type_name(other)),
                ));
            }
        };
        for key in obj.keys() {
            if !matches!(
                key.as_str(),
                "kind" | "topic" | "summary" | "basis" | "limitation" | "attempt" | "verdict" | "supersedes"
            ) {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    format!(
                        "{name}'s memory has an unknown field (allowed fields: kind, topic, summary, basis, \
                         limitation, attempt, verdict, supersedes). Nothing was done."
                    ),
                ));
            }
        }
        let field_str = |key: &str| match obj.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(other) => Err(CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                format!("{name}'s memory.{key} must be a string; got {}. Nothing was done.", json_type_name(other)),
            )),
        };
        let kind_word = field_str("kind")?
            .ok_or_else(|| CatalogError::new(CatalogError::MISSING_ARGUMENT, format!("{name}'s memory needs kind")))?;
        let topic_word = field_str("topic")?
            .ok_or_else(|| CatalogError::new(CatalogError::MISSING_ARGUMENT, format!("{name}'s memory needs topic")))?;
        let supersedes = match obj.get("supersedes") {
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
            basis: field_str("basis")?.as_deref().map(parse_basis).transpose()?,
            limitation: field_str("limitation")?.as_deref().map(parse_limitation).transpose()?,
            attempt: field_str("attempt")?.as_deref().map(parse_attempt).transpose()?,
            verdict: field_str("verdict")?.as_deref().map(parse_verdict).transpose()?,
            supersedes,
        }))
    };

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
            named_by_the_person_alone("to")?;
            BoardCall::TaskNew {
                title: need("title")?,
                brief: need("brief")?,
                assignee: None,
                tier: may_tier()?,
                role: may_task_role()?,
                needs: may_string_list("needs")?,
                after: may("after")?,
                for_feature: may("for_feature")?,
                checks: may_string_list_no_echo("checks")?,
                blind: may_bool_no_echo("blind")?,
            }
        }
        "task_assign" => {
            named_by_the_person_alone("member")?;
            BoardCall::TaskAssign { task_id: need("task_id")?, member: None, role: may_task_role()?, tier: may_tier()? }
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
        "task_finish" => {
            if arguments.get("supersedes").is_some() {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    "task_finish does not accept top-level supersedes; pass memory.supersedes inside the memory \
                     object. Nothing was done.",
                ));
            }
            BoardCall::TaskFinish {
                task_id: may("task_id")?,
                result: need("result")?,
                outcome: may_outcome()?,
                memory: may_memory_contribution()?,
            }
        }
        "task_accept" => BoardCall::TaskAccept { task_id: need("task_id")?, outcome: may_outcome()? },
        "task_rework" => BoardCall::TaskRework { task_id: need("task_id")?, note: need("note")? },
        "task_check" => {
            if arguments.get("supersedes").is_some() {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    "task_check does not accept top-level supersedes; pass memory.supersedes inside the memory \
                     object. Nothing was done.",
                ));
            }
            BoardCall::TaskCheck {
                task_id: need("task_id")?,
                what: need("what")?,
                outcome: may_outcome()?,
                memory: may_memory_contribution()?,
            }
        }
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
            basis: may_no_echo("basis")?.as_deref().map(parse_basis).transpose()?,
            limitation: may_no_echo("limitation")?.as_deref().map(parse_limitation).transpose()?,
            attempt: may_no_echo("attempt")?.as_deref().map(parse_attempt).transpose()?,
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
mod tests {
    use std::path::Path;

    use super::*;

    /// Every catalog operation must have a valid CLI parser counterpart and produce the same
    /// [`BoardCall`] variant across CLI and MCP (`ARCH-18`, `ARCH-22`).
    #[test]
    fn cli_and_mcp_catalog_have_full_parity_for_every_operation() {
        let cwd = Path::new("/work/demo");
        let cases: Vec<(&str, MemberRole, Vec<&str>, Value)> = vec![
            ("inbox_read", MemberRole::Worker, vec!["inbox"], json!({})),
            ("role_read", MemberRole::Worker, vec!["role"], json!({})),
            ("board_show", MemberRole::Chief, vec!["board"], json!({})),
            ("board_show", MemberRole::Chief, vec!["board", "--active"], json!({ "tasks": "active" })),
            ("board_show", MemberRole::Counsel, vec!["board", "--waiting"], json!({ "tasks": "waiting" })),
            (
                "history",
                MemberRole::Chief,
                vec!["history", "--page", "2", "--find", "sql", "--tools"],
                json!({ "page": 2, "find": "sql", "tools": true }),
            ),
            (
                "history",
                MemberRole::Chief,
                vec!["history", "--participant", "user", "--dialogue"],
                json!({ "participant": "user", "dialogue": true }),
            ),
            (
                "history",
                MemberRole::Counsel,
                vec!["history", "--of", "chief", "--participant", "user", "--dialogue"],
                json!({ "of": "chief", "participant": "user", "dialogue": true }),
            ),
            ("history", MemberRole::Counsel, vec!["history", "--message", "m-7"], json!({ "message_id": "m-7" })),
            (
                "history",
                MemberRole::Counsel,
                vec!["history", "--of", "chief", "--message", "m-7"],
                json!({ "of": "chief", "message_id": "m-7" }),
            ),
            (
                "task_new",
                MemberRole::Chief,
                vec![
                    "task",
                    "new",
                    "Build API",
                    "--brief",
                    "Expose /health",
                    "--tier",
                    "standard",
                    "--role",
                    "worker",
                    "--needs",
                    "T-1,T-2",
                ],
                json!({
                    "title": "Build API",
                    "brief": "Expose /health",
                    "tier": "standard",
                    "role": "worker",
                    "needs": ["T-1", "T-2"]
                }),
            ),
            (
                "task_new",
                MemberRole::Lead,
                vec!["task", "new", "Fix", "--brief", "Do", "--tier", "light", "--for", "T-3"],
                json!({ "title": "Fix", "brief": "Do", "tier": "light", "for_feature": "T-3" }),
            ),
            (
                "task_assign",
                MemberRole::Chief,
                vec!["task", "assign", "T-1", "--role", "reviewer", "--tier", "complex"],
                json!({ "task_id": "T-1", "role": "reviewer", "tier": "complex" }),
            ),
            ("task_assign", MemberRole::Lead, vec!["task", "assign", "T-1"], json!({ "task_id": "T-1" })),
            (
                "task_edit",
                MemberRole::Chief,
                vec!["task", "edit", "T-2", "--brief", "Fixed", "--needs", "T-3,T-4"],
                json!({ "task_id": "T-2", "brief": "Fixed", "needs": ["T-3", "T-4"] }),
            ),
            // `none` and `[]` clear every need; a brief left out stays as it is.
            (
                "task_edit",
                MemberRole::Lead,
                vec!["task", "edit", "T-2", "--needs", "none"],
                json!({ "task_id": "T-2", "needs": [] }),
            ),
            (
                "task_edit",
                MemberRole::Lead,
                vec!["task", "edit", "T-2", "--needs", ""],
                json!({ "task_id": "T-2", "needs": [] }),
            ),
            // Needs left out (or null) stay as they are.
            (
                "task_edit",
                MemberRole::Chief,
                vec!["task", "edit", "T-2", "--brief", "Only this"],
                json!({ "task_id": "T-2", "brief": "Only this", "needs": null }),
            ),
            ("task_show", MemberRole::Chief, vec!["task", "show", "T-1"], json!({ "task_id": "T-1" })),
            ("task_show", MemberRole::Worker, vec!["task", "show"], json!({})),
            (
                "task_finish",
                MemberRole::Worker,
                vec!["task", "finish", "All tests pass"],
                json!({ "result": "All tests pass" }),
            ),
            (
                "task_finish",
                MemberRole::Worker,
                vec!["task", "finish", "--outcome", "blocked", "Blocked on registry"],
                json!({ "result": "Blocked on registry", "outcome": "blocked" }),
            ),
            (
                "task_finish",
                MemberRole::Lead,
                vec!["task", "finish", "T-2", "--outcome", "partial", "Core done"],
                json!({ "task_id": "T-2", "result": "Core done", "outcome": "partial" }),
            ),
            ("task_accept", MemberRole::Chief, vec!["task", "accept", "T-1"], json!({ "task_id": "T-1" })),
            (
                "task_accept",
                MemberRole::Chief,
                vec!["task", "accept", "T-1", "--outcome", "partial"],
                json!({ "task_id": "T-1", "outcome": "partial" }),
            ),
            (
                "task_rework",
                MemberRole::Chief,
                vec!["task", "rework", "T-1", "Handle empty input"],
                json!({ "task_id": "T-1", "note": "Handle empty input" }),
            ),
            (
                "task_check",
                MemberRole::Chief,
                vec!["task", "check", "T-1", "Ran cargo test"],
                json!({ "task_id": "T-1", "what": "Ran cargo test" }),
            ),
            (
                "task_check",
                MemberRole::Chief,
                vec!["task", "check", "T-1", "--outcome", "success", "Verified all"],
                json!({ "task_id": "T-1", "what": "Verified all", "outcome": "success" }),
            ),
            (
                "task_cancel",
                MemberRole::Chief,
                vec!["task", "cancel", "T-1", "Superseded"],
                json!({ "task_id": "T-1", "reason": "Superseded" }),
            ),
            (
                "answer",
                MemberRole::Chief,
                vec!["answer", "m-3", "Use SQLite"],
                json!({ "message_id": "m-3", "body": "Use SQLite" }),
            ),
            ("ask", MemberRole::Worker, vec!["ask", "Which port?"], json!({ "question": "Which port?" })),
            ("messages_log", MemberRole::Counsel, vec!["messages", "--all"], json!({})),
            ("messages_log", MemberRole::Counsel, vec!["messages", "--all", "--compact"], json!({ "compact": true })),
            (
                "messages_log",
                MemberRole::Counsel,
                vec!["messages", "--all", "--message", "m-12"],
                json!({ "message_id": "m-12" }),
            ),
            (
                "say",
                MemberRole::Chief,
                vec!["say", "w1", "--task", "T-1", "Use tabs"],
                json!({ "to": "w1", "task_id": "T-1", "body": "Use tabs" }),
            ),
            (
                "message_revise",
                MemberRole::Counsel,
                vec!["message", "revise", "m-4", "Check auth.rs first."],
                json!({ "message_id": "m-4", "body": "Check auth.rs first." }),
            ),
            (
                "memory_search",
                MemberRole::Counsel,
                vec![
                    "memory",
                    "search",
                    "sqlite",
                    "snapshot",
                    "--task",
                    "T-4",
                    "--kind",
                    "decision",
                    "--topic",
                    "choice",
                    "--id",
                    "M-2",
                    "--history",
                    "--limit",
                    "10",
                ],
                json!({
                    "query": "sqlite snapshot",
                    "task_id": "T-4",
                    "kind": "decision",
                    "topic": "choice",
                    "id": "M-2",
                    "history": true,
                    "limit": 10
                }),
            ),
            (
                "memory_save",
                MemberRole::Worker,
                vec![
                    "memory",
                    "save",
                    "--kind",
                    "verification",
                    "--topic",
                    "test",
                    "--summary",
                    "Auth suite passes on macOS",
                    "--basis",
                    "observed",
                    "--limitation",
                    "environment",
                    "--verdict",
                    "pass",
                    "--task",
                    "T-5",
                    "--supersedes",
                    "M-1",
                ],
                json!({
                    "kind": "verification",
                    "topic": "test",
                    "summary": "Auth suite passes on macOS",
                    "basis": "observed",
                    "limitation": "environment",
                    "verdict": "pass",
                    "task_id": "T-5",
                    "supersedes": "M-1"
                }),
            ),
            ("memory_withdraw", MemberRole::Chief, vec!["memory", "withdraw", "M-2"], json!({ "handle": "M-2" })),
            (
                "task_new",
                MemberRole::Chief,
                vec![
                    "task",
                    "new",
                    "Blind audit",
                    "--brief",
                    "Review neutral criteria",
                    "--role",
                    "reviewer",
                    "--tier",
                    "standard",
                    "--checks",
                    "T-1,T-2",
                    "--blind",
                ],
                json!({
                    "title": "Blind audit",
                    "brief": "Review neutral criteria",
                    "role": "reviewer",
                    "tier": "standard",
                    "checks": ["T-1", "T-2"],
                    "blind": true
                }),
            ),
            (
                "task_edit",
                MemberRole::Chief,
                vec!["task", "edit", "T-2", "--checks", "T-4,T-5"],
                json!({ "task_id": "T-2", "checks": ["T-4", "T-5"] }),
            ),
            (
                "task_edit",
                MemberRole::Lead,
                vec!["task", "edit", "T-2", "--checks", "none"],
                json!({ "task_id": "T-2", "checks": [] }),
            ),
            (
                "task_finish",
                MemberRole::Worker,
                vec![
                    "task",
                    "finish",
                    "--outcome",
                    "partial",
                    "--memory",
                    "attempt",
                    "--topic",
                    "gap",
                    "--summary",
                    "Retry loop timed out on mock",
                    "--basis",
                    "observed",
                    "--limitation",
                    "sample",
                    "--attempt",
                    "failed",
                    "--supersedes",
                    "M-2",
                    "Partial progress recorded",
                ],
                json!({
                    "result": "Partial progress recorded",
                    "outcome": "partial",
                    "memory": {
                        "kind": "attempt",
                        "topic": "gap",
                        "summary": "Retry loop timed out on mock",
                        "basis": "observed",
                        "limitation": "sample",
                        "attempt": "failed",
                        "supersedes": "M-2"
                    }
                }),
            ),
            (
                "task_check",
                MemberRole::Chief,
                vec![
                    "task",
                    "check",
                    "T-9",
                    "--outcome",
                    "success",
                    "--memory",
                    "verification",
                    "--topic",
                    "test",
                    "--summary",
                    "Integration tests green",
                    "--basis",
                    "observed",
                    "--limitation",
                    "none_stated",
                    "--verdict",
                    "pass",
                    "--supersedes",
                    "M-3",
                    "Verified feature T-9",
                ],
                json!({
                    "task_id": "T-9",
                    "what": "Verified feature T-9",
                    "outcome": "success",
                    "memory": {
                        "kind": "verification",
                        "topic": "test",
                        "summary": "Integration tests green",
                        "basis": "observed",
                        "limitation": "none_stated",
                        "verdict": "pass",
                        "supersedes": "M-3"
                    }
                }),
            ),
            ("spec_list", MemberRole::Worker, vec!["spec", "list"], json!({})),
            (
                "spec_list",
                MemberRole::Counsel,
                vec!["spec", "list", "--status", "paused"],
                json!({ "status": "paused" }),
            ),
            ("spec_get", MemberRole::Reviewer, vec!["spec", "get", "native-specs"], json!({ "slug": "native-specs" })),
            (
                "spec_create",
                MemberRole::Chief,
                vec![
                    "spec",
                    "create",
                    "native-specs",
                    "--title",
                    "Native Specs",
                    "--priority",
                    "high",
                    "--objective",
                    "Host-stored specs",
                    "--body",
                    "## Design",
                    "--criterion",
                    "Isolated per project",
                    "--criterion",
                    "Ratio 3:1 holds",
                    "--milestone",
                    "m1:Schema:done:Layout 46: shipped",
                    "--milestone",
                    "m2:CLI",
                ],
                json!({
                    "slug": "native-specs",
                    "title": "Native Specs",
                    "priority": "high",
                    "objective": "Host-stored specs",
                    "body_md": "## Design",
                    "criteria": ["Isolated per project", "Ratio 3:1 holds"],
                    "milestones": [
                        { "id": "m1", "title": "Schema", "status": "done", "summary": "Layout 46: shipped" },
                        { "id": "m2", "title": "CLI" }
                    ]
                }),
            ),
            (
                "spec_create",
                MemberRole::Lead,
                vec!["spec", "create", "auth", "--title", "Auth"],
                json!({ "slug": "auth", "title": "Auth" }),
            ),
            (
                "spec_update",
                MemberRole::Lead,
                vec![
                    "spec",
                    "update",
                    "native-specs",
                    "--priority",
                    "low",
                    "--criterion",
                    "1:Isolated per project and per folder",
                    "--criterion",
                    "New: exported offline",
                    "--recheck",
                    "2,3",
                ],
                json!({
                    "slug": "native-specs",
                    "priority": "low",
                    "criteria": [
                        { "seq": 1, "text": "Isolated per project and per folder" },
                        { "text": "New: exported offline" }
                    ],
                    "recheck_seqs": [2, 3]
                }),
            ),
            (
                "spec_update",
                MemberRole::Chief,
                vec!["spec", "update", "native-specs", "--title", "Specs", "--milestone", "m1:Schema:done"],
                json!({
                    "slug": "native-specs",
                    "title": "Specs",
                    "milestones": [{ "id": "m1", "title": "Schema", "status": "done" }]
                }),
            ),
            ("spec_pause", MemberRole::Chief, vec!["spec", "pause", "native-specs"], json!({ "slug": "native-specs" })),
            (
                "spec_resume",
                MemberRole::Lead,
                vec!["spec", "resume", "native-specs"],
                json!({ "slug": "native-specs" }),
            ),
            (
                "spec_status",
                MemberRole::Chief,
                vec!["spec", "status", "native-specs", "completed"],
                json!({ "slug": "native-specs", "status": "completed" }),
            ),
            (
                "spec_accept",
                MemberRole::Chief,
                vec!["spec", "accept", "native-specs", "2"],
                json!({ "slug": "native-specs", "seq": 2 }),
            ),
            (
                "spec_accept",
                MemberRole::Lead,
                vec!["spec", "accept", "native-specs", "2", "--undo"],
                json!({ "slug": "native-specs", "seq": 2, "accepted": false }),
            ),
            (
                "spec_link_task",
                MemberRole::Chief,
                vec!["spec", "link-task", "native-specs", "t-7"],
                json!({ "slug": "native-specs", "task_id": "T-7" }),
            ),
            (
                "spec_unlink_task",
                MemberRole::Lead,
                vec!["spec", "unlink-task", "native-specs", "T-7"],
                json!({ "slug": "native-specs", "task_id": "7" }),
            ),
            (
                "spec_link_memory",
                MemberRole::Chief,
                vec!["spec", "link-memory", "native-specs", "M-4"],
                json!({ "slug": "native-specs", "handle": "M-4" }),
            ),
            (
                "spec_unlink_memory",
                MemberRole::Lead,
                vec!["spec", "unlink-memory", "native-specs", "m-4"],
                json!({ "slug": "native-specs", "handle": "M-4" }),
            ),
            ("spec_export", MemberRole::Chief, vec!["spec", "export"], json!({})),
            (
                "spec_export",
                MemberRole::Lead,
                vec!["spec", "export", "native-specs"],
                json!({ "slug": "native-specs" }),
            ),
            (
                "browser",
                MemberRole::Worker,
                vec![
                    "browser",
                    "open",
                    "http://127.0.0.1:3000/login",
                    "--target",
                    "authenticated",
                    "--viewport",
                    "1280x720",
                    "--color-scheme",
                    "dark",
                ],
                json!({
                    "action": "open",
                    "url": "http://127.0.0.1:3000/login",
                    "target": "authenticated",
                    "viewport": "1280x720",
                    "colorScheme": "dark"
                }),
            ),
            ("browser", MemberRole::Worker, vec!["browser", "inspect"], json!({ "action": "inspect" })),
            (
                "browser",
                MemberRole::Chief,
                vec!["browser", "click", "el-3"],
                json!({ "action": "click", "elementRef": "el-3" }),
            ),
            (
                "browser",
                MemberRole::Worker,
                vec!["browser", "fill", "el-4", "hello"],
                json!({ "action": "fill", "elementRef": "el-4", "value": "hello" }),
            ),
            (
                "browser",
                MemberRole::Worker,
                vec!["browser", "press", "Enter"],
                json!({ "action": "press", "key": "Enter" }),
            ),
            ("browser", MemberRole::Worker, vec!["browser", "press", " "], json!({ "action": "press", "key": " " })),
            (
                "browser",
                MemberRole::Tester,
                vec!["browser", "press", "Enter", "--element-ref", "el-1-2"],
                json!({ "action": "press", "key": "Enter", "elementRef": "el-1-2" }),
            ),
            (
                "browser",
                MemberRole::Tester,
                vec!["browser", "wait", "--text", "Ready", "--selector", "#ok", "--timeout-ms", "2000"],
                json!({ "action": "wait", "text": "Ready", "selector": "#ok", "timeoutMs": 2000 }),
            ),
            (
                "browser",
                MemberRole::Worker,
                vec!["browser", "select-tab", "tab-2"],
                json!({ "action": "selectTab", "tabRef": "tab-2" }),
            ),
            (
                "browser",
                MemberRole::Worker,
                vec!["browser", "close-tab", "tab-2"],
                json!({ "action": "closeTab", "tabRef": "tab-2" }),
            ),
            (
                "browser",
                MemberRole::Worker,
                vec!["browser", "close-session", "--target", "authenticated"],
                json!({ "action": "closeSession", "target": "authenticated" }),
            ),
            (
                "browser",
                MemberRole::Worker,
                vec![
                    "browser",
                    "request-login",
                    "--url",
                    "https://staging.example.com/login",
                    "--reason",
                    "Check staging",
                ],
                json!({ "action": "requestLogin", "url": "https://staging.example.com/login", "reason": "Check staging" }),
            ),
            (
                "browser",
                MemberRole::Tester,
                vec!["browser", "request-login", "--reason", "Check staging", "--url", "http://127.0.0.1:3000/"],
                json!({
                    "action": "requestLogin",
                    "target": "authenticated",
                    "url": "http://127.0.0.1:3000/",
                    "reason": "Check staging"
                }),
            ),
            (
                "browser",
                MemberRole::Reviewer,
                vec!["browser", "diagnose", "lighthouse", "--url", "https://example.com"],
                json!({ "action": "diagnose", "diagnosticKind": "lighthousePerformanceSeo", "url": "https://example.com" }),
            ),
            (
                "browser",
                MemberRole::Worker,
                vec!["browser", "diagnose", "trace-metrics"],
                json!({ "action": "diagnose", "diagnosticKind": "internalTraceMetrics" }),
            ),
            ("desktop", MemberRole::Worker, vec!["desktop", "list-apps"], json!({ "op": "listApps" })),
            (
                "desktop",
                MemberRole::Worker,
                vec!["desktop", "list-windows", "--app", "Safari"],
                json!({ "op": "listWindows", "app": "Safari" }),
            ),
            (
                "desktop",
                MemberRole::Worker,
                vec!["desktop", "inspect-window", "win-1", "--max-depth", "4", "--max-nodes", "50"],
                json!({ "op": "inspectWindow", "windowHandle": "win-1", "maxDepth": 4, "maxNodes": 50 }),
            ),
            (
                "desktop",
                MemberRole::Worker,
                vec!["desktop", "inspect", "win-1", "--max-depth", "4", "--max-nodes", "50"],
                json!({ "op": "inspectWindow", "windowHandle": "win-1", "maxDepth": 4, "maxNodes": 50 }),
            ),
            (
                "desktop",
                MemberRole::Chief,
                vec!["desktop", "invoke-control", "el-2"],
                json!({ "op": "invokeControl", "elementHandle": "el-2" }),
            ),
            (
                "desktop",
                MemberRole::Lead,
                vec!["desktop", "invoke", "el-2"],
                json!({ "op": "invokeControl", "elementHandle": "el-2" }),
            ),
            (
                "desktop",
                MemberRole::Worker,
                vec!["desktop", "set-text", "el-3", "hello", "--mode", "insert"],
                json!({ "op": "setText", "elementHandle": "el-3", "text": "hello", "mode": "insert" }),
            ),
            (
                "desktop",
                MemberRole::Tester,
                vec!["desktop", "scroll", "el-4", "down", "--amount", "3"],
                json!({ "op": "scroll", "elementHandle": "el-4", "direction": "down", "amount": 3 }),
            ),
            (
                "desktop",
                MemberRole::Worker,
                vec!["desktop", "inspect", "win-1", "--surface", "menu", "--root", "el-5"],
                json!({ "op": "inspectWindow", "windowHandle": "win-1", "surface": "menu", "rootHandle": "el-5" }),
            ),
            (
                "desktop",
                MemberRole::Worker,
                vec!["desktop", "find", "win-1", "--role", "button", "--name", "Usage", "--exact", "--limit", "3"],
                json!({
                    "op": "find", "windowHandle": "win-1", "role": "button", "name": "Usage",
                    "exact": true, "limit": 3
                }),
            ),
            (
                "desktop",
                MemberRole::Worker,
                vec!["desktop", "focus-control", "el-6"],
                json!({ "op": "focusControl", "elementHandle": "el-6" }),
            ),
            (
                "desktop",
                MemberRole::Worker,
                vec!["desktop", "focus-window", "win-1"],
                json!({ "op": "focusWindow", "windowHandle": "win-1" }),
            ),
            (
                "desktop",
                MemberRole::Worker,
                vec!["desktop", "press-key", "win-1", "tab"],
                json!({ "op": "pressKey", "windowHandle": "win-1", "key": "tab" }),
            ),
            (
                "desktop",
                MemberRole::Worker,
                vec!["desktop", "hotkey", "win-1", "shift+tab"],
                json!({ "op": "hotkey", "windowHandle": "win-1", "modifiers": ["shift"], "key": "tab" }),
            ),
            (
                "desktop",
                MemberRole::Worker,
                vec!["--json", "desktop", "screenshot", "win-1"],
                json!({ "op": "screenshot", "windowHandle": "win-1" }),
            ),
            (
                "desktop",
                MemberRole::Worker,
                vec!["desktop", "pointer", "win-1", "f-1", "drag", "1", "2", "--to-x", "3", "--to-y", "4"],
                json!({
                    "op": "pointer", "windowHandle": "win-1", "frameHandle": "f-1", "gesture": "drag",
                    "x": 1, "y": 2, "toX": 3, "toY": 4
                }),
            ),
            ("desktop", MemberRole::Worker, vec!["desktop", "status"], json!({ "op": "status" })),
            ("desktop", MemberRole::Worker, vec!["desktop", "done"], json!({ "op": "done" })),
        ];

        // Every operation declared in OPERATIONS must be covered in the parity matrix above.
        for op in OPERATIONS {
            assert!(
                cases.iter().any(|(name, _, _, _)| *name == op.mcp_name),
                "catalog operation {} missing from CLI/MCP parity test",
                op.mcp_name
            );
        }
        // So is every desktop operation, and `status` and `done` (`T-1929` §4.2).
        for op in cf_proto::DesktopOpKind::ALL.iter().map(|kind| kind.word()).chain(["status", "done"]) {
            assert!(
                cases.iter().any(|(name, _, _, args)| *name == "desktop" && args["op"] == op),
                "desktop {op} missing from CLI/MCP parity test"
            );
        }

        for (mcp_name, role, cli_words, mcp_args) in cases {
            let cli_args: Vec<String> = cli_words.iter().map(|s| (*s).to_owned()).collect();
            let cli_inv =
                crate::args::parse(&cli_args, cwd).unwrap_or_else(|e| panic!("CLI parse failed for {mcp_name}: {e}"));
            let cli_call = match cli_inv.command {
                crate::args::Command::Call(call) => call,
                crate::args::Command::Board { watch: false, tasks } => BoardCall::Show { tasks },
                other => panic!("unexpected command for {mcp_name}: {other:?}"),
            };
            let mcp_call =
                call_for_capabilities(role, mcp_name == "browser", mcp_name == "desktop", mcp_name, &mcp_args)
                    .unwrap_or_else(|e| panic!("MCP call_for failed for {mcp_name}: {e:?}"));
            assert_eq!(cli_call, mcp_call, "CLI vs MCP mismatch for {mcp_name}");
        }

        // `messages_log` filters paginate identically on CLI and MCP.
        let cli_args: Vec<String> = ["messages", "--all", "--task", "T-3", "--before", "m-9", "--limit", "25"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let cli_inv = crate::args::parse(&cli_args, cwd).unwrap();
        let crate::args::Command::Call(cli_call) = cli_inv.command else { panic!("{:?}", cli_inv.command) };
        let mcp_call = call_for(
            MemberRole::Counsel,
            "messages_log",
            &json!({ "task_id": "T-3", "before_id": "m-9", "limit": 25 }),
        )
        .unwrap();
        assert_eq!(cli_call, mcp_call);
        assert_eq!(
            cli_call,
            BoardCall::LogPage {
                task_id: Some("T-3".to_owned()),
                before_id: Some("m-9".to_owned()),
                limit: Some(25),
                find: None,
                compact: false,
                message_id: None,
            }
        );
        // `messages_log` with `find` matches identically on CLI and MCP.
        let cli_args: Vec<String> =
            ["messages", "--all", "--find", "Hello World", "--limit", "5"].iter().map(|s| s.to_string()).collect();
        let cli_inv = crate::args::parse(&cli_args, cwd).unwrap();
        let crate::args::Command::Call(cli_call) = cli_inv.command else { panic!("{:?}", cli_inv.command) };
        let mcp_call =
            call_for(MemberRole::Counsel, "messages_log", &json!({ "find": "Hello World", "limit": 5 })).unwrap();
        assert_eq!(cli_call, mcp_call);
        assert_eq!(
            cli_call,
            BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: Some(5),
                find: Some("Hello World".to_owned()),
                compact: false,
                message_id: None,
            }
        );
        // `limit: 0` is refused on MCP with INVALID_ARGUMENT.
        let err = call_for(MemberRole::Counsel, "messages_log", &json!({ "limit": 0 })).unwrap_err();
        assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{err:?}");
        // `screen_read` is gone for every role.
        let err = call_for(MemberRole::Counsel, "screen_read", &json!({ "member": "chief" })).unwrap_err();
        assert_eq!(err.code, CatalogError::UNKNOWN_TOOL, "{err:?}");
        // Counsel `task_show` requires `task_id` like the Chief does.
        let err = call_for(MemberRole::Counsel, "task_show", &json!({})).unwrap_err();
        assert_eq!(err.code, CatalogError::MISSING_ARGUMENT, "{err:?}");
        assert_eq!(
            call_for(MemberRole::Counsel, "task_show", &json!({ "task_id": "T-1" })).unwrap(),
            BoardCall::TaskShow { task_id: Some("T-1".to_owned()) }
        );
    }

    /// `BCC-03`: an edit of nothing is kept back on both channels, before the host is asked; a
    /// need that is no task ID is refused on MCP as `--needs` refuses an empty one.
    #[test]
    fn task_edit_of_nothing_is_refused_on_cli_and_mcp() {
        let cwd = Path::new("/work/demo");
        let cli = |words: &[&str]| crate::args::parse(&words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>(), cwd);
        let err = cli(&["task", "edit", "T-2"]).unwrap_err();
        assert!(err.starts_with("say what to edit: --brief"), "{err}");
        assert!(cli(&["task", "edit", "T-2", "--needs", "T-3,"]).is_err());
        let err = call_for(MemberRole::Chief, "task_edit", &json!({ "task_id": "T-2" })).unwrap_err();
        assert_eq!(err.code, CatalogError::MISSING_ARGUMENT, "{err:?}");
        assert!(err.message.contains("brief, needs, checks"), "{err:?}");
        let err = call_for(MemberRole::Chief, "task_edit", &json!({ "task_id": "T-2", "needs": [""] })).unwrap_err();
        assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{err:?}");
        // The person's `--brief -` and `--file` are read as `task new`'s are.
        let piped = cli(&["task", "edit", "T-2", "--brief", "-"]).unwrap();
        assert_eq!(piped.text_source, Some(crate::args::TextSource::Stdin));
        let filed = cli(&["task", "edit", "T-2", "--file", "brief.md", "--needs", "none"]).unwrap();
        assert_eq!(filed.text_source, Some(crate::args::TextSource::File("brief.md".into())));
        assert_eq!(
            filed.command,
            crate::args::Command::Call(BoardCall::TaskEdit {
                task_id: "T-2".to_owned(),
                brief: Some(String::new()),
                needs: Some(Vec::new()),
                checks: None,
            })
        );
        // Neither channel offers it to a role that does not coordinate.
        for role in std::iter::once(MemberRole::Counsel).chain(MemberRole::TAKING.iter().copied()) {
            assert!(!tool_names_for(role).contains(&"task_edit"), "{role:?}");
        }
    }

    /// `BCC-02`: `task_cancel`'s help tells the two kinds of dependent apart, alike on the command
    /// line and on MCP: a feature's unfinished tasks are cancelled with it; any other dependent
    /// stays blocked, reassigning it does not release it, and editing its needs or cancelling it does.
    #[test]
    fn task_cancel_help_tells_a_features_tasks_from_unrelated_dependents_on_both_channels() {
        let usage = crate::args::USAGE.split_whitespace().collect::<Vec<_>>().join(" ");
        let cli = usage.split("cf4 task cancel").nth(1).unwrap().split("cf4 spec create").next().unwrap();
        for role in [MemberRole::Chief, MemberRole::Lead] {
            let tools = tools_for(role);
            let cancel = tools.as_array().unwrap().iter().find(|t| t["name"] == "task_cancel").unwrap();
            let mcp = cancel["description"].as_str().unwrap();
            for (channel, text, edit) in [("cli", cli, "cf4 task edit"), ("mcp", mcp, "`task_edit`")] {
                for says in [
                    "A feature's unfinished tasks are cancelled with it.",
                    "stays blocked, and reassigning that task does not release it, until its needs are edited",
                    "or it is cancelled",
                    edit,
                ] {
                    assert!(text.contains(says), "{role:?} {channel} lacks {says:?}: {text}");
                }
                assert!(!text.contains("until cancelled or reassigned"), "{channel}: {text}");
            }
        }
    }

    #[test]
    fn every_role_has_accurate_descriptions_without_stale_wording() {
        let all_roles = [MemberRole::Chief, MemberRole::Lead, MemberRole::Counsel]
            .into_iter()
            .chain(MemberRole::TAKING.iter().copied());
        for role in all_roles {
            let tools = tools_for(role);
            let list = tools.as_array().unwrap();
            assert!(list.iter().any(|t| t["name"] == "task_show"), "{role:?} missing task_show");
            assert!(list.iter().any(|t| t["name"] == "role_read"), "{role:?} missing role_read");
            if role.coordinates() {
                assert!(list.iter().any(|t| t["name"] == "history"), "{role:?} missing history");
                assert!(list.iter().any(|t| t["name"] == "task_cancel"), "{role:?} missing task_cancel");
                // Only a lead names the feature a task is for.
                let task_new = list.iter().find(|t| t["name"] == "task_new").unwrap();
                let for_feature = &task_new["inputSchema"]["properties"]["for_feature"];
                assert_eq!(!for_feature.is_null(), role == MemberRole::Lead, "{role:?}: {task_new}");
            }
            assert!(!list.iter().any(|t| t["name"] == "screen_read"), "{role:?} must not expose screen_read");
            if role.is_counsel() {
                assert_eq!(
                    tool_names_for(role),
                    vec![
                        "inbox_read",
                        "role_read",
                        "board_show",
                        "history",
                        "messages_log",
                        "task_show",
                        "say",
                        "message_revise",
                        "memory_search",
                        "spec_list",
                        "spec_get",
                    ]
                );
            } else {
                assert!(!list.iter().any(|t| t["name"] == "messages_log"), "{role:?} must not expose messages_log");
                assert!(!list.iter().any(|t| t["name"] == "message_revise"), "{role:?} must not expose message_revise");
                assert!(list.iter().any(|t| t["name"] == "memory_search"), "{role:?} must expose memory_search");
                assert!(list.iter().any(|t| t["name"] == "memory_save"), "{role:?} must expose memory_save");
                assert!(list.iter().any(|t| t["name"] == "memory_withdraw"), "{role:?} must expose memory_withdraw");
            }
            for browser_use in [false, true] {
                for tool in tools_for_with(role, browser_use).as_array().unwrap() {
                    let desc = tool["description"].as_str().unwrap();
                    assert!(
                        !desc.contains("its copy"),
                        "{role:?} {} still mentions stale git copy: {desc}",
                        tool["name"]
                    );
                    assert!(!desc.contains("in one line"), "{role:?} {} still enforces one line: {desc}", tool["name"]);
                    // MCP agents get tools, not the CLI: no tool says what `cf4 …` does (`T-118` #7).
                    let whole = tool.to_string();
                    assert!(
                        !whole.contains("cf4 ") && !whole.contains("It does what"),
                        "{role:?} {}: {whole}",
                        tool["name"]
                    );
                    assert!(!whole.contains("the person"), "{role:?} {} says 'the person': {whole}", tool["name"]);
                }
            }
            // A lead cannot write to the user: its `say` never offers "person" (`T-118` #6).
            let say_desc = list.iter().find(|t| t["name"] == "say").unwrap()["description"].as_str().unwrap();
            if role == MemberRole::Lead {
                let say = list.iter().find(|t| t["name"] == "say").unwrap().to_string();
                assert!(!say.contains("person"), "lead say offers person: {say}");
            }
            // Chief and Counsel `say` explicitly link `person` to the user's Inbox (`m-4331`).
            assert_eq!(
                say_desc.contains(cf_engine::text::SAY_PERSON_INBOX),
                matches!(role, MemberRole::Chief | MemberRole::Counsel),
                "{role:?} say desc: {say_desc}"
            );
            if !role.is_counsel() {
                let ask = list.iter().find(|t| t["name"] == "ask").unwrap()["description"].as_str().unwrap();
                if role.takes_tasks() {
                    assert!(ask.contains("whoever gave you your task"), "{role:?} ask desc: {ask}");
                }
            }
        }
    }

    /// Every member reads specs on demand; only the Chief and leads keep them (`[NS-02]`).
    #[test]
    fn every_member_reads_specs_and_only_coordinators_keep_them() {
        const KEEP: [&str; 11] = [
            "spec_create",
            "spec_update",
            "spec_pause",
            "spec_resume",
            "spec_status",
            "spec_accept",
            "spec_link_task",
            "spec_unlink_task",
            "spec_link_memory",
            "spec_unlink_memory",
            "spec_export",
        ];
        let roles = [MemberRole::Chief, MemberRole::Lead, MemberRole::Counsel].into_iter().chain(MemberRole::TAKING);
        for role in roles {
            let specs: Vec<&str> = tool_names_for(role).into_iter().filter(|name| name.starts_with("spec_")).collect();
            if role.coordinates() {
                assert_eq!(specs, [&["spec_list", "spec_get"][..], &KEEP].concat(), "{role:?}");
            } else {
                assert_eq!(specs, ["spec_list", "spec_get"], "{role:?}");
                for name in KEEP {
                    let refused = call_for(role, name, &json!({ "slug": "native-specs" })).unwrap_err();
                    assert_eq!(refused.code, CatalogError::UNKNOWN_TOOL, "{role:?} {name}");
                }
            }
            // Each schema is the tool's own, and says nothing of the command line.
            for tool in tools_for(role)
                .as_array()
                .unwrap()
                .iter()
                .filter(|tool| tool["name"].as_str().unwrap().starts_with("spec_"))
            {
                assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
                assert!(!tool.to_string().contains("--"), "{tool}");
            }
        }
    }

    /// A `spec_*` argument of the wrong type or value is refused, naming the field and never what
    /// was in it; nothing is sent.
    #[test]
    fn spec_tool_arguments_are_strict_and_never_echoed() {
        const CANARY: &str = "VALUE_CANARY";
        let refused = |name: &str, args: Value| {
            let err = call_for(MemberRole::Chief, name, &args).unwrap_err();
            assert!(!err.message.contains(CANARY) && !err.message.contains("PRIVATE"), "{name}: {err:?}");
            err
        };
        for (name, args) in [
            ("spec_list", json!({ "status": CANARY })),
            ("spec_list", json!({ "status": [CANARY] })),
            ("spec_get", json!({ "slug": "../VALUE_CANARY" })),
            ("spec_get", json!({ "slug": { "PRIVATE": CANARY } })),
            ("spec_create", json!({ "slug": "ok", "title": "   " })),
            ("spec_create", json!({ "slug": "ok", "title": "T", "priority": CANARY })),
            ("spec_create", json!({ "slug": "ok", "title": "T", "criteria": CANARY })),
            ("spec_create", json!({ "slug": "ok", "title": "T", "criteria": [{ "text": CANARY }] })),
            ("spec_create", json!({ "slug": "ok", "title": "T", "criteria": [" "] })),
            ("spec_create", json!({ "slug": "ok", "title": "T", "milestones": [{ "id": CANARY }] })),
            (
                "spec_create",
                json!({ "slug": "ok", "title": "T", "milestones": [{ "id": "m", "title": "t", "PRIVATE": CANARY }] }),
            ),
            ("spec_create", json!({ "slug": "ok", "title": "T", "body_md": [CANARY] })),
            ("spec_update", json!({ "slug": "ok", "criteria": [{ "seq": 0, "text": CANARY }] })),
            ("spec_update", json!({ "slug": "ok", "criteria": [{ "seq": "1", "text": CANARY }] })),
            (
                "spec_update",
                json!({ "slug": "ok", "criteria": [{ "seq": 1, "text": "a" }, { "seq": 1, "text": CANARY }] }),
            ),
            ("spec_update", json!({ "slug": "ok", "criteria": [CANARY] })),
            ("spec_update", json!({ "slug": "ok", "recheck_seqs": [0] })),
            ("spec_update", json!({ "slug": "ok", "recheck_seqs": [CANARY] })),
            ("spec_status", json!({ "slug": "ok", "status": CANARY })),
            ("spec_accept", json!({ "slug": "ok", "seq": -1 })),
            ("spec_accept", json!({ "slug": "ok", "seq": CANARY })),
            ("spec_accept", json!({ "slug": "ok", "seq": 1, "accepted": CANARY })),
            ("spec_link_task", json!({ "slug": "ok", "task_id": CANARY })),
            ("spec_unlink_task", json!({ "slug": "ok", "task_id": "M-1" })),
            ("spec_link_memory", json!({ "slug": "ok", "handle": CANARY })),
            ("spec_unlink_memory", json!({ "slug": "ok", "handle": "T-1" })),
            ("spec_export", json!({ "slug": "VALUE CANARY" })),
        ] {
            assert_eq!(refused(name, args.clone()).code, CatalogError::INVALID_ARGUMENT, "{name} {args}");
        }
        for (name, args) in [
            ("spec_get", json!({})),
            ("spec_create", json!({ "slug": "ok" })),
            ("spec_status", json!({ "slug": "ok" })),
            ("spec_accept", json!({ "slug": "ok" })),
            ("spec_link_task", json!({ "slug": "ok" })),
            ("spec_link_memory", json!({ "slug": "ok" })),
            ("spec_update", json!({ "slug": "ok" })),
        ] {
            assert_eq!(refused(name, args.clone()).code, CatalogError::MISSING_ARGUMENT, "{name} {args}");
        }
        // `accepted` defaults to true; an empty list is given as it is (it empties the spec's list).
        assert_eq!(
            call_for(MemberRole::Lead, "spec_accept", &json!({ "slug": "ok", "seq": 3 })).unwrap(),
            BoardCall::NativeSpecCriterionAccept { slug: "ok".to_owned(), seq: 3, accepted: true }
        );
        assert!(matches!(
            call_for(MemberRole::Chief, "spec_update", &json!({ "slug": "ok", "milestones": [] })).unwrap(),
            BoardCall::NativeSpecUpdate { milestones: Some(list), criteria: None, .. } if list.is_empty()
        ));
    }

    /// `[T-1568 #8]`: a `spec_*` tool takes no field its schema does not list, and a field given
    /// as `null` is refused rather than taken for one left out. Neither is ever said back.
    #[test]
    fn spec_tools_take_only_their_own_fields_and_never_null() {
        let slugged = |extra: Value| {
            let mut args = json!({ "slug": "ok" });
            args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            args
        };
        let mut cases = vec![
            ("spec_accept", json!({ "slug": "x", "seq": 1, "undo": true }), "takes no field but accepted, seq, slug"),
            (
                "spec_accept",
                json!({ "slug": "x", "seq": 1, "accepted": null }),
                "accepted: must be a boolean, not null",
            ),
            ("spec_export", json!({ "slgu": "x" }), "spec_export takes no field but slug"),
            ("spec_export", json!({ "slug": null }), "slug: must be a string, not null (leave it out for none)"),
            ("spec_export", json!({ "slug": 123 }), "slug: must be a string, not number"),
            ("spec_list", json!({ "status": null }), "status: must be a string, not null"),
            ("spec_list", json!(["active"]), "arguments must be an object, not array"),
            ("spec_get", json!({ "slug": null }), "slug: must be a string, not null"),
            ("spec_create", slugged(json!({ "title": "T", "priority": null })), "must be a string, not null"),
            ("spec_create", slugged(json!({ "title": "T", "criteria": null })), "must be an array, not null"),
            ("spec_create", slugged(json!({ "title": "T", "milestones": [{ "id": "m", "title": null }] })), "null"),
            ("spec_update", slugged(json!({ "body_md": null })), "body_md: must be a string, not null"),
            ("spec_update", slugged(json!({ "criteria": [{ "seq": null, "text": "a" }] })), "positive integer"),
            ("spec_update", slugged(json!({ "criteria": [{ "text": "a", "PRIVATE_KEY": 1 }] })), "other than seq"),
            ("spec_update", slugged(json!({ "recheck_seqs": null })), "must be an array, not null"),
        ];
        // Every tool refuses a field it does not list.
        for name in OPERATIONS.iter().map(|op| op.mcp_name).filter(|name| name.starts_with("spec_")) {
            cases.push((name, json!({ "PRIVATE_KEY": "VALUE_CANARY" }), "takes no field but"));
        }
        for (name, args, says) in cases {
            let err = call_for(MemberRole::Chief, name, &args).unwrap_err();
            assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{name} {args}: {err:?}");
            assert!(err.message.contains(says) && err.message.ends_with("Nothing was done."), "{name} {args}: {err:?}");
            assert!(!err.message.contains("PRIVATE_KEY") && !err.message.contains("CANARY"), "{err:?}");
        }
        // Each schema says so; a call with no arguments at all is one with no fields.
        for name in OPERATIONS.iter().map(|op| op.mcp_name).filter(|name| name.starts_with("spec_")) {
            assert_eq!(tool_schema(MemberRole::Chief, name)["inputSchema"]["additionalProperties"], false, "{name}");
        }
        assert_eq!(
            call_for(MemberRole::Chief, "spec_export", &Value::Null).unwrap(),
            BoardCall::NativeSpecExport { slug: None }
        );
        assert_eq!(
            call_for(MemberRole::Chief, "spec_list", &json!({})).unwrap(),
            BoardCall::NativeSpecList { status: None }
        );
    }

    /// `task_new`'s schema says which of its fields go together (`T-415`), so that an MCP caller
    /// learns it before a refusal; and `for_feature` is named only where the schema has it.
    #[test]
    fn task_new_schema_says_what_cannot_be_combined() {
        for role in [MemberRole::Chief, MemberRole::Lead] {
            let schema = tool_schema(role, "task_new");
            let props = &schema["inputSchema"]["properties"];
            let said = |field: &str| props[field]["description"].as_str().unwrap().to_owned();
            // Only the person gives a task to a member by name (`TEAM-4`): no agent is offered `to`.
            assert!(props.get("to").is_none(), "{role:?}: {schema}");
            assert!(said("tier").contains("Cannot be combined with `after`."), "{}", said("tier"));
            let after = said("after");
            assert!(after.contains("Cannot be combined with `tier`"), "{after}");
            assert!(after.contains("bound to that member, never another"), "{after}");
            assert!(after.contains("optional `role` and `needs`"), "{after}");
            let has_feature = props.get("for_feature").is_some();
            assert_eq!(has_feature, role == MemberRole::Lead);
            assert_eq!(after.contains("for_feature"), has_feature, "{role:?}: {after}");
            // No CLI flag reaches the MCP schema.
            assert!(!schema.to_string().contains("--"), "{schema}");
        }
    }

    #[test]
    fn text_commands_match_catalog_operations_for_every_role() {
        let all_roles = [MemberRole::Chief, MemberRole::Lead, MemberRole::Counsel]
            .into_iter()
            .chain(MemberRole::TAKING.iter().copied());
        for role in all_roles {
            for has_leads in [false, true] {
                for browser_use in [false, true] {
                    let expected: Vec<&str> = operations_for_with(role, browser_use)
                        .into_iter()
                        .map(|op| op.mcp_name)
                        .filter(|name| *name != "task_check" || has_leads)
                        .collect();
                    let commands = cf_engine::text::commands_for(role, has_leads, browser_use);
                    let actual: Vec<&str> = commands.iter().map(|c| c.op).collect();
                    assert_eq!(
                        actual, expected,
                        "prompt/catalog drift for {role:?} (has_leads={has_leads}, browser_use={browser_use})"
                    );
                    assert_eq!(
                        actual.contains(&"browser"),
                        browser_use && !role.is_counsel(),
                        "browser tool must match (!counsel && browser_use) for {role:?}"
                    );
                    // Each command's CLI form is `cf4 <cli_verb>` of its catalog operation (`T-118` #14c).
                    for cmd in &commands {
                        let op = OPERATIONS.iter().find(|op| op.mcp_name == cmd.op).unwrap();
                        let verb = format!("cf4 {}", op.cli_verb.join(" "));
                        assert!(
                            cmd.cli == verb || cmd.cli.starts_with(&format!("{verb} ")),
                            "{role:?} {}: CLI form {:?} does not start with {verb:?}",
                            cmd.op,
                            cmd.cli
                        );
                    }
                }
            }
        }
    }

    /// `BC-01`: each code the host may give a board call is served by its own code, matched
    /// exactly; only the board's genuine refusals keep the host's words, and only theirs go on
    /// as `hostCode`. Every other code is said in fixed words, and an unknown one is
    /// `BOARD_FAILED`.
    #[test]
    fn every_host_code_is_served_by_its_own_code_and_only_refusals_keep_their_words() {
        use cf_engine::BoardError;
        use cf_proto::HostErrorCode;

        // The board's refusals, as the engine names them.
        let refusals = [
            BoardError::NotAllowed(String::new()).code(),
            BoardError::NotFound(String::new()).code(),
            BoardError::Refused(String::new()).code(),
            BoardError::UnreadBeforeFinish(String::new()).code(),
            BoardError::SlotTaken(String::new()).code(),
        ];
        for wire in refusals {
            let reason = host_reason(wire).unwrap_or_else(|| panic!("{wire}"));
            assert_eq!((reason.code, reason.says), (CatalogError::BOARD_REFUSED, None), "{wire}");
        }
        // The route codes, as the board-connection plan spells them, and the store's and host's.
        let store = BoardError::Ledger(cf_ledger::LedgerError::Unknown(String::new())).code();
        let fixed = [
            (HostErrorCode::MemberContextMissing.as_str(), CatalogError::MEMBER_CONTEXT_MISSING),
            (HostErrorCode::GrantInvalid.as_str(), CatalogError::GRANT_INVALID),
            (HostErrorCode::ScopeMismatch.as_str(), CatalogError::SCOPE_MISMATCH),
            (HostErrorCode::PaneGone.as_str(), CatalogError::PANE_GONE),
            (HostErrorCode::PeerUnverified.as_str(), CatalogError::PEER_UNVERIFIED),
            (HostErrorCode::ConnectionReplaced.as_str(), CatalogError::CONNECTION_REPLACED),
            (HostErrorCode::LinkNotReady.as_str(), CatalogError::LINK_NOT_READY),
            (store, CatalogError::BOARD_FAILED),
            (HostErrorCode::BoardFailed.as_str(), CatalogError::BOARD_FAILED),
            (HostErrorCode::NoBoard.as_str(), CatalogError::NO_BOARD),
            (HostErrorCode::HandshakeRequired.as_str(), CatalogError::HOST_PROTOCOL),
            (HostErrorCode::ProtocolMismatch.as_str(), CatalogError::HOST_PROTOCOL),
            (HostErrorCode::InvalidFrame.as_str(), CatalogError::HOST_PROTOCOL),
            (HostErrorCode::FrameTooLarge.as_str(), CatalogError::HOST_PROTOCOL),
            ("proxy-disconnected", CatalogError::HOST_CLOSED),
        ];
        // Each is said of this attempt alone: not taken, or not known to have been, with the board
        // to be looked at first. None names a remedy that may not be the one.
        let unknown = ["store-failed", "board-failed", "proxy-disconnected"];
        for (wire, code) in fixed {
            let reason = host_reason(wire).unwrap_or_else(|| panic!("{wire}"));
            assert_eq!(reason.code, code, "{wire}");
            let says = reason.says.unwrap_or_else(|| panic!("{wire} keeps the host's words"));
            if unknown.contains(&wire) {
                assert!(says.contains("this attempt was done is not known: look at the board"), "{wire}: {says}");
            } else {
                assert!(says.contains("did not take this attempt"), "{wire}: {says}");
            }
            for remedy in ["Nothing was done", "started again", "restart", "call again", "calling again", "made again"]
            {
                assert!(!says.contains(remedy), "{wire}: {says}");
            }
            assert!(says.starts_with(|c: char| c.is_lowercase()) && says.ends_with('.'), "{wire}: {says}");
        }
        assert!(UNKNOWN_HOST_CODE.says.unwrap().contains("not known: look at the board"));
        // Exactly these, each once.
        assert_eq!(HOST_REASONS.len(), refusals.len() - 1 + fixed.len());
        for (at, reason) in HOST_REASONS.iter().enumerate() {
            assert!(HOST_REASONS[at + 1..].iter().all(|other| other.wire != reason.wire), "{}", reason.wire);
        }
        // Unknown, empty or malformed: not passed on; said as the board having failed.
        let long = "refused".repeat(4096);
        for wire in ["", " ", "REFUSED", " refused", "refused\n", "grant_invalid", "GRANT_INVALID", "teapot", &long] {
            assert_eq!(host_reason(wire), None, "{wire:?}");
        }
        assert_eq!(UNKNOWN_HOST_CODE.code, CatalogError::BOARD_FAILED);
        assert!(UNKNOWN_HOST_CODE.says.is_some());
    }

    /// `TO-03`: MCP tool schemas for `task_finish`, `task_accept`, and `task_check` expose the
    /// structured `outcome` enum and reject invalid values with `INVALID_ARGUMENT`.
    #[test]
    fn mcp_outcome_schema_and_validation_match_cli() {
        let expected_enum = json!(["success", "partial", "blocked"]);
        for (role, tool) in [
            (MemberRole::Worker, "task_finish"),
            (MemberRole::Lead, "task_finish"),
            (MemberRole::Chief, "task_accept"),
            (MemberRole::Lead, "task_accept"),
            (MemberRole::Chief, "task_check"),
        ] {
            let schema = tool_schema(role, tool);
            let outcome = &schema["inputSchema"]["properties"]["outcome"];
            assert_eq!(outcome["enum"], expected_enum, "{role:?} {tool}: {schema}");
        }
        for (role, tool, args) in [
            (MemberRole::Worker, "task_finish", json!({ "result": "x", "outcome": "failed" })),
            (MemberRole::Chief, "task_accept", json!({ "task_id": "T-1", "outcome": "nope" })),
            (MemberRole::Chief, "task_check", json!({ "task_id": "T-1", "what": "ok", "outcome": "bad" })),
        ] {
            let err = call_for(role, tool, &args).unwrap_err();
            assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{tool}: {err:?}");
            assert!(err.message.contains("success, partial or blocked"), "{tool}: {err:?}");
        }
    }

    /// `ITCS-02`: MCP schemas and argument validation for `board_show` (`tasks`), `messages_log`
    /// (`compact`, `message_id`), and `history` (`participant`, `dialogue`, Counsel `message_id`
    /// without `of`).
    #[test]
    fn mcp_inspection_tools_schemas_and_validation_match_cli() {
        // `board_show`: enum ["active", "waiting"] on every standing role, invalid value refused.
        for role in [MemberRole::Chief, MemberRole::Lead, MemberRole::Counsel] {
            let schema = tool_schema(role, "board_show");
            assert_eq!(schema["inputSchema"]["properties"]["tasks"]["enum"], json!(["active", "waiting"]), "{role:?}");
            assert_eq!(
                call_for(role, "board_show", &json!({ "tasks": "active" })).unwrap(),
                BoardCall::Show { tasks: Some(BoardTaskFilter::Active) }
            );
            assert_eq!(
                call_for(role, "board_show", &json!({ "tasks": "waiting" })).unwrap(),
                BoardCall::Show { tasks: Some(BoardTaskFilter::Waiting) }
            );
            for bad in [json!({ "tasks": "all" }), json!({ "tasks": "done" }), json!({ "tasks": 42 })] {
                let err = call_for(role, "board_show", &bad).unwrap_err();
                assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{role:?} {bad}: {err:?}");
            }
        }

        // `messages_log`: `compact` and `message_id` schema, valid calls, and invalid combinations.
        let log_schema = tool_schema(MemberRole::Counsel, "messages_log");
        assert_eq!(log_schema["inputSchema"]["properties"]["compact"]["type"], "boolean");
        assert_eq!(log_schema["inputSchema"]["properties"]["message_id"]["type"], "string");
        assert_eq!(
            call_for(MemberRole::Counsel, "messages_log", &json!({ "compact": true, "find": "alpha", "limit": 20 }))
                .unwrap(),
            BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: Some(20),
                find: Some("alpha".to_owned()),
                compact: true,
                message_id: None,
            }
        );
        assert_eq!(
            call_for(MemberRole::Counsel, "messages_log", &json!({ "message_id": "m-9" })).unwrap(),
            BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: None,
                find: None,
                compact: false,
                message_id: Some("m-9".to_owned()),
            }
        );
        for bad in [
            json!({ "compact": "yes" }),
            json!({ "message_id": 9 }),
            json!({ "message_id": "m-9", "compact": true }),
            json!({ "message_id": "m-9", "task_id": "T-1" }),
            json!({ "message_id": "m-9", "before_id": "m-10" }),
            json!({ "message_id": "m-9", "limit": 1 }),
            json!({ "message_id": "m-9", "find": "x" }),
        ] {
            let err = call_for(MemberRole::Counsel, "messages_log", &bad).unwrap_err();
            assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{bad}: {err:?}");
        }

        // `history`: `participant` and `dialogue` on BOTH Counsel and non-Counsel standing roles;
        // Counsel's `message_id` description says `of` is optional.
        for role in [MemberRole::Chief, MemberRole::Lead, MemberRole::Counsel] {
            let schema = tool_schema(role, "history");
            let props = &schema["inputSchema"]["properties"];
            assert_eq!(props["participant"]["type"], "string", "{role:?}");
            assert_eq!(props["dialogue"]["type"], "boolean", "{role:?}");
            if role.is_counsel() {
                let msg_desc = props["message_id"]["description"].as_str().unwrap();
                assert!(msg_desc.contains("Omit `of`"), "{msg_desc}");
            }
            for bad in [
                json!({ "dialogue": true, "tools": true }),
                json!({ "message_id": "m-1", "participant": "user" }),
                json!({ "message_id": "m-1", "dialogue": true }),
                json!({ "message_id": "m-1", "page": 1 }),
                json!({ "message_id": "m-1", "find": "hi" }),
                json!({ "message_id": "m-1", "tools": true }),
                json!({ "dialogue": "yes" }),
                json!({ "participant": 123 }),
                json!({ "of": 123 }),
            ] {
                let err = call_for(role, "history", &bad).unwrap_err();
                assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{role:?} {bad}: {err:?}");
            }
            // NB-1 (`T-1380`): non-Counsel `of` is passed through to `BoardCall::History` (never
            // silently dropped to `None`) so the host refuses identically to CLI/raw RPC.
            if !role.is_counsel() {
                assert_eq!(
                    call_for(role, "history", &json!({ "of": "chief" })).unwrap(),
                    BoardCall::History {
                        message_id: None,
                        of: Some("chief".to_owned()),
                        page: None,
                        find: None,
                        tools: false,
                        before: None,
                        limit: None,
                        participant: None,
                        dialogue: false,
                    },
                    "{role:?} must forward `of` instead of silently dropping it"
                );
            }
        }
    }

    /// `task_new` offers the roles a task may be given by, from the selectable ones alone: the
    /// Architect / Advisor once, as `architect`, and `lead` to the Chief. A call that names
    /// `advisor` all the same is refused with where its work went, and nothing is sent.
    #[test]
    fn task_new_offers_the_selectable_roles_and_refuses_advisor_with_where_it_went() {
        let offered = |role: MemberRole| -> Vec<String> {
            let tools = tools_for(role);
            let task_new = tools.as_array().unwrap().iter().find(|tool| tool["name"] == "task_new").unwrap().clone();
            let words = task_new["inputSchema"]["properties"]["role"]["enum"].as_array().unwrap().clone();
            let description = task_new["inputSchema"]["properties"]["role"]["description"].as_str().unwrap().to_owned();
            assert!(description.contains("architect is the Architect / Advisor"), "{description}");
            assert!(!description.contains("advisor researches"), "{description}");
            words.iter().map(|word| word.as_str().unwrap().to_owned()).collect()
        };
        let taking: Vec<String> = MemberRole::TAKING.iter().map(|role| role.word().to_owned()).collect();
        assert_eq!(taking, ["worker", "frontend", "architect", "reviewer", "tester", "designer"]);
        assert_eq!(offered(MemberRole::Chief), [vec!["lead".to_owned()], taking.clone()].concat());
        assert_eq!(offered(MemberRole::Lead), taking);

        let asked =
            |role: &str| call_for(MemberRole::Chief, "task_new", &json!({"title": "t", "brief": "b", "role": role}));
        let refused = asked("advisor").unwrap_err();
        assert_eq!(refused.code, CatalogError::INVALID_ARGUMENT);
        assert_eq!(
            refused.message,
            "the `advisor` role has been merged into `architect` (Architect / Advisor): use `architect` instead"
        );
        for not_a_task_role in ["chief", "counsel", "painter"] {
            let refused = asked(not_a_task_role).unwrap_err();
            assert_eq!(
                refused.message,
                format!("a task's role is lead, {}, not {not_a_task_role}", MemberRole::taking_words())
            );
        }
        assert!(matches!(asked("architect"), Ok(BoardCall::TaskNew { role: Some(MemberRole::Architect), .. })));
        // `@advisor` stays a name the person may give a task to; an agent names nobody (`TEAM-4`).
        let named = call_for(MemberRole::Lead, "task_new", &json!({"title": "t", "brief": "b", "to": "advisor"}));
        assert_eq!(named.unwrap_err().code, CatalogError::INVALID_ARGUMENT);
        assert!(matches!(
            crate::args::parse(
                &["task", "new", "t", "--to", "advisor"].map(str::to_owned),
                std::path::Path::new("/work/demo")
            )
            .unwrap()
            .command,
            crate::args::Command::Call(BoardCall::TaskNew { assignee: Some(ref to), role: None, .. }) if to == "advisor"
        ));
    }

    /// Blocker 5 & Polish 11 (`T-1500`): malformed MCP memory/summary payloads NEVER echo raw
    /// malformed values in error messages, and `memory_search` explicitly documents `--history` as
    /// superseded and cancelled memory entries alongside current memory (never raw board history).
    #[test]
    fn t1500_b5_p11_mcp_memory_validation_never_echoes_values_and_history_wording_is_explicit() {
        let sentinel = "SECRET_CANARY_DO_NOT_ECHO_999";
        let bad_calls = [
            (MemberRole::Chief, "memory_save", json!({ "kind": "finding", "topic": "risk", "summary": [sentinel] })),
            (
                MemberRole::Chief,
                "memory_save",
                json!({ "kind": "finding", "topic": "risk", "summary": { "leak": sentinel } }),
            ),
            (MemberRole::Chief, "memory_save", json!({ "kind": sentinel, "topic": "risk" })),
            (MemberRole::Chief, "memory_save", json!({ "kind": "finding", "topic": sentinel })),
            (MemberRole::Chief, "memory_save", json!({ "kind": "finding", "topic": "risk", "basis": sentinel })),
            (MemberRole::Chief, "memory_save", json!({ "kind": "finding", "topic": "risk", "limitation": sentinel })),
            (MemberRole::Chief, "memory_save", json!({ "kind": "attempt", "topic": "change", "attempt": sentinel })),
            (MemberRole::Chief, "memory_save", json!({ "kind": "verification", "topic": "test", "verdict": sentinel })),
            (MemberRole::Worker, "task_finish", json!({ "result": "done", "memory": sentinel })),
            (
                MemberRole::Worker,
                "task_finish",
                json!({ "result": "done", "memory": { "kind": "finding", "topic": "risk", "summary": [sentinel] } }),
            ),
            (
                MemberRole::Worker,
                "task_finish",
                json!({ "result": "done", "memory": { "kind": "finding", "topic": "risk", "SECRET_KEY_CANARY": sentinel } }),
            ),
            (MemberRole::Chief, "task_check", json!({ "task_id": "T-1", "what": "ok", "memory": [sentinel] })),
            (
                MemberRole::Chief,
                "task_check",
                json!({ "task_id": "T-1", "what": "ok", "memory": { "kind": "verification", "topic": "test", "verdict": sentinel } }),
            ),
            (
                MemberRole::Worker,
                "task_finish",
                json!({ "result": "done", "memory": { "kind": "finding", "topic": "risk", "supersedes": sentinel } }),
            ),
            (
                MemberRole::Worker,
                "task_finish",
                json!({ "result": "done", "memory": { "kind": "finding", "topic": "risk", "supersedes": [sentinel] } }),
            ),
            (
                MemberRole::Chief,
                "task_check",
                json!({ "task_id": "T-1", "what": "ok", "memory": { "kind": "verification", "topic": "test", "verdict": "pass", "supersedes": sentinel } }),
            ),
            (MemberRole::Chief, "memory_withdraw", json!(sentinel)),
            (MemberRole::Chief, "memory_withdraw", json!([sentinel])),
            (MemberRole::Chief, "memory_withdraw", json!({ "handle": sentinel })),
            (MemberRole::Chief, "memory_withdraw", json!({ "handle": [sentinel] })),
            (MemberRole::Chief, "memory_withdraw", json!({ "handle": "M-1", "SECRET_KEY_CANARY": sentinel })),
        ];
        for (role, tool, args) in bad_calls {
            let err = call_for(role, tool, &args).unwrap_err();
            assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{tool}: {err:?}");
            assert!(!err.message.contains(sentinel), "{tool} echoed malformed value: {}", err.message);
            assert!(!err.message.contains("SECRET_KEY_CANARY"), "{tool} echoed unknown key: {}", err.message);
        }
        // Missing or null `handle` on `memory_withdraw` is rejected cleanly with `MISSING_ARGUMENT`.
        for missing in [json!({}), json!({ "handle": null })] {
            let err = call_for(MemberRole::Chief, "memory_withdraw", &missing).unwrap_err();
            assert_eq!(err.code, CatalogError::MISSING_ARGUMENT, "{missing}: {err:?}");
        }
        // Counsel is refused `memory_withdraw` as `UNKNOWN_TOOL`.
        let counsel_err = call_for(MemberRole::Counsel, "memory_withdraw", &json!({ "handle": "M-1" })).unwrap_err();
        assert_eq!(counsel_err.code, CatalogError::UNKNOWN_TOOL, "{counsel_err:?}");

        // Verify `memory_search` MCP schema explicitly states `--history` semantics.
        let tools = tools_for(MemberRole::Chief);
        let mem_search = tools.as_array().unwrap().iter().find(|t| t["name"] == "memory_search").unwrap();
        let hist_desc = mem_search["inputSchema"]["properties"]["history"]["description"].as_str().unwrap();
        assert!(
            hist_desc.contains("superseded, withdrawn, and cancelled memory entries alongside current memory")
                && hist_desc.contains("never raw board history"),
            "unexpected history schema description: {hist_desc}"
        );
        // Verify `memory_withdraw` schema enforces `additionalProperties: false` and required `handle`.
        let mem_withdraw = tools.as_array().unwrap().iter().find(|t| t["name"] == "memory_withdraw").unwrap();
        assert_eq!(mem_withdraw["inputSchema"]["additionalProperties"], json!(false));
        assert_eq!(mem_withdraw["inputSchema"]["required"], json!(["handle"]));
    }

    /// Finding 3 (`T-1506`): ALL W2B MCP arguments (`memory_search.{history,limit}`,
    /// `task_new.{checks,blind}`, `task_edit.checks`, plus `memory_save`, `task_finish.memory`,
    /// `task_check.memory`) must use type-only no-echo validation so malformed raw JSON keys/values
    /// never leak into MCP error messages.
    #[test]
    fn t1506_b5_all_w2b_mcp_arguments_validate_without_echoing_canaries() {
        let canaries = ["PRIVATE_KEY_CANARY", "SECRET_KEY", "VALUE_CANARY"];
        let bad_calls = [
            (MemberRole::Chief, "memory_search", json!({ "history": { "PRIVATE_KEY_CANARY": "VALUE_CANARY" } })),
            (MemberRole::Chief, "memory_search", json!({ "limit": ["VALUE_CANARY"] })),
            (MemberRole::Chief, "memory_search", json!({ "limit": 0 })),
            (MemberRole::Chief, "memory_search", json!({ "limit": -7 })),
            (
                MemberRole::Chief,
                "task_new",
                json!({ "title": "t", "brief": "b", "checks": { "SECRET_KEY": "VALUE_CANARY" } }),
            ),
            (
                MemberRole::Chief,
                "task_new",
                json!({ "title": "t", "brief": "b", "checks": [{ "SECRET_KEY": "VALUE_CANARY" }] }),
            ),
            (MemberRole::Chief, "task_new", json!({ "title": "t", "brief": "b", "blind": "VALUE_CANARY" })),
            (MemberRole::Chief, "task_edit", json!({ "task_id": "T-1", "checks": { "SECRET_KEY": "VALUE_CANARY" } })),
            (
                MemberRole::Chief,
                "task_edit",
                json!({ "task_id": "T-1", "checks": [{ "PRIVATE_KEY_CANARY": "VALUE_CANARY" }] }),
            ),
            (MemberRole::Chief, "memory_search", json!({ "id": "VALUE_CANARY" })),
            (MemberRole::Chief, "memory_search", json!({ "task_id": "VALUE_CANARY" })),
            (
                MemberRole::Chief,
                "memory_save",
                json!({ "kind": "finding", "topic": "risk", "supersedes": "VALUE_CANARY" }),
            ),
            (
                MemberRole::Chief,
                "memory_save",
                json!({ "kind": "finding", "topic": "risk", "task_id": "VALUE_CANARY" }),
            ),
            (MemberRole::Chief, "task_new", json!({ "title": "t", "brief": "b", "checks": ["VALUE_CANARY"] })),
            (MemberRole::Chief, "task_edit", json!({ "task_id": "T-1", "checks": ["VALUE_CANARY"] })),
            (MemberRole::Chief, "memory_withdraw", json!({ "handle": "VALUE_CANARY" })),
            (MemberRole::Chief, "memory_withdraw", json!({ "handle": "M-1", "PRIVATE_KEY_CANARY": "VALUE_CANARY" })),
            (MemberRole::Chief, "memory_withdraw", json!(["VALUE_CANARY"])),
            (
                MemberRole::Worker,
                "task_finish",
                json!({ "result": "done", "memory": { "kind": "finding", "topic": "risk", "supersedes": "VALUE_CANARY" } }),
            ),
            (
                MemberRole::Chief,
                "task_check",
                json!({ "task_id": "T-1", "what": "ok", "memory": { "kind": "finding", "topic": "risk", "supersedes": { "SECRET_KEY": "VALUE_CANARY" } } }),
            ),
            (
                MemberRole::Worker,
                "task_finish",
                json!({ "result": "done", "memory": { "kind": "finding", "topic": "risk", "supersedes": null } }),
            ),
            (
                MemberRole::Chief,
                "task_check",
                json!({ "task_id": "T-1", "what": "ok", "memory": { "kind": "finding", "topic": "risk", "supersedes": null } }),
            ),
            (
                MemberRole::Worker,
                "task_finish",
                json!({ "result": "done", "supersedes": "M-1", "memory": { "kind": "finding", "topic": "risk" } }),
            ),
            (MemberRole::Worker, "task_finish", json!({ "result": "done", "supersedes": "VALUE_CANARY" })),
            (
                MemberRole::Chief,
                "task_check",
                json!({ "task_id": "T-1", "what": "ok", "supersedes": "M-1", "memory": { "kind": "finding", "topic": "risk" } }),
            ),
            (
                MemberRole::Chief,
                "task_check",
                json!({ "task_id": "T-1", "what": "ok", "supersedes": { "PRIVATE_KEY_CANARY": "VALUE_CANARY" } }),
            ),
        ];
        for (role, tool, args) in bad_calls {
            let err = call_for(role, tool, &args).unwrap_err();
            assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{tool}: {err:?}");
            for canary in canaries {
                assert!(!err.message.contains(canary), "{tool} echoed canary {canary:?}: {}", err.message);
            }
        }
    }

    #[test]
    fn browser_tool_is_strictly_one_tool_gated_on_browser_use_and_never_counsel() {
        let all_roles = [MemberRole::Chief, MemberRole::Lead, MemberRole::Counsel]
            .into_iter()
            .chain(MemberRole::TAKING.iter().copied());
        for role in all_roles {
            // Default (`browser_use = false`): NEVER present.
            assert!(!tool_names_for(role).contains(&"browser"), "{role:?} must hide browser by default");
            assert!(!tool_names_for_with(role, false).contains(&"browser"), "{role:?}");
            let err = call_for_with(role, false, "browser", &json!({ "action": "inspect" })).unwrap_err();
            assert_eq!(err.code, CatalogError::UNKNOWN_TOOL, "{role:?}: {err:?}");

            // Enabled (`browser_use = true`): strictly ONE `browser` tool for non-Counsel, ZERO for Counsel.
            let names = tool_names_for_with(role, true);
            let browser_tools: Vec<&str> = names
                .iter()
                .copied()
                .filter(|name| name.contains("browser") || name.contains("devtools") || name.contains("cdp"))
                .collect();
            if role.is_counsel() {
                assert!(browser_tools.is_empty(), "Counsel must never see browser tools: {browser_tools:?}");
                let err = call_for_with(role, true, "browser", &json!({ "action": "inspect" })).unwrap_err();
                assert_eq!(err.code, CatalogError::UNKNOWN_TOOL, "{err:?}");
            } else {
                assert_eq!(browser_tools, vec!["browser"], "{role:?} must see strictly one `browser` tool");
                assert!(call_for_with(role, true, "browser", &json!({ "action": "inspect" })).is_ok(), "{role:?}");
            }
        }
    }

    #[test]
    fn desktop_tool_is_strictly_one_tool_gated_on_computer_use_and_never_counsel() {
        let all_roles = [MemberRole::Chief, MemberRole::Lead, MemberRole::Counsel]
            .into_iter()
            .chain(MemberRole::TAKING.iter().copied());
        for role in all_roles {
            assert!(!tool_names_for(role).contains(&"desktop"), "{role:?} must hide desktop by default");
            assert!(!tool_names_for_capabilities(role, true, false).contains(&"desktop"), "{role:?}");
            let err = call_for_capabilities(role, false, false, "desktop", &json!({ "op": "status" })).unwrap_err();
            assert_eq!(err.code, CatalogError::UNKNOWN_TOOL, "{role:?}: {err:?}");

            let names = tool_names_for_capabilities(role, false, true);
            let desktop_tools: Vec<&str> = names.iter().copied().filter(|name| name.contains("desktop")).collect();
            if role.is_counsel() {
                assert!(desktop_tools.is_empty(), "Counsel must never see desktop tool: {desktop_tools:?}");
                let err = call_for_capabilities(role, false, true, "desktop", &json!({ "op": "status" })).unwrap_err();
                assert_eq!(err.code, CatalogError::UNKNOWN_TOOL, "{err:?}");
            } else {
                assert_eq!(desktop_tools, vec!["desktop"], "{role:?} must see strictly one `desktop` tool");
                assert!(
                    call_for_capabilities(role, false, true, "desktop", &json!({ "op": "status" })).is_ok(),
                    "{role:?}"
                );
            }
        }
    }

    #[test]
    fn m5019_architect_advisor_wording_is_synced_in_catalog_and_cli_help() {
        let snippets = [
            "research, option analysis, and advice are read-only by default",
            "when assigned architectural or system design work, may write design documents, schemas, contracts, and module skeletons where useful",
            "explicit task restrictions always win",
            "Worker/Frontend handle implementation",
        ];
        for role in [MemberRole::Chief, MemberRole::Lead] {
            let schema = tool_schema(role, "task_new");
            let desc = schema["inputSchema"]["properties"]["role"]["description"].as_str().unwrap();
            for snippet in snippets {
                assert!(desc.contains(snippet), "{role:?} task_new role desc missing {snippet:?}: {desc}");
            }
        }
        let usage = crate::args::USAGE.split_whitespace().collect::<Vec<_>>().join(" ");
        for snippet in snippets {
            assert!(usage.contains(snippet), "USAGE missing {snippet:?}: {usage}");
        }
    }
}
