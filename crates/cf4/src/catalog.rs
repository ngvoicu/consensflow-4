//! Single member-facing command catalog for CLI and MCP parity (`ARCH-18`).
//!
//! Every board operation available to a team member is declared once here with its MCP tool name,
//! CLI verb, role visibility, JSON schema, argument validation, and structured error code. Both
//! `cf4 mcp` and parity tests read from this single table so CLI and MCP can never drift apart.

use cf_proto::{BoardCall, MemberRole, Tier};
use serde_json::{json, Value};

/// Structured error returned when validating or dispatching a catalog operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogError {
    pub code: &'static str,
    pub message: String,
}

impl CatalogError {
    pub const UNKNOWN_TOOL: &'static str = "UNKNOWN_TOOL";
    pub const MISSING_ARGUMENT: &'static str = "MISSING_ARGUMENT";
    pub const INVALID_ARGUMENT: &'static str = "INVALID_ARGUMENT";
    pub const BOARD_REFUSED: &'static str = "BOARD_REFUSED";

    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    /// Formats the error as `[CODE] message` for tool output text.
    pub fn display_text(&self) -> String {
        format!("[{}] {}", self.code, self.message)
    }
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
    Operation { mcp_name: "task_show", cli_verb: &["task", "show"], visibility: Visibility::All },
    Operation { mcp_name: "task_finish", cli_verb: &["task", "finish"], visibility: Visibility::Holders },
    Operation { mcp_name: "task_accept", cli_verb: &["task", "accept"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "task_rework", cli_verb: &["task", "rework"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "task_check", cli_verb: &["task", "check"], visibility: Visibility::ChiefOnly },
    Operation { mcp_name: "task_cancel", cli_verb: &["task", "cancel"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "team_use_backup", cli_verb: &["team", "use-backup"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "answer", cli_verb: &["answer"], visibility: Visibility::Coordinators },
    Operation { mcp_name: "ask", cli_verb: &["ask"], visibility: Visibility::NotCounsel },
    Operation { mcp_name: "say", cli_verb: &["say"], visibility: Visibility::All },
    Operation { mcp_name: "message_revise", cli_verb: &["message", "revise"], visibility: Visibility::CounselOnly },
];

/// Returns every operation visible to `role`.
pub fn operations_for(role: MemberRole) -> Vec<Operation> {
    OPERATIONS.iter().copied().filter(|op| op.visibility.allows(role)).collect()
}

/// Returns the MCP tool names visible to `role`, in canonical order.
pub fn tool_names_for(role: MemberRole) -> Vec<&'static str> {
    operations_for(role).into_iter().map(|op| op.mcp_name).collect()
}

/// Returns the JSON array of MCP tool definitions visible to `role`.
pub fn tools_for(role: MemberRole) -> Value {
    Value::Array(operations_for(role).into_iter().map(|op| tool_schema(role, op.mcp_name)).collect())
}

fn text_prop(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn tool_schema(role: MemberRole, name: &str) -> Value {
    let nothing = json!({ "type": "object", "properties": {} });
    match name {
        "inbox_read" => json!({
            "name": "inbox_read",
            "description": "Read what is new for you on the ConsensFlow board. Call this when you are told to read your board inbox.",
            "inputSchema": nothing
        }),
        "role_read" => json!({
            "name": "role_read",
            "description": "Read your current role brief and team capabilities live from the board.",
            "inputSchema": nothing
        }),
        "board_show" => json!({
            "name": "board_show",
            "description": "See the team members, their live status, and the tasks.",
            "inputSchema": nothing
        }),
        "history" => {
            if role.is_counsel() {
                json!({
                    "name": "history",
                    "description": "Read your own or any teammate's saved conversations (newest page first). Pass `of` with a teammate's handle to inspect their transcript, `find` to search, or `tools` to include tool calls.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "of": text_prop("Optional team member handle whose conversation transcript to read; omit for your own"),
                            "message_id": text_prop("Read one board message (m-<n>) in full, without page, find or tools"),
                            "page": { "type": "integer", "minimum": 1, "description": "Page number (1 is the most recent)" },
                            "find": text_prop("Search words to filter matching conversation entries"),
                            "tools": { "type": "boolean", "description": "Include compact one-line tool-call summaries (tool name and arguments only; tool outputs are never included)" }
                        }
                    }
                })
            } else {
                json!({
                    "name": "history",
                    "description": "Read your past and current conversations (newest page first), search them with `find`, or include tool calls with `tools`.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "message_id": text_prop("Read one board message (m-<n>) in full, without page, find or tools"),
                            "page": { "type": "integer", "minimum": 1, "description": "Page number (1 is the most recent)" },
                            "find": text_prop("Search words to filter matching conversation entries"),
                            "tools": { "type": "boolean", "description": "Include compact one-line tool-call summaries (tool name and arguments only; tool outputs are never included)" }
                        }
                    }
                })
            }
        }
        "messages_log" => json!({
            "name": "messages_log",
            "description": "Read one page of the project's message history (newest messages, rendered oldest-first; read-only). Defaults to the latest 50 messages; pass `task_id`, `before_id`, or `limit` (up to 500) to filter or paginate, or `find` for a case-insensitive substring search of message bodies.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": text_prop("Optional task (T-<n>) to restrict messages to"),
                    "before_id": text_prop("Optional cursor (m-<n>) to read messages strictly older than it"),
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum messages to return (default 50, max 500)" },
                    "find": text_prop("Optional case-insensitive text substring to filter message bodies by")
                }
            }
        }),
        "task_new" => {
            // What goes with `after` (`T-415`): the feature a task is for only where it can be named.
            let after = format!(
                "Optional earlier task (e.g. \"T-1\") whose active taking member and archived conversation this task continues. Cannot be combined with `to` or `tier`: use it alone, with only the optional `role` and `needs`{}",
                if role == MemberRole::Lead { " (and `for_feature`)." } else { "." }
            );
            let mut schema = json!({
                "name": "task_new",
                "description": "Create and route a task: by `tier` and `role` (defaults to `worker`, up to 5 instances per slot with automatic fan-out and FIFO queue), as a tier-less feature to leads (`role: \"lead\"`, Chief only) or image designer (`role: \"designer\"`), or directly to one member with `to`. Use `needs` for prerequisite tasks and `after` to continue a worker's archived session. Members work in the project's folder.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "title": text_prop("A short title"),
                        "brief": text_prop("What to do, complete enough to be done alone"),
                        "tier": { "type": "string", "enum": ["critical", "complex", "standard", "light"], "description": "The work tier it needs. Cannot be combined with `to` or `after`." },
                        "role": { "type": "string", "enum": if role == MemberRole::Chief { json!(["lead", "worker", "frontend", "architect", "researcher", "advisor", "reviewer", "tester", "integrator", "designer"]) } else { json!(["worker", "frontend", "architect", "researcher", "advisor", "reviewer", "tester", "integrator", "designer"]) }, "description": "Who does it: lead owns a feature end-to-end (Chief only, no tier); worker changes files; frontend builds UI; architect designs before building; researcher investigates; advisor answers questions; reviewer reviews and reports; tester tests; integrator combines accepted work in the shared folder and runs checks (no merges); designer generates images (no tier). Defaults to worker." },
                        "to": text_prop("A member's name, to give it to that member instead. Cannot be combined with `tier` or `after`."),
                        "needs": { "type": "array", "items": { "type": "string" }, "description": "Optional prerequisite tasks (e.g. [\"T-12\", \"T-19\"]) that must finish before this task starts: IDs returned by the board, which are not consecutive; create prerequisite tasks in an earlier call" },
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
        "task_assign" => json!({
            "name": "task_assign",
            "description": "Give a task that is in the backlog to a team member.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": text_prop("The task (T-<n>)"),
                    "member": text_prop("The team member's name")
                },
                "required": ["task_id", "member"]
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
                "description": "Finish a feature of yours: summarize what was asked, what changed, what you verified and how, and any remaining gap. Its single result goes to the Chief, freeing you for the next feature.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "task_id": text_prop("The feature (T-<n>): needed when one was sent back to you; omit for the one you hold"),
                        "result": text_prop("Complete summary of what changed, what you verified, and any gap")
                    },
                    "required": ["result"]
                }
            }),
            _ => json!({
                "name": "task_finish",
                "description": "Report the result of the task you hold: summarize what you changed or found, how you verified it, and any remaining gap.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "result": text_prop("Your complete task result (concise summary, verification, or findings)")
                    },
                    "required": ["result"]
                }
            }),
        },
        "task_accept" => json!({
            "name": "task_accept",
            "description": "Accept a done task's result: the task is finished. The work is in the project's folder already, and accepting changes nothing there.",
            "inputSchema": {
                "type": "object",
                "properties": { "task_id": text_prop("The task (T-<n>)") },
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
            "description": "Record what you verified yourself of a lead's finished feature: it is shown checked.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": text_prop("The feature (T-<n>)"),
                    "what": text_prop("What you verified yourself, and how")
                },
                "required": ["task_id", "what"]
            }
        }),
        "task_cancel" => json!({
            "name": "task_cancel",
            "description": "Cancel an unfinished task or feature, revoking its terminal grant and freeing any blocked slot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": text_prop("The task or feature (T-<n>)"),
                    "reason": text_prop("Optional reason for cancelling")
                },
                "required": ["task_id"]
            }
        }),
        "team_use_backup" => json!({
            "name": "team_use_backup",
            "description": "Switch a lead or taking worker to its configured backup, after its current turn or immediately with `now`. For a lead, exchanges runs and arguments with the backup row in place. For a taking worker, rests the primary and moves its open task to the backup.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": text_prop("The primary team member's name (not the backup's name)"),
                    "now": { "type": "boolean", "description": "Switch immediately instead of waiting for the current turn to end" }
                },
                "required": ["name"]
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
                MemberRole::Chief => "Ask the user a question. The reply arrives in your inbox after your current turn ends.",
                MemberRole::Lead => {
                    "Ask the Chief a question when you are blocked. The reply arrives in your inbox after your current turn ends."
                }
                _ => "Ask whoever gave you your task a question when you are blocked, then end your turn to wait for the answer.",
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
                "Write to a team member by its name (pass `task_id` when a taking member holds multiple open tasks), or to the user as \"person\" (\"you\" and \"human\" are accepted aliases). Write to a task as `to: \"T-<n>\"`: added to its brief until its member reads it, then to whoever holds it.".to_owned()
            } else if role == MemberRole::Lead {
                "Write to the Chief, or to a worker holding a task you gave, by its name (pass `task_id` when that worker holds multiple open tasks). Write to a task you gave as `to: \"T-<n>\"`: added to its brief until its member reads it, then to whoever holds it.".to_owned()
            } else if role.is_counsel() {
                "Write directly to the user (\"person\" / \"you\"), or draft a note to the Chief — held pending user approval before delivery; its message id is returned, to revise it with `message_revise` while it waits. Cannot message leads, workers, or another Counsel.".to_owned()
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
        other => unreachable!("unknown catalog tool: {other}"),
    }
}

/// Validates and converts an MCP tool call into a [`BoardCall`], enforcing role visibility and
/// strict argument typing.
pub fn call_for(role: MemberRole, name: &str, arguments: &Value) -> Result<BoardCall, CatalogError> {
    let offered = OPERATIONS.iter().any(|op| op.mcp_name == name && op.visibility.allows(role));
    if !offered {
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
    let may_string_list = |key: &str| match arguments.get(key) {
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
                        ))
                    }
                }
            }
            Ok((!out.is_empty()).then_some(out))
        }
        Some(other) => Err(CatalogError::new(
            CatalogError::INVALID_ARGUMENT,
            format!("{name}'s {key} must be an array of task IDs like [\"T-1\"]; got {other}."),
        )),
    };

    Ok(match name {
        "inbox_read" => BoardCall::Inbox,
        "role_read" => BoardCall::RoleBrief,
        "board_show" => BoardCall::Show,
        "history" => BoardCall::History {
            message_id: may("message_id")?,
            of: if role.is_counsel() { may("of")? } else { None },
            page: may_page("page")?,
            find: may("find")?,
            tools: may_bool("tools")?,
            before: None,
            limit: None,
        },
        "messages_log" => BoardCall::LogPage {
            task_id: may("task_id")?,
            before_id: may("before_id")?,
            limit: may_pos_u32("limit")?,
            find: may("find")?,
        },
        "task_new" => BoardCall::TaskNew {
            title: need("title")?,
            brief: need("brief")?,
            assignee: may("to")?,
            tier: may("tier")?
                .map(|word| {
                    Tier::from_word(&word).ok_or_else(|| {
                        CatalogError::new(
                            CatalogError::INVALID_ARGUMENT,
                            format!("a work tier is critical, complex, standard or light, not {word}"),
                        )
                    })
                })
                .transpose()?,
            role: may("role")?
                .map(|word| {
                    MemberRole::from_word(&word).filter(|r| r.holds_work()).ok_or_else(|| {
                        CatalogError::new(
                            CatalogError::INVALID_ARGUMENT,
                            format!("a task's role is lead, {}, not {word}", MemberRole::taking_words()),
                        )
                    })
                })
                .transpose()?,
            needs: may_string_list("needs")?,
            after: may("after")?,
            for_feature: may("for_feature")?,
        },
        "task_assign" => BoardCall::TaskAssign { task_id: need("task_id")?, member: need("member")? },
        "task_show" => {
            let task_id = if matches!(role, MemberRole::Chief | MemberRole::Counsel) {
                Some(need("task_id")?)
            } else {
                may("task_id")?
            };
            BoardCall::TaskShow { task_id }
        }
        "task_finish" => BoardCall::TaskFinish { task_id: may("task_id")?, result: need("result")? },
        "task_accept" => BoardCall::TaskAccept { task_id: need("task_id")? },
        "task_rework" => BoardCall::TaskRework { task_id: need("task_id")?, note: need("note")? },
        "task_check" => BoardCall::TaskCheck { task_id: need("task_id")?, what: need("what")? },
        "task_cancel" => BoardCall::TaskCancel { task_id: need("task_id")?, reason: may("reason")? },
        "team_use_backup" => BoardCall::MemberToBackup { name: need("name")?, now: may_bool("now")? },
        "answer" => BoardCall::Answer { message_id: need("message_id")?, body: need("body")? },
        "ask" => BoardCall::Ask { question: need("question")?, task_id: may("task_id")? },
        "say" => BoardCall::Say { to: need("to")?, body: need("body")?, task_id: may("task_id")? },
        "message_revise" => BoardCall::MessageRevise { message_id: need("message_id")?, body: need("body")? },
        other => {
            return Err(CatalogError::new(
                CatalogError::UNKNOWN_TOOL,
                format!("the board has no tool named {other} for this team member"),
            ))
        }
    })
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
            (
                "history",
                MemberRole::Chief,
                vec!["history", "--page", "2", "--find", "sql", "--tools"],
                json!({ "page": 2, "find": "sql", "tools": true }),
            ),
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
                vec!["task", "new", "Fix", "--brief", "Do", "--to", "w1", "--for", "T-3"],
                json!({ "title": "Fix", "brief": "Do", "to": "w1", "for_feature": "T-3" }),
            ),
            (
                "task_assign",
                MemberRole::Chief,
                vec!["task", "assign", "T-1", "w1"],
                json!({ "task_id": "T-1", "member": "w1" }),
            ),
            ("task_show", MemberRole::Chief, vec!["task", "show", "T-1"], json!({ "task_id": "T-1" })),
            ("task_show", MemberRole::Worker, vec!["task", "show"], json!({})),
            (
                "task_finish",
                MemberRole::Worker,
                vec!["task", "finish", "All tests pass"],
                json!({ "result": "All tests pass" }),
            ),
            ("task_accept", MemberRole::Chief, vec!["task", "accept", "T-1"], json!({ "task_id": "T-1" })),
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
                "task_cancel",
                MemberRole::Chief,
                vec!["task", "cancel", "T-1", "Superseded"],
                json!({ "task_id": "T-1", "reason": "Superseded" }),
            ),
            (
                "team_use_backup",
                MemberRole::Chief,
                vec!["team", "use-backup", "w1", "--now"],
                json!({ "name": "w1", "now": true }),
            ),
            (
                "answer",
                MemberRole::Chief,
                vec!["answer", "m-3", "Use SQLite"],
                json!({ "message_id": "m-3", "body": "Use SQLite" }),
            ),
            ("ask", MemberRole::Worker, vec!["ask", "Which port?"], json!({ "question": "Which port?" })),
            ("messages_log", MemberRole::Counsel, vec!["messages", "--all"], json!({})),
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
        ];

        // Every operation declared in OPERATIONS must be covered in the parity matrix above.
        for op in OPERATIONS {
            assert!(
                cases.iter().any(|(name, _, _, _)| *name == op.mcp_name),
                "catalog operation {} missing from CLI/MCP parity test",
                op.mcp_name
            );
        }

        for (mcp_name, role, cli_words, mcp_args) in cases {
            let cli_args: Vec<String> = cli_words.iter().map(|s| (*s).to_owned()).collect();
            let cli_inv =
                crate::args::parse(&cli_args, cwd).unwrap_or_else(|e| panic!("CLI parse failed for {mcp_name}: {e}"));
            let cli_call = match cli_inv.command {
                crate::args::Command::Call(call) => call,
                crate::args::Command::Board { watch: false } => BoardCall::Show,
                other => panic!("unexpected command for {mcp_name}: {other:?}"),
            };
            let mcp_call = call_for(role, mcp_name, &mcp_args)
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
                find: None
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
            BoardCall::LogPage { task_id: None, before_id: None, limit: Some(5), find: Some("Hello World".to_owned()) }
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
                        "message_revise"
                    ]
                );
            } else {
                assert!(!list.iter().any(|t| t["name"] == "messages_log"), "{role:?} must not expose messages_log");
                assert!(!list.iter().any(|t| t["name"] == "message_revise"), "{role:?} must not expose message_revise");
            }
            for tool in list {
                let desc = tool["description"].as_str().unwrap();
                assert!(!desc.contains("its copy"), "{role:?} {} still mentions stale git copy: {desc}", tool["name"]);
                assert!(!desc.contains("in one line"), "{role:?} {} still enforces one line: {desc}", tool["name"]);
                // MCP agents get tools, not the CLI: no tool says what `cf4 …` does (`T-118` #7).
                let whole = tool.to_string();
                assert!(
                    !whole.contains("cf4 ") && !whole.contains("It does what"),
                    "{role:?} {}: {whole}",
                    tool["name"]
                );
                assert!(!whole.contains("the person"), "{role:?} {} says 'the person': {whole}", tool["name"]);
                assert!(
                    !whole.contains("merges work"),
                    "{role:?} {} says the integrator merges: {whole}",
                    tool["name"]
                );
            }
            // A lead cannot write to the user: its `say` never offers "person" (`T-118` #6).
            if role == MemberRole::Lead {
                let say = list.iter().find(|t| t["name"] == "say").unwrap().to_string();
                assert!(!say.contains("person"), "lead say offers person: {say}");
            }
            if !role.is_counsel() {
                let ask = list.iter().find(|t| t["name"] == "ask").unwrap()["description"].as_str().unwrap();
                if role.takes_tasks() {
                    assert!(ask.contains("whoever gave you your task"), "{role:?} ask desc: {ask}");
                }
            }
        }
    }

    /// `task_new`'s schema says which of its fields go together (`T-415`), so that an MCP caller
    /// learns it before a refusal; and `for_feature` is named only where the schema has it.
    #[test]
    fn task_new_schema_says_what_cannot_be_combined() {
        for role in [MemberRole::Chief, MemberRole::Lead] {
            let schema = tool_schema(role, "task_new");
            let props = &schema["inputSchema"]["properties"];
            let said = |field: &str| props[field]["description"].as_str().unwrap().to_owned();
            assert!(said("to").contains("Cannot be combined with `tier` or `after`."), "{}", said("to"));
            assert!(said("tier").contains("Cannot be combined with `to` or `after`."), "{}", said("tier"));
            let after = said("after");
            assert!(after.contains("Cannot be combined with `to` or `tier`"), "{after}");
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
                let expected: Vec<&str> = operations_for(role)
                    .into_iter()
                    .map(|op| op.mcp_name)
                    .filter(|name| *name != "task_check" || has_leads)
                    .collect();
                let commands = cf_engine::text::commands(role, has_leads);
                let actual: Vec<&str> = commands.iter().map(|c| c.op).collect();
                assert_eq!(actual, expected, "prompt/catalog drift for {role:?} (has_leads={has_leads})");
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
