//! What is written on the board and in a conversation, on the command line and over MCP: asking,
//! answering and saying, a Counsel's drafts, the message log and the history.

use cf_engine::text::{NOTES_GO, SAY_PERSON_INBOX};
use cf_proto::{BoardCall, MemberRole};
use serde_json::{json, Value};

use crate::args::Command;
use crate::catalog::CatalogError;
use crate::command_line::{limit_of, no_more, one, parse_text_or_source, some_text, unknown_command, Line, Shape};
use crate::tool_args::{text_prop, LooseArgs};

/// What each of these commands takes.
pub(crate) fn shape(verb: &[&str]) -> Shape {
    match verb {
        ["messages", ..] => Shape {
            values: &["--task", "--before", "--limit", "--find", "--message"],
            switches: &["--all", "--full", "--compact"],
            ..Shape::default()
        },
        ["history", ..] => Shape {
            values: &["--page", "--find", "--of", "--message", "--participant"],
            switches: &["--tools", "--dialogue"],
            ..Shape::default()
        },
        ["ask", ..] => Shape { values: &["--file"], text_from: Some(1), ..Shape::default() },
        ["say", ..] => Shape { values: &["--task", "--file"], text_from: Some(2), ..Shape::default() },
        ["answer", ..] => Shape { values: &["--file"], text_from: Some(2), ..Shape::default() },
        ["message", "approve"] => Shape { values: &["--file", "--reviewed"], text_from: Some(3), ..Shape::default() },
        ["message", "decline" | "revise"] => Shape { values: &["--file"], text_from: Some(3), ..Shape::default() },
        _ => Shape::default(),
    }
}

/// A command's text after the one word that names whom it is to, or what it answers.
fn text_after_the_name(line: &mut Line, what: &str) -> Result<String, String> {
    let file = line.option("--file");
    let (before, after) = match line.words.get(2..) {
        Some(before) => (before, line.after.as_slice()),
        None => (&[][..], line.after.get(1..).unwrap_or(&[])),
    };
    let (text, source) = parse_text_or_source(before, after, file, what, true)?;
    line.text_source = source;
    Ok(text)
}

pub(crate) fn parse(line: &mut Line, verb: &[&str]) -> Result<Command, String> {
    Ok(match verb {
        ["messages", ..] => {
            no_more(&line.all, 1, "messages")?;
            let all_flag = line.switch("--all");
            let full = line.switch("--full");
            let compact = line.switch("--compact");
            let task_id = line.option("--task");
            let before_id = line.option("--before");
            let find = line.option("--find");
            let message_id = line.option("--message");
            let limit = limit_of(line)?;
            if !all_flag {
                if full
                    || compact
                    || task_id.is_some()
                    || before_id.is_some()
                    || limit.is_some()
                    || find.is_some()
                    || message_id.is_some()
                {
                    return Err(
                        "--task, --before, --limit, --find, --compact, --message, and --full require --all".to_owned()
                    );
                }
                Command::Call(BoardCall::ForYou)
            } else if message_id.is_some() {
                if full || compact || task_id.is_some() || before_id.is_some() || limit.is_some() || find.is_some() {
                    return Err(
                        "--message cannot be combined with --full, --task, --before, --limit, --find, or --compact"
                            .to_owned(),
                    );
                }
                Command::Call(BoardCall::LogPage {
                    task_id: None,
                    before_id: None,
                    limit: None,
                    find: None,
                    compact: false,
                    message_id,
                })
            } else if full {
                if compact || task_id.is_some() || before_id.is_some() || limit.is_some() || find.is_some() {
                    return Err(
                        "--full cannot be combined with --task, --before, --limit, --find, --compact, or --message"
                            .to_owned(),
                    );
                }
                Command::MessagesFull
            } else {
                Command::Call(BoardCall::LogPage { task_id, before_id, limit, find, compact, message_id: None })
            }
        }
        ["ask", ..] => {
            // A task ID before `--` asserts the caller's task scope.
            let (task_id, question) = line.task_and_text(1, "the question")?;
            Command::Call(BoardCall::Ask { question, task_id })
        }
        ["say", ..] => {
            let task_id = line.option("--task");
            let to = one(&line.all, 1, "who to write to")?.to_owned();
            let body = text_after_the_name(line, "the text")?;
            Command::Call(BoardCall::Say { to, body, task_id })
        }
        ["answer", ..] => {
            let message_id = one(&line.all, 1, "which question (m-<n>)")?.to_owned();
            let body = text_after_the_name(line, "the answer")?;
            Command::Call(BoardCall::Answer { message_id, body })
        }
        ["message", "approve"] => {
            let reviewed = line
                .option("--reviewed")
                .map(|word| {
                    word.trim().parse::<u32>().map_err(|_| {
                        format!(
                            "--reviewed takes the revision of the draft you reviewed (0, 1, 2, …, as cf4 history \
                             --message shows it), not {word:?}"
                        )
                    })
                })
                .transpose()?;
            let message_id = one(&line.all, 2, "which message (m-<n>)")?.to_owned();
            let body = line.text_from(3, "the approved text", false)?;
            // Text left out approves the draft as it reads; text given is the person's edit, and a
            // blank edit is refused, never taken for none (`T-606`). Read from `-` or a file, it is
            // refused when it is read.
            if line.text_source.is_none() && line.all.len() > 3 && body.trim().is_empty() {
                return Err("the approved text is blank: leave it out to send the draft as it reads, or write \
                            your edit"
                    .to_owned());
            }
            Command::Call(BoardCall::MessageApprove { message_id, body: some_text(body), reviewed })
        }
        ["message", "revise"] => {
            let message_id = one(&line.all, 2, "which draft (m-<n>)")?.to_owned();
            let body = line.text_from(3, "the revised text", true)?;
            Command::Call(BoardCall::MessageRevise { message_id, body })
        }
        ["message", "decline"] => {
            let message_id = one(&line.all, 2, "which message (m-<n>)")?.to_owned();
            let reason = some_text(line.text_from(3, "the reason", false)?);
            Command::Call(BoardCall::MessageDecline { message_id, reason })
        }
        ["history", ..] => {
            no_more(&line.all, 1, "history")?;
            let page = match line.option("--page") {
                Some(page) => Some(
                    page.parse::<u32>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or("--page takes a page's number: 1 is the most recent")?,
                ),
                None => None,
            };
            let message_id = line.option("--message");
            let of = line.option("--of");
            let find = line.option("--find");
            let participant = line.option("--participant");
            let tools = line.switch("--tools");
            let dialogue = line.switch("--dialogue");
            if message_id.is_some() && (page.is_some() || find.is_some() || tools || participant.is_some() || dialogue)
            {
                return Err("--message cannot be combined with --page, --find, --tools, --participant, or --dialogue"
                    .to_owned());
            }
            if dialogue && tools {
                return Err("--dialogue cannot be combined with --tools".to_owned());
            }
            Command::Call(BoardCall::History {
                message_id,
                of,
                page,
                find,
                tools,
                before: None,
                limit: None,
                participant,
                dialogue,
            })
        }
        _ => return Err(unknown_command(verb)),
    })
}

/// The schema of the tool `name`, as `role` is offered it.
pub(crate) fn tool_schema(role: MemberRole, name: &str) -> Value {
    match name {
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
                    SAY_PERSON_INBOX
                )
            } else if role.is_counsel() {
                format!(
                    "Write directly to the user (\"person\" / \"you\"), or draft a note to the Chief — held pending user approval before delivery; its message id is returned, to revise it with `message_revise` while it waits. {} Other team members cannot receive your messages.",
                    SAY_PERSON_INBOX
                )
            } else {
                format!("Write to whoever gave you your task something that needs no answer. {}", NOTES_GO)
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
        other => unreachable!("unknown message tool: {other}"),
    }
}

/// The board call of the tool `args` are for. The caller has already checked that it is offered to
/// the member.
pub(crate) fn call_for(args: &LooseArgs) -> Result<BoardCall, CatalogError> {
    Ok(match args.tool {
        "history" => {
            let message_id = args.may("message_id")?;
            let of = args.may("of")?;
            let page = args.may_positive("page", " (1 is the most recent)")?;
            let find = args.may("find")?;
            let tools = args.may_bool("tools")?;
            let participant = args.may("participant")?;
            let dialogue = args.may_bool("dialogue")?;
            if message_id.is_some() && (page.is_some() || find.is_some() || tools || participant.is_some() || dialogue)
            {
                return Err(CatalogError::invalid(
                    "history's message_id cannot be combined with page, find, tools, participant, or dialogue",
                ));
            }
            if dialogue && tools {
                return Err(CatalogError::invalid("history's dialogue cannot be combined with tools"));
            }
            BoardCall::History { message_id, of, page, find, tools, before: None, limit: None, participant, dialogue }
        }
        "messages_log" => {
            let task_id = args.may("task_id")?;
            let before_id = args.may("before_id")?;
            let limit = args.may_positive("limit", "")?;
            let find = args.may("find")?;
            let compact = args.may_bool("compact")?;
            let message_id = args.may("message_id")?;
            if message_id.is_some()
                && (task_id.is_some() || before_id.is_some() || limit.is_some() || find.is_some() || compact)
            {
                return Err(CatalogError::invalid(
                    "messages_log's message_id cannot be combined with task_id, before_id, limit, find, or compact",
                ));
            }
            BoardCall::LogPage { task_id, before_id, limit, find, compact, message_id }
        }
        "answer" => BoardCall::Answer { message_id: args.need("message_id")?, body: args.need("body")? },
        "ask" => BoardCall::Ask { question: args.need("question")?, task_id: args.may("task_id")? },
        "say" => BoardCall::Say { to: args.need("to")?, body: args.need("body")?, task_id: args.may("task_id")? },
        "message_revise" => BoardCall::MessageRevise { message_id: args.need("message_id")?, body: args.need("body")? },
        other => return Err(CatalogError::unknown_tool(other)),
    })
}
