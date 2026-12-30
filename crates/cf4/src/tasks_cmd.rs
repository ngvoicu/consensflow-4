//! Tasks on the command line (`cf4 task`) and over MCP (the `task_*` tools).

use cf_proto::board::parse_label;
use cf_proto::{BoardCall, MemberRole, TaskOutcome, Tier};
use serde_json::{json, Value};

use crate::args::Command;
use crate::catalog::CatalogError;
use crate::command_line::{no_more, one, some_text, text_of, unknown_command, Line, Shape};
use crate::team_cmd::{role_of, selectable_role, tier_of};
use crate::tool_args::{no_unknown_field, text_prop, type_of, LooseArgs};
use crate::{memory_cmd, specs_cmd};

/// What `cf4 task <command>` takes.
pub(crate) fn shape(verb: &[&str]) -> Shape {
    match verb {
        ["task", "assign"] => Shape { values: &["--role", "--tier"], ..Shape::default() },
        ["task", "new"] => Shape {
            values: &["--brief", "--file", "--to", "--tier", "--role", "--needs", "--checks", "--spec", "--after"],
            repeatable: &["--spec"],
            switches: &["--blind"],
            text_from: Some(2),
            ..Shape::default()
        },
        ["task", "edit"] => Shape { values: &["--brief", "--file", "--needs", "--checks"], ..Shape::default() },
        ["task", "finish"] => Shape {
            values: &[
                "--file",
                "--outcome",
                "--memory",
                "--topic",
                "--summary",
                "--limitation",
                "--verdict",
                "--supersedes",
            ],
            text_from: Some(2),
            optional_task_before_text: true,
            ..Shape::default()
        },
        ["task", "accept"] => Shape { values: &["--outcome"], ..Shape::default() },
        ["task", "rework" | "cancel"] => Shape { values: &["--file"], text_from: Some(3), ..Shape::default() },
        _ => Shape::default(),
    }
}

/// A task execution outcome as it is written.
fn outcome_of(word: &str) -> Result<TaskOutcome, String> {
    TaskOutcome::from_word(word).ok_or_else(|| format!("a task outcome is success, partial or blocked, not {word}"))
}

fn task_id_list(raw: &str, flag: &str) -> Result<Vec<String>, String> {
    let named = |part: &str| (!part.trim().is_empty()).then(|| part.trim().to_owned());
    raw.split(',')
        .map(named)
        .collect::<Option<_>>()
        .ok_or_else(|| format!("{flag} takes comma-separated task IDs like T-12,T-19"))
}

fn task_ids(line: &mut Line, flag: &str) -> Result<Option<Vec<String>>, String> {
    line.option_as(flag, |raw| task_id_list(raw, flag))
}

/// A list that replaces the whole one: `none` (or nothing) clears it.
fn whole_list(line: &mut Line, flag: &str) -> Result<Option<Vec<String>>, String> {
    line.option_as(flag, |raw| {
        let clears = raw.trim().is_empty() || raw.trim().eq_ignore_ascii_case("none");
        if clears {
            Ok(Vec::new())
        } else {
            task_id_list(raw, flag)
        }
    })
}

pub(crate) fn parse(line: &mut Line, verb: &[&str]) -> Result<Command, String> {
    Ok(match verb {
        ["task", "new"] => {
            let brief = line.text_option("--brief")?.unwrap_or_default();
            let assignee = line.option("--to");
            let tier = line.option_as("--tier", tier_of)?;
            let role = line.option_as("--role", role_of)?;
            let needs = task_ids(line, "--needs")?;
            let checks = task_ids(line, "--checks")?;
            let specs = specs_cmd::task_specs(line.every("--spec").iter().flat_map(|value| value.split(',')))?;
            let blind = line.switch("--blind");
            let after = line.option("--after");
            Command::Call(BoardCall::TaskNew {
                title: text_of(line.all.get(2..).unwrap_or(&[]), "the title")?,
                brief,
                assignee,
                tier,
                role,
                needs,
                after,
                checks,
                specs,
                blind,
            })
        }
        // By role and tier, its own route's when neither is named; or to a member the person names.
        ["task", "assign"] => {
            no_more(&line.all, 4, &line.written)?;
            let task_id = one(&line.all, 2, "which task (T-<n>)")?.to_owned();
            let member = line.all.get(3).cloned();
            let role = line.option_as("--role", role_of)?;
            let tier = line.option_as("--tier", tier_of)?;
            if member.is_some() && (role.is_some() || tier.is_some()) {
                return Err("give the task to a member by name, or by --role and --tier, not both".to_owned());
            }
            Command::Call(BoardCall::TaskAssign { task_id, member, role, tier })
        }
        // A brief given (inline, `-` or `--file`) replaces it; `--needs` and `--checks` replace
        // their whole list, and `none` (or nothing) clears them. Left out, each stays as it is.
        ["task", "edit"] => {
            no_more(&line.all, 3, &line.written)?;
            let task_id = one(&line.all, 2, "which task (T-<n>)")?.to_owned();
            let inline = line.text_option("--brief")?;
            // Read from stdin or a file, the brief is filled in before the call is sent.
            let brief = inline.or_else(|| line.text_source.is_some().then(String::new));
            let needs = whole_list(line, "--needs")?;
            let checks = whole_list(line, "--checks")?;
            if brief.is_none() && needs.is_none() && checks.is_none() {
                return Err("say what to edit: --brief \"<text>\" (or - or --file <path>), --needs <T-12,T-19|none>, \
                            --checks <T-1,T-2|none>, or any combination"
                    .to_owned());
            }
            Command::Call(BoardCall::TaskEdit { task_id, brief, needs, checks })
        }
        // With no task named, a member's own.
        ["task", "show"] => {
            no_more(&line.all, 3, &line.written)?;
            Command::Call(BoardCall::TaskShow { task_id: line.all.get(2).cloned() })
        }
        ["task", "accept"] => {
            let outcome = line.option_as("--outcome", outcome_of)?;
            no_more(&line.all, 3, &line.written)?;
            Command::Call(BoardCall::TaskAccept {
                task_id: one(&line.all, 2, "which task (T-<n>)")?.to_owned(),
                outcome,
            })
        }
        ["task", "rework"] => {
            let task_id = one(&line.all, 2, "which task (T-<n>)")?.to_owned();
            let note = line.text_from(3, "what to change", true)?;
            Command::Call(BoardCall::TaskRework { task_id, note })
        }
        ["task", "cancel"] => {
            let task_id = one(&line.all, 2, "which task (T-<n>)")?.to_owned();
            let reason = some_text(line.text_from(3, "the reason", false)?);
            Command::Call(BoardCall::TaskCancel { task_id, reason })
        }
        ["task", "delete"] => {
            let task_id = one(&line.all, 2, "which task (T-<n>)")?.to_owned();
            no_more(&line.all, 3, "task delete")?;
            Command::Call(BoardCall::TaskDelete { task_id })
        }
        ["task", "delete-finished"] => {
            no_more(&line.all, 2, "task delete-finished")?;
            Command::Call(BoardCall::TasksDeleteFinished)
        }
        ["task", "finish"] => {
            let outcome = line.option_as("--outcome", outcome_of)?;
            let memory = memory_cmd::contribution_of(line)?;
            // Without a task named first it is the one the member holds.
            let (task_id, result) = line.task_and_text(2, "the result")?;
            Command::Call(BoardCall::TaskFinish { task_id, result, outcome, memory })
        }
        _ => return Err(unknown_command(verb)),
    })
}

fn outcome_prop(description: &str) -> Value {
    json!({
        "type": "string",
        "enum": ["success", "partial", "blocked"],
        "description": description
    })
}

/// The schema of the `task_*` tool `name`, as `role` is offered it.
pub(crate) fn tool_schema(role: MemberRole, name: &str) -> Value {
    match name {
        "task_new" => json!({
            "name": "task_new",
            "description": "Route by `tier` and `role` (defaults to `worker`) to the first available member there, in a stable order. Busy teams queue tasks. Omit tier only for a single staffed tier. Use `after` to continue a session. Without routing or `after`, work stays in backlog. Only the user gives a task to a member by name.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "title": text_prop("A short title"),
                    "brief": text_prop("Responsibility, paths, constraints and expected output"),
                    "tier": { "type": "string", "enum": Tier::ALL.map(Tier::word), "description": "Choose the lowest tier that can do the work well. Use critical when a mistake would be costly or the work is unusually hard. Cannot be combined with `after`." },
                    "role": { "type": "string", "enum": MemberRole::TAKING.map(MemberRole::word), "description": "Worker does the work: code with its tests, writing, analysis. Frontend builds and tests UI. The Architect / Advisor is read-only by default and writes design files only when asked. Worker and Frontend handle implementation. Reviewer reviews and reports. Tester tests. Designer generates images. Video generates videos. Defaults to worker." },
                    "needs": { "type": "array", "items": { "type": "string" }, "description": "Optional prerequisite tasks (e.g. [\"T-12\", \"T-19\"]) that must finish before this task starts: IDs returned by the board, which are not consecutive; create prerequisite tasks in an earlier call" },
                    "checks": { "type": "array", "items": { "type": "string" }, "description": "Optional non-blocking review/inspection target task IDs (at most 8, e.g. [\"T-1\", \"T-2\"]); never holds dispatch" },
                    "specs": { "type": "array", "items": { "type": "string" }, "description": "Link up to 8 spec slugs at creation before dispatch. A paused spec holds the task in line." },
                    "blind": { "type": "boolean", "description": "Optional blind-task isolation (default false). Isolates CF4 host, board and memory access. It always keeps native harness memory off where supported, regardless of the host setting. Shared workspace files, external tools and memory without a launch switch remain outside CF4's control. Cannot be combined with `after` or standing roles." },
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
                    "memory": memory_cmd::contribution_prop()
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
        other => unreachable!("unknown task tool: {other}"),
    }
}

/// The task IDs at `key`. `[]` is a list of none, apart from a list left out: `task_edit` clears its
/// needs with it.
fn may_task_ids(args: &LooseArgs, key: &str) -> Result<Option<Vec<String>>, CatalogError> {
    let invalid = |got: &Value| {
        CatalogError::invalid(format!("{}'s {key} must be an array of task IDs like [\"T-1\"]; got {got}.", args.tool))
    };
    let id = |item: &Value| match item.as_str().map(str::trim) {
        Some(text) if !text.is_empty() => Ok(text.to_owned()),
        _ => Err(invalid(item)),
    };
    match args.given.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items.iter().map(id).collect::<Result<_, _>>().map(Some),
        Some(other) => Err(invalid(other)),
    }
}

/// As [`may_task_ids`], checked to be task IDs, and refused without the value given.
fn may_task_ids_no_echo(args: &LooseArgs, key: &str) -> Result<Option<Vec<String>>, CatalogError> {
    let invalid =
        |why: String| CatalogError::invalid(format!("{}'s {key} must be {why}. Nothing was done.", args.tool));
    let id = |item: &Value| match item.as_str().map(str::trim) {
        Some(text) if parse_label('T', text).is_some() => Ok(text.to_owned()),
        Some(_) => Err(invalid("an array of valid task IDs like [\"T-1\"]".to_owned())),
        None => Err(invalid(format!("an array of task IDs like [\"T-1\"]; got element of type {}", type_of(item)))),
    };
    match args.given.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items.iter().map(id).collect::<Result<_, _>>().map(Some),
        Some(other) => Err(invalid(format!("an array of task IDs like [\"T-1\"]; got {}", type_of(other)))),
    }
}

/// A list of none is as one left out.
fn some_ids(ids: Option<Vec<String>>) -> Option<Vec<String>> {
    ids.filter(|ids| !ids.is_empty())
}

fn may_outcome(args: &LooseArgs) -> Result<Option<TaskOutcome>, CatalogError> {
    args.may("outcome")?.map(|word| outcome_of(&word).map_err(CatalogError::invalid)).transpose()
}

/// The role a new task goes to: one that takes tasks.
fn task_role_of(word: &str) -> Result<MemberRole, String> {
    let unknown = || format!("a task's role is {}, not {word}", MemberRole::taking_words());
    let role = selectable_role(word, unknown)?;
    if role.takes_tasks() {
        Ok(role)
    } else {
        Err(unknown())
    }
}

/// The board call of the `task_*` tool `args` are for, given by `role`. The caller has already
/// checked that the tool is offered to it.
pub(crate) fn call_for(role: MemberRole, args: &LooseArgs) -> Result<BoardCall, CatalogError> {
    Ok(match args.tool {
        "task_new" => {
            if args.given.get("to").is_some() || args.given.get("assignee").is_some() {
                return Err(CatalogError::invalid(
                    "only the user gives a task to a member by name. Give it by `role` and `tier`. Nothing was done.",
                ));
            }
            if args.given.as_object().is_some_and(|args| {
                args.keys().any(|key| {
                    !matches!(
                        key.as_str(),
                        "title" | "brief" | "tier" | "role" | "needs" | "after" | "checks" | "specs" | "blind"
                    )
                })
            }) {
                return Err(CatalogError::invalid("task_new has an unknown field. Nothing was done."));
            }
            let specs = match args.given.get("specs") {
                None => None,
                Some(value) => {
                    let invalid =
                        || CatalogError::invalid("task_new's specs must be an array of spec slugs. Nothing was done.");
                    let items = value.as_array().ok_or_else(invalid)?;
                    let slugs = items.iter().map(Value::as_str).collect::<Option<Vec<_>>>().ok_or_else(invalid)?;
                    specs_cmd::task_specs(slugs.into_iter()).map_err(CatalogError::invalid)?
                }
            };
            BoardCall::TaskNew {
                title: args.need("title")?,
                brief: args.need("brief")?,
                assignee: None,
                tier: args.may("tier")?.map(|word| tier_of(&word).map_err(CatalogError::invalid)).transpose()?,
                role: args.may("role")?.map(|word| task_role_of(&word).map_err(CatalogError::invalid)).transpose()?,
                needs: some_ids(may_task_ids(args, "needs")?),
                after: args.may("after")?,
                checks: some_ids(may_task_ids_no_echo(args, "checks")?),
                specs,
                blind: args.may_bool_no_echo("blind")?,
            }
        }
        "task_edit" => {
            let (task_id, brief, needs, checks) = (
                args.need("task_id")?,
                args.may("brief")?,
                may_task_ids(args, "needs")?,
                may_task_ids_no_echo(args, "checks")?,
            );
            if brief.is_none() && needs.is_none() && checks.is_none() {
                return Err(CatalogError::new(
                    CatalogError::MISSING_ARGUMENT,
                    format!("{} needs brief, needs, checks, or any combination. Nothing was done.", args.tool),
                ));
            }
            BoardCall::TaskEdit { task_id, brief, needs, checks }
        }
        "task_show" => {
            let task_id = if matches!(role, MemberRole::Chief | MemberRole::Counsel) {
                Some(args.need("task_id")?)
            } else {
                args.may("task_id")?
            };
            BoardCall::TaskShow { task_id }
        }
        "task_finish" => {
            // Retired and misspelled fields are refused before the task is completed.
            if args.given.get("supersedes").is_some() {
                return Err(CatalogError::invalid(
                    "task_finish does not accept top-level supersedes; pass memory.supersedes inside the memory \
                     object. Nothing was done.",
                ));
            }
            let takes = &tool_schema(role, args.tool)["inputSchema"]["properties"];
            no_unknown_field(args.given, takes, args.tool)?;
            if let Some(memory) = args.given.get("memory") {
                no_unknown_field(memory, &takes["memory"]["properties"], "task_finish's memory")?;
            }
            BoardCall::TaskFinish {
                task_id: args.may("task_id")?,
                result: args.need("result")?,
                outcome: may_outcome(args)?,
                memory: memory_cmd::may_contribution(args)?,
            }
        }
        "task_accept" => BoardCall::TaskAccept { task_id: args.need("task_id")?, outcome: may_outcome(args)? },
        "task_rework" => BoardCall::TaskRework { task_id: args.need("task_id")?, note: args.need("note")? },
        "task_cancel" => BoardCall::TaskCancel { task_id: args.need("task_id")?, reason: args.may("reason")? },
        other => return Err(CatalogError::unknown_tool(other)),
    })
}
