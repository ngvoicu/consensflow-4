//! Project memory on the command line (`cf4 memory`, `cf4 task finish --memory`) and over MCP (the
//! `memory_*` tools and `task_finish`'s `memory`).

use cf_proto::board::parse_label;
use cf_proto::{BoardCall, MemberRole, MemoryContribution, MemoryKind, MemoryLimitation, MemoryTopic, MemoryVerdict};
use serde_json::{json, Value};

use crate::args::Command;
use crate::catalog::CatalogError;
use crate::command_line::{limit_of, no_more, no_more_private, one, some_text, unknown_command, Line, Shape};
use crate::tool_args::{no_unknown_field, read_field, text_of, text_prop, type_of, LooseArgs};

/// What `cf4 memory <command>` takes.
pub(crate) fn shape(verb: &[&str]) -> Shape {
    match verb {
        ["memory", "search"] => Shape {
            values: &["--task", "--kind", "--topic", "--id", "--limit"],
            switches: &["--history"],
            text_from: Some(2),
            ..Shape::default()
        },
        ["memory", "save"] => Shape {
            values: &[
                "--kind",
                "--topic",
                "--summary",
                "--file",
                "--limitation",
                "--verdict",
                "--task",
                "--supersedes",
            ],
            ..Shape::default()
        },
        ["memory", "withdraw"] => Shape { said_as: Some("memory withdraw"), ..Shape::default() },
        _ => Shape::default(),
    }
}

pub(crate) const MEMORY_KINDS: [MemoryKind; 3] = [MemoryKind::Decision, MemoryKind::Finding, MemoryKind::Verification];

pub(crate) fn memory_kind_of(word: &str) -> Result<MemoryKind, String> {
    MEMORY_KINDS
        .into_iter()
        .find(|kind| kind.word() == word)
        .ok_or_else(|| "a memory kind is decision, finding, or verification".to_owned())
}

fn memory_topic_of(word: &str) -> Result<MemoryTopic, String> {
    MemoryTopic::from_word(word)
        .ok_or_else(|| format!("a memory topic is requirement, choice, change, risk, test, or gap, not {word}"))
}

fn memory_limitation_of(word: &str) -> Result<MemoryLimitation, String> {
    MemoryLimitation::from_word(word).ok_or_else(|| {
        format!("a memory limitation is unknown, partial, sample, environment, or none_stated, not {word}")
    })
}

fn memory_verdict_of(word: &str) -> Result<MemoryVerdict, String> {
    MemoryVerdict::from_word(word)
        .ok_or_else(|| format!("a memory verdict is pass, fail, inconclusive, or not_run, not {word}"))
}

/// The memory entry `cf4 task finish` saves with the result (`--memory <kind>` and its options).
pub(crate) fn contribution_of(line: &mut Line) -> Result<Option<MemoryContribution>, String> {
    let memory_kind = line.option("--memory");
    let topic = line.option("--topic");
    let summary = line.option("--summary");
    let limitation = line.option("--limitation");
    let verdict = line.option("--verdict");
    let supersedes = line.option("--supersedes");
    let Some(kind_word) = memory_kind else {
        if topic.is_some() || summary.is_some() || limitation.is_some() || verdict.is_some() || supersedes.is_some() {
            return Err(
                "--topic, --summary, --limitation, --verdict, and --supersedes require --memory <kind>".to_owned()
            );
        }
        return Ok(None);
    };
    let kind = memory_kind_of(&kind_word)?;
    let topic = memory_topic_of(&topic.ok_or("--memory requires --topic <requirement|choice|change|risk|test|gap>")?)?;
    let limitation = limitation.as_deref().map(memory_limitation_of).transpose()?;
    let verdict = verdict.as_deref().map(memory_verdict_of).transpose()?;
    Ok(Some(MemoryContribution { kind, topic, summary, basis: None, limitation, attempt: None, verdict, supersedes }))
}

pub(crate) fn parse(line: &mut Line, verb: &[&str]) -> Result<Command, String> {
    Ok(match verb {
        ["memory"] => return Err("cf4 memory takes one of: search, save, withdraw".to_owned()),
        ["memory", "search"] => {
            let task_id = line.option("--task");
            let kind = line.option_as("--kind", memory_kind_of)?;
            let topic = line.option_as("--topic", memory_topic_of)?;
            let handle = line.option("--id");
            let history = line.switch("--history");
            let limit = limit_of(line)?;
            let query = some_text(line.all.get(2..).unwrap_or(&[]).join(" "));
            Command::Call(BoardCall::MemorySearch { query, task_id, kind, topic, handle, history, limit })
        }
        ["memory", "save"] => {
            no_more(&line.all, 2, &line.written)?;
            let kind = memory_kind_of(
                &line
                    .option("--kind")
                    .ok_or("say what kind of memory entry: --kind <decision|finding|verification>")?,
            )?;
            let topic = memory_topic_of(
                &line
                    .option("--topic")
                    .ok_or("say the memory topic: --topic <requirement|choice|change|risk|test|gap>")?,
            )?;
            let summary = line.text_option("--summary")?;
            let limitation = line.option_as("--limitation", memory_limitation_of)?;
            let verdict = line.option_as("--verdict", memory_verdict_of)?;
            let task_id = line.option("--task");
            let supersedes = line.option("--supersedes");
            Command::Call(BoardCall::MemorySave {
                kind,
                topic,
                summary,
                basis: None,
                limitation,
                attempt: None,
                verdict,
                task_id,
                supersedes,
            })
        }
        ["memory", "withdraw"] => {
            no_more_private(&line.all, 3, "memory withdraw")?;
            let handle = one(&line.all, 2, "which memory entry (M-<n>)")?.to_owned();
            Command::Call(BoardCall::MemoryWithdraw { handle })
        }
        _ => return Err(unknown_command(verb)),
    })
}

/// The schema of the entry `task_finish` saves with the result.
pub(crate) fn contribution_prop() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "description": "Save one lesson in the same transaction. State it first, as tasks see only about 200 characters.",
        "properties": {
            "kind": {
                "type": "string",
                "enum": MEMORY_KINDS.map(MemoryKind::word),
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

/// The schema of the `memory_*` tool `name`.
pub(crate) fn tool_schema(role: MemberRole, name: &str) -> Value {
    match name {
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
                        "enum": MEMORY_KINDS.map(MemoryKind::word),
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
            let mut input = contribution_prop();
            let description = if role.is_counsel() {
                input["description"] = json!("A decision or finding shared with the project.");
                input["properties"]["kind"]["enum"] = json!(["decision", "finding"]);
                if let Some(fields) = input["properties"].as_object_mut() {
                    fields.remove("verdict");
                }
                "Save a project lesson outside active Consensus or Routine rounds. Supersede only your own entries. Exclude private exchanges, secrets and diagnostics."
            } else {
                input["properties"]["task_id"] = text_prop(
                    "Optional source task (T-<n>), defaulting to project scope for Chief or the task you hold",
                );
                "Save one lesson, stated first. Tasks see only about 200 characters. Keep the summary within 1024 UTF-8 bytes and exclude secrets and diagnostics. Returns a handle without echoing the summary."
            };
            json!({
                "name": "memory_save",
                "description": description,
                "inputSchema": input
            })
        }
        "memory_withdraw" => json!({
            "name": "memory_withdraw",
            "description": if role.is_counsel() {
                "Withdraw only your own entries outside active Consensus or Routine rounds. History is retained."
            } else {
                "Withdraw an outdated or mistaken CF4 Memory entry from default search while keeping it auditable in history (never deletes history; denied on blind or unclassified tasks)."
            },
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "handle": text_prop("Memory record handle to withdraw (M-<n>)")
                },
                "required": ["handle"]
            }
        }),
        other => unreachable!("unknown memory tool: {other}"),
    }
}

fn tool_kind_of(word: &str) -> Result<MemoryKind, CatalogError> {
    memory_kind_of(word).map_err(CatalogError::invalid)
}

fn tool_topic_of(word: &str) -> Result<MemoryTopic, CatalogError> {
    MemoryTopic::from_word(word).ok_or_else(|| {
        CatalogError::invalid("a memory topic must be one of: requirement, choice, change, risk, test, gap")
    })
}

fn tool_limitation_of(word: &str) -> Result<MemoryLimitation, CatalogError> {
    MemoryLimitation::from_word(word).ok_or_else(|| {
        CatalogError::invalid("a memory limitation must be one of: unknown, partial, sample, environment, none_stated")
    })
}

fn tool_verdict_of(word: &str) -> Result<MemoryVerdict, CatalogError> {
    MemoryVerdict::from_word(word)
        .ok_or_else(|| CatalogError::invalid("a memory verdict must be one of: pass, fail, inconclusive, not_run"))
}

/// The entry `task_finish` saves with the result, when `memory` is given.
pub(crate) fn may_contribution(args: &LooseArgs) -> Result<Option<MemoryContribution>, CatalogError> {
    let tool = args.tool;
    let memory = match args.given.get("memory") {
        None | Some(Value::Null) => return Ok(None),
        Some(memory @ Value::Object(_)) => memory,
        Some(other) => {
            return Err(CatalogError::invalid(format!(
                "{tool}'s memory must be a JSON object; got {}. Nothing was done.",
                type_of(other)
            )));
        }
    };
    let not_text = |key: &str, other: &Value| {
        format!("{tool}'s memory.{key} must be a string; got {}. Nothing was done.", type_of(other))
    };
    let may = |key: &str| read_field(memory, key, text_of, |other| not_text(key, other));
    let need = |key: &str| {
        may(key)?
            .ok_or_else(|| CatalogError::new(CatalogError::MISSING_ARGUMENT, format!("{tool}'s memory needs {key}")))
    };
    let (kind, topic) = (need("kind")?, need("topic")?);
    // `null` is refused here: only a handle left out supersedes nothing.
    let supersedes = match memory.get("supersedes") {
        None => None,
        Some(Value::String(text)) => Some(handle_of(text).ok_or_else(|| {
            CatalogError::invalid(format!(
                "{tool}'s memory.supersedes must be a valid memory handle like M-1. Nothing was done."
            ))
        })?),
        Some(other) => return Err(CatalogError::invalid(not_text("supersedes", other))),
    };
    Ok(Some(MemoryContribution {
        kind: tool_kind_of(&kind)?,
        topic: tool_topic_of(&topic)?,
        summary: may("summary")?,
        basis: None,
        limitation: may("limitation")?.as_deref().map(tool_limitation_of).transpose()?,
        attempt: None,
        verdict: may("verdict")?.as_deref().map(tool_verdict_of).transpose()?,
        supersedes,
    }))
}

/// `text` as a memory entry's handle (`M-<n>`), trimmed.
fn handle_of(text: &str) -> Option<String> {
    let text = text.trim();
    cf_proto::parse_memory_label(text).is_some().then(|| text.to_owned())
}

fn checked_handle(args: &LooseArgs, key: &str, text: &str) -> Result<String, CatalogError> {
    handle_of(text).ok_or_else(|| {
        CatalogError::invalid(format!(
            "{}'s {key} must be a valid memory handle like M-1. Nothing was done.",
            args.tool
        ))
    })
}

fn may_handle(args: &LooseArgs, key: &str) -> Result<Option<String>, CatalogError> {
    args.may_no_echo(key)?.map(|text| checked_handle(args, key, &text)).transpose()
}

fn may_task_id(args: &LooseArgs) -> Result<Option<String>, CatalogError> {
    let checked = |text: String| {
        let id = text.trim();
        parse_label('T', id).map(|_| id.to_owned()).ok_or_else(|| {
            CatalogError::invalid(format!(
                "{}'s task_id must be a valid task ID like T-1. Nothing was done.",
                args.tool
            ))
        })
    };
    args.may_no_echo("task_id")?.map(checked).transpose()
}

/// The board call of the `memory_*` tool `args` are for. The caller has already checked that it is
/// offered to the member.
pub(crate) fn call_for(role: MemberRole, args: &LooseArgs) -> Result<BoardCall, CatalogError> {
    if role.is_counsel() && args.tool == "memory_save" && args.given["kind"] == MemoryKind::Verification.word() {
        return Err(CatalogError::invalid("Counsel can save a project decision or finding only."));
    }
    // Retired and misspelled fields are refused before an entry is saved.
    if matches!(args.tool, "memory_save" | "memory_search") {
        no_unknown_field(args.given, &tool_schema(role, args.tool)["inputSchema"]["properties"], args.tool)?;
    }
    Ok(match args.tool {
        "memory_search" => BoardCall::MemorySearch {
            query: args.may_no_echo("query")?.and_then(some_text),
            task_id: may_task_id(args)?,
            kind: args.may_no_echo("kind")?.as_deref().map(tool_kind_of).transpose()?,
            topic: args.may_no_echo("topic")?.as_deref().map(tool_topic_of).transpose()?,
            handle: may_handle(args, "id")?,
            history: args.may_bool_no_echo("history")?,
            limit: args.may_positive_no_echo("limit")?,
        },
        "memory_save" => BoardCall::MemorySave {
            kind: tool_kind_of(&args.need_no_echo("kind")?)?,
            topic: tool_topic_of(&args.need_no_echo("topic")?)?,
            summary: args.may_no_echo("summary")?,
            basis: None,
            limitation: args.may_no_echo("limitation")?.as_deref().map(tool_limitation_of).transpose()?,
            attempt: None,
            verdict: args.may_no_echo("verdict")?.as_deref().map(tool_verdict_of).transpose()?,
            task_id: may_task_id(args)?,
            supersedes: may_handle(args, "supersedes")?,
        },
        "memory_withdraw" => {
            let Some(fields) = args.given.as_object() else {
                return Err(CatalogError::invalid(format!(
                    "memory_withdraw arguments must be a JSON object; got {}. Nothing was done.",
                    type_of(args.given)
                )));
            };
            if fields.keys().any(|key| key != "handle") {
                return Err(CatalogError::invalid(
                    "memory_withdraw has an unknown field (allowed fields: handle). Nothing was done.",
                ));
            }
            BoardCall::MemoryWithdraw { handle: checked_handle(args, "handle", &args.need_no_echo("handle")?)? }
        }
        other => return Err(CatalogError::unknown_tool(other)),
    })
}
