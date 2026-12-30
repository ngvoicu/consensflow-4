//! The board's tools as `cf4 mcp` serves them: which a team member is offered, each one's schema,
//! and the [`BoardCall`] of its arguments. Who is offered what is the one table's to say, which the
//! briefs read too ([`cf_engine::text::OPERATIONS`], `ARCH-18`); a tool's schema and arguments are
//! the module's of what it is about.

use cf_engine::text::{commands_for_capabilities, BriefRole};
use cf_proto::{BoardCall, BoardTaskFilter, MemberRole};
use serde_json::{json, Value};

pub use crate::catalog_error::{host_reason, CatalogError, HostReason, HOST_REASONS, UNKNOWN_HOST_CODE};
use crate::specs_cmd::SpecBodyMode;
use crate::tool_args::LooseArgs;
use crate::{browser_cmd, consensus_cmd, desktop_cmd, memory_cmd, messages_cmd, routines_cmd, specs_cmd, tasks_cmd};
pub use cf_engine::text::OPERATIONS;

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
    commands_for_capabilities(role, browser_use, computer_use).into_iter().map(|command| command.op).collect()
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
    let seat = role.into();
    tool_names_for_capabilities(seat, browser_use, computer_use)
        .into_iter()
        .map(|name| tool_schema(seat.role(), name))
        .collect()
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
    match name {
        "inbox_read" => inbox_read_tool(),
        "role_read" => json!({
            "name": "role_read",
            "description": "Read your current role brief and team capabilities live from the board.",
            "inputSchema": { "type": "object", "properties": {} }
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
        "history" | "messages_log" | "answer" | "ask" | "say" | "message_revise" => {
            messages_cmd::tool_schema(role, name)
        }
        "browser" => browser_cmd::tool_schema(),
        "desktop" => desktop_cmd::tool_schema(),
        _ if name.starts_with("task_") => tasks_cmd::tool_schema(role, name),
        _ if name.starts_with("memory_") => memory_cmd::tool_schema(role, name),
        _ if name.starts_with("consensus_") => consensus_cmd::tool_schema(name),
        _ if name.starts_with("routine_") => routines_cmd::tool_schema(name),
        _ if name.starts_with("spec_") => specs_cmd::tool_schema(name),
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

/// Only `call` travels to the board. The client keeps the requested view for its reply.
pub struct ToolCall {
    pub call: BoardCall,
    pub spec_body: SpecBodyMode,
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
    if !tool_names_for_capabilities(seat, browser_use, computer_use).contains(&name) {
        return Err(match name {
            "browser" => CatalogError::new(
                CatalogError::UNKNOWN_TOOL,
                "the browser tool is not enabled for this session (ConsensFlow Browser Use is not active)",
            ),
            "desktop" => CatalogError::new(
                CatalogError::UNKNOWN_TOOL,
                "the desktop tool is not enabled for this session (ConsensFlow Computer Use is not active)",
            ),
            _ => CatalogError::unknown_tool(name),
        });
    }
    let args = LooseArgs { tool: name, given: arguments };
    let call = match name {
        "inbox_read" => BoardCall::Inbox,
        "role_read" => BoardCall::RoleBrief,
        "board_show" => {
            let filter_of = |word: String| {
                BoardTaskFilter::from_word(&word).ok_or_else(|| {
                    CatalogError::invalid(format!("board_show's tasks must be active or waiting, not {word}"))
                })
            };
            BoardCall::Show { tasks: args.may("tasks")?.map(filter_of).transpose()? }
        }
        "history" | "messages_log" | "answer" | "ask" | "say" | "message_revise" => messages_cmd::call_for(&args)?,
        "browser" => browser_cmd::call_for(arguments)?,
        "desktop" => desktop_cmd::call_for(arguments)?,
        _ if name.starts_with("task_") => tasks_cmd::call_for(role, &args)?,
        _ if name.starts_with("memory_") => memory_cmd::call_for(role, &args)?,
        _ if name.starts_with("consensus_") => consensus_cmd::call_for(name, arguments)?,
        _ if name.starts_with("routine_") => routines_cmd::call_for(name, arguments)?,
        _ if name.starts_with("spec_") => return specs_cmd::call_for(name, arguments),
        other => return Err(CatalogError::unknown_tool(other)),
    };
    Ok(ToolCall { call, spec_body: SpecBodyMode::Compact })
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
