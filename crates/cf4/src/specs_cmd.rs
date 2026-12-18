//! Native Specs on the command line and over MCP (`[NS-02]`, `[NS-04]`).
//!
//! `cf4 spec …` (`args.rs`) and the `spec_*` tools (`catalog.rs`) read what they are given here
//! into the same `BoardCall::NativeSpec*`, with the same checks; every refusal is in fixed words
//! and never repeats what was given. The replies are rendered here (`render.rs` hands them on),
//! and `cf4 spec export --out <dir>` writes its portable bundle here.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};

use cf_proto::board::task_label;
use cf_proto::memory::memory_label;
use cf_proto::{
    BoardCall, BoardReply, NativeSpecPriority, NativeSpecStatus, NativeSpecSummary, NativeSpecView, SpecCriterionInput,
    SpecCriterionView, SpecExportBundle, SpecExportFile, SpecImportCollisionPolicy, SpecImportPreview,
    SpecImportResult, SpecImportSource, SpecImportUnsupportedFile, SpecMilestoneView, SpecProgressView,
};
use serde_json::{json, Map, Value};

use crate::catalog::CatalogError;

// ---------------------------------------------------------------------------------------------
// What both channels read: one check each, in words that never repeat what was given.
// ---------------------------------------------------------------------------------------------

/// A spec's slug, checked and trimmed as the host checks it.
pub(crate) fn slug_of(raw: &str) -> Result<String, String> {
    cf_proto::check_native_spec_slug(raw)
}

pub(crate) fn title_of(raw: &str) -> Result<String, String> {
    let title = raw.trim();
    if title.is_empty() {
        return Err("a spec's title is empty".to_owned());
    }
    Ok(title.to_owned())
}

pub(crate) fn status_of(word: &str) -> Result<NativeSpecStatus, String> {
    NativeSpecStatus::from_word(word.trim())
        .ok_or_else(|| "a spec's status is active, paused, completed, or archived".to_owned())
}

pub(crate) fn collision_of(word: &str) -> Result<SpecImportCollisionPolicy, String> {
    SpecImportCollisionPolicy::from_word(word.trim())
        .ok_or_else(|| "collision policy must be skipExisting (skip) or overwriteExisting (overwrite)".to_owned())
}

pub(crate) fn legacy_folder_of(raw: &str) -> Result<String, String> {
    cf_proto::check_specs_folder(raw)
}

pub(crate) fn priority_of(word: &str) -> Result<NativeSpecPriority, String> {
    NativeSpecPriority::from_word(word.trim()).ok_or_else(|| "a spec's priority is high, medium, or low".to_owned())
}

/// A task of the project, as the board names it (`T-12`; `t-12` and `12` read the same).
pub(crate) fn task_id_of(raw: &str) -> Result<String, String> {
    cf_proto::board::parse_label('T', raw)
        .map(task_label)
        .ok_or_else(|| "a task is named by its id, like T-12".to_owned())
}

/// A CF4 Memory entry, as the board names it (`M-3`).
pub(crate) fn memory_handle_of(raw: &str) -> Result<String, String> {
    cf_proto::parse_memory_label(raw)
        .map(memory_label)
        .ok_or_else(|| "a memory entry is named by its handle, like M-3".to_owned())
}

/// A criterion's number: a positive integer.
pub(crate) fn seq_of(raw: &str) -> Result<u32, String> {
    raw.trim()
        .parse::<u32>()
        .ok()
        .filter(|seq| *seq > 0)
        .ok_or_else(|| "a criterion is named by its number, a positive integer like 2".to_owned())
}

/// Criterion numbers written `2,5` (`cf4 spec update --recheck`, `cf4 spec accept`).
pub(crate) fn seqs_of(raw: &str) -> Result<Vec<u32>, String> {
    list_of(raw, seq_of)
}

/// Items written `a,b,c`, each read by `read`; one given twice is kept once, where it is first.
/// Refused whole when any item is empty or does not read.
pub(crate) fn list_of<T: PartialEq>(raw: &str, read: impl Fn(&str) -> Result<T, String>) -> Result<Vec<T>, String> {
    let mut items = Vec::new();
    for part in raw.split(',') {
        if part.trim().is_empty() {
            return Err("a list is written with commas between its items, none of them empty".to_owned());
        }
        let item = read(part)?;
        if !items.contains(&item) {
            items.push(item);
        }
    }
    Ok(items)
}

/// A criterion's text as written: on create, and wherever no number goes with it.
pub(crate) fn new_criterion(text: &str) -> Result<SpecCriterionInput, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("a criterion's text is empty".to_owned());
    }
    Ok(SpecCriterionInput { seq: None, text: text.to_owned() })
}

/// `[<n>:]<text>` (`cf4 spec update --criterion`): a leading positive number and colon keep (or
/// change) criterion `n`; text whose part before its first colon is not such a number is a new
/// criterion, colons and all.
pub(crate) fn criterion_of(raw: &str) -> Result<SpecCriterionInput, String> {
    let numbered = raw.split_once(':').and_then(|(prefix, text)| {
        let prefix = prefix.trim();
        let digits = !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_digit());
        Some((seq_of(prefix).ok().filter(|_| digits)?, text))
    });
    match numbered {
        Some((seq, text)) => Ok(SpecCriterionInput { seq: Some(seq), ..new_criterion(text)? }),
        None => new_criterion(raw),
    }
}

/// The criteria of an update, each criterion number at most once.
pub(crate) fn distinct_criteria(criteria: Vec<SpecCriterionInput>) -> Result<Vec<SpecCriterionInput>, String> {
    let mut seen = HashSet::new();
    if criteria.iter().filter_map(|criterion| criterion.seq).any(|seq| !seen.insert(seq)) {
        return Err("two criteria give the same number".to_owned());
    }
    Ok(criteria)
}

/// One milestone: its id and title, with an optional status and summary.
fn milestone(id: &str, title: &str, status: Option<&str>, summary: Option<&str>) -> Result<SpecMilestoneView, String> {
    let (id, title) = (id.trim(), title.trim());
    if id.is_empty() || title.is_empty() {
        return Err("a milestone needs an id and a title".to_owned());
    }
    Ok(SpecMilestoneView {
        id: id.to_owned(),
        title: title.to_owned(),
        status: status.unwrap_or_default().trim().to_owned(),
        summary: summary.map(str::trim).filter(|summary| !summary.is_empty()).map(str::to_owned),
    })
}

/// `<id>:<title>[:<status>[:<summary>]]` (`cf4 spec create|update --milestone`): the summary
/// keeps any colon of its own.
pub(crate) fn milestone_of(raw: &str) -> Result<SpecMilestoneView, String> {
    let mut parts = raw.splitn(4, ':');
    let (id, title) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    milestone(id, title, parts.next(), parts.next())
        .map_err(|why| format!("{why}: --milestone \"<id>:<title>[:<status>[:<summary>]]\""))
}

// ---------------------------------------------------------------------------------------------
// The `spec_*` MCP tools.
// ---------------------------------------------------------------------------------------------

fn slug_prop() -> Value {
    json!({ "type": "string", "description": "The spec's slug: lowercase kebab-case, like \"native-specs\"" })
}

fn status_prop(description: &str) -> Value {
    json!({ "type": "string", "enum": ["active", "paused", "completed", "archived"], "description": description })
}

fn priority_prop() -> Value {
    json!({ "type": "string", "enum": ["high", "medium", "low"], "description": "The spec's priority" })
}

fn milestones_prop(description: &str) -> Value {
    json!({
        "type": "array",
        "description": description,
        "items": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "id": { "type": "string", "description": "A short stable id, like \"m1\"" },
                "title": { "type": "string", "description": "What the milestone delivers" },
                "status": { "type": "string", "description": "Optional status, like \"pending\", \"in-progress\" or \"done\"" },
                "summary": { "type": "string", "description": "Optional one-sentence summary" }
            },
            "required": ["id", "title"]
        }
    })
}

/// The schema of the `spec_*` tool `name`; every role that is offered it is offered the same.
/// It takes no field but those it lists (`additionalProperties: false`). `Null` for any other name.
pub(crate) fn tool_schema(name: &str) -> Value {
    let mut tool = spec_tool(name);
    if let Some(input) = tool.get_mut("inputSchema") {
        input["additionalProperties"] = Value::Bool(false);
    }
    tool
}

fn spec_tool(name: &str) -> Value {
    let slug_only = |description: &str| {
        json!({
            "name": name,
            "description": description,
            "inputSchema": { "type": "object", "properties": { "slug": slug_prop() }, "required": ["slug"] }
        })
    };
    let slug_and = |description: &str, key: &str, prop: Value| {
        json!({
            "name": name,
            "description": description,
            "inputSchema": {
                "type": "object",
                "properties": { "slug": slug_prop(), key: prop },
                "required": ["slug", key]
            }
        })
    };
    let task_prop = || json!({ "type": "string", "description": "A task of this project (T-<n>)" });
    let memory_prop = || json!({ "type": "string", "description": "A CF4 Memory entry of this project (M-<n>)" });
    match name {
        "spec_list" => json!({
            "name": name,
            "description": "List this project's specs, each with its status, priority, and progress derived from its criteria and linked tasks.",
            "inputSchema": {
                "type": "object",
                "properties": { "status": status_prop("Optional filter: only specs with this status") }
            }
        }),
        "spec_get" => slug_only(
            "Read one spec: objective, milestones, acceptance criteria (accepted or flagged for recheck), Markdown body, linked tasks and linked memory. On a blind task only its neutral objective and criteria are shown.",
        ),
        "spec_create" => json!({
            "name": name,
            "description": "Create a spec when one adds value; simple tasks need none, and several specs may be active at once.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "slug": slug_prop(),
                    "title": { "type": "string", "description": "A short title" },
                    "priority": priority_prop(),
                    "objective": { "type": "string", "description": "Optional objective, in a sentence or two" },
                    "body_md": { "type": "string", "description": "Optional details in Markdown (Mermaid diagrams render offline)" },
                    "milestones": milestones_prop("Optional milestones, in order"),
                    "criteria": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional acceptance criteria, numbered 1, 2, … in order"
                    }
                },
                "required": ["slug", "title"]
            }
        }),
        "spec_update" => json!({
            "name": name,
            "description": "Update a spec's title, priority, objective, Markdown body, milestones or criteria. `milestones` and `criteria` each replace the whole list: keep a criterion by giving its `seq` (one left out is removed); a criterion whose text changes is flagged for recheck, and others keep their acceptance. `recheck_seqs` flags criteria affected by the change for recheck.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "slug": slug_prop(),
                    "title": { "type": "string", "description": "A new title" },
                    "priority": priority_prop(),
                    "objective": { "type": "string", "description": "A new objective" },
                    "body_md": { "type": "string", "description": "A new Markdown body, in full" },
                    "milestones": milestones_prop("The whole new list of milestones"),
                    "criteria": {
                        "type": "array",
                        "description": "The whole new list of criteria",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "seq": { "type": "integer", "minimum": 1, "description": "The number of an existing criterion this keeps or changes; omit for a new one" },
                                "text": { "type": "string", "description": "The criterion's text" }
                            },
                            "required": ["text"]
                        }
                    },
                    "recheck_seqs": {
                        "type": "array",
                        "items": { "type": "integer", "minimum": 1 },
                        "description": "Numbers of unchanged criteria the change affects, to flag for recheck"
                    }
                },
                "required": ["slug"]
            }
        }),
        "spec_pause" => slug_only(
            "Pause a spec: its linked tasks that have not started are held, queued ones included, while running work finishes. Planning and linking go on.",
        ),
        "spec_resume" => slug_only(
            "Resume a paused spec: its held linked tasks start once their needs are met and no other linked spec is paused. Cancelled work stays cancelled.",
        ),
        "spec_status" => slug_and(
            "Set a spec's status: active, paused, completed or archived.",
            "status",
            status_prop("The new status"),
        ),
        "spec_accept" => json!({
            "name": name,
            "description": "Explicitly accept one criterion by its number, or withdraw its acceptance with `accepted: false`. Finishing a task never accepts a criterion by itself.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "slug": slug_prop(),
                    "seq": { "type": "integer", "minimum": 1, "description": "The criterion's number" },
                    "accepted": { "type": "boolean", "description": "true (the default) accepts it; false withdraws its acceptance" }
                },
                "required": ["slug", "seq"]
            }
        }),
        "spec_link_task" => slug_and(
            "Link a task of this project to a spec: its state and assignee show in the spec, and while the spec is paused the task does not start.",
            "task_id",
            task_prop(),
        ),
        "spec_unlink_task" => slug_and("Unlink a task from a spec.", "task_id", task_prop()),
        "spec_link_memory" => slug_and(
            "Link a CF4 Memory entry, such as a decision or verification evidence, to a spec.",
            "handle",
            memory_prop(),
        ),
        "spec_unlink_memory" => slug_and("Unlink a CF4 Memory entry from a spec.", "handle", memory_prop()),
        "spec_export" => json!({
            "name": name,
            "description": "Export one spec, or every spec of this project, as portable Markdown files, returned with their contents and any warning about content left out.",
            "inputSchema": {
                "type": "object",
                "properties": { "slug": { "type": "string", "description": "Optional spec slug; omit to export every spec" } }
            }
        }),
        "spec_import_preview" => import_tool_schema(
            name,
            "Preview and validate importing Native Specs from an untouched legacy .specs folder or a portable Markdown bundle without writing anything. Never imports private Board or Memory history.",
        ),
        "spec_import_apply" => import_tool_schema(
            name,
            "Import validated Native Specs from an untouched legacy .specs folder or a portable Markdown bundle into this project (skip existing by default; leaves original files untouched and never imports private Board or Memory history).",
        ),
        _ => Value::Null,
    }
}

fn import_tool_schema(name: &str, description: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "source": {
                    "type": "string",
                    "enum": ["legacyFolder", "portableBundle"],
                    "description": "Import source kind: legacyFolder (default, project's untouched legacy .specs folder) or portableBundle"
                },
                "folder": {
                    "type": "string",
                    "description": "Optional relative legacy specs folder inside this project (only when source is legacyFolder)"
                },
                "files": {
                    "type": "array",
                    "description": "Portable Markdown bundle files (required when source is portableBundle)",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "path": { "type": "string", "description": "Relative slash-separated file path inside the bundle" },
                            "content": { "type": "string", "description": "UTF-8 file contents" }
                        },
                        "required": ["path", "content"]
                    }
                },
                "collision": {
                    "type": "string",
                    "enum": ["skipExisting", "overwriteExisting"],
                    "description": "How to handle slugs that already exist in this project (default skipExisting)"
                },
                "slugs": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional list of spec slugs to preview or import; omit for all discovered specs"
                }
            }
        }
    })
}

/// The JSON type of `value`, said in place of the value itself.
fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// A positive integer that fits a criterion's number.
fn positive(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0)
}

/// One `spec_*` tool's arguments, read strictly: a field the tool does not list, or a wrong type
/// or value (`null` included: only a field left out takes its default) is refused in fixed words
/// that name the field the tool lists, never what was given.
struct ToolArgs<'a> {
    tool: &'a str,
    fields: Option<&'a Map<String, Value>>,
}

impl<'a> ToolArgs<'a> {
    /// `given` as the arguments of `tool`, whose schema lists the fields it takes; none given
    /// at all (`null`) is no field.
    fn of(tool: &'a str, schema: &Map<String, Value>, given: &'a Value) -> Result<Self, CatalogError> {
        let fields = match given {
            Value::Null => None,
            Value::Object(fields) => Some(fields),
            other => {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    format!("{tool}'s arguments must be an object, not {}. Nothing was done.", type_of(other)),
                ))
            }
        };
        if fields.is_some_and(|fields| fields.keys().any(|key| !schema.contains_key(key))) {
            let takes = schema.keys().map(String::as_str).collect::<Vec<_>>().join(", ");
            return Err(CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                format!("{tool} takes no field but {takes}: another was given. Nothing was done."),
            ));
        }
        Ok(Self { tool, fields })
    }

    fn get(&self, key: &str) -> Option<&'a Value> {
        self.fields?.get(key)
    }

    fn invalid(&self, key: &str, why: &str) -> CatalogError {
        CatalogError::new(CatalogError::INVALID_ARGUMENT, format!("{}'s {key}: {why}. Nothing was done.", self.tool))
    }

    /// `key` given as something other than `wanted`; given as `null`, it is to be left out.
    fn wrong_type(&self, key: &str, wanted: &str, given: &Value) -> CatalogError {
        let leave_out = if given.is_null() { " (leave it out for none)" } else { "" };
        self.invalid(key, &format!("must be {wanted}, not {}{leave_out}", type_of(given)))
    }

    fn missing(&self, key: &str) -> CatalogError {
        CatalogError::new(CatalogError::MISSING_ARGUMENT, format!("{} needs {key}", self.tool))
    }

    fn text(&self, key: &str) -> Result<Option<String>, CatalogError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(other) => Err(self.wrong_type(key, "a string", other)),
        }
    }

    /// The text at `key`, read by `parse` when given.
    fn read<T>(&self, key: &str, parse: impl Fn(&str) -> Result<T, String>) -> Result<Option<T>, CatalogError> {
        self.text(key)?.map(|text| parse(&text).map_err(|why| self.invalid(key, &why))).transpose()
    }

    fn need<T>(&self, key: &str, parse: impl Fn(&str) -> Result<T, String>) -> Result<T, CatalogError> {
        self.read(key, parse)?.ok_or_else(|| self.missing(key))
    }

    fn flag(&self, key: &str) -> Result<Option<bool>, CatalogError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::Bool(flag)) => Ok(Some(*flag)),
            Some(other) => Err(self.wrong_type(key, "a boolean", other)),
        }
    }

    fn need_seq(&self, key: &str) -> Result<u32, CatalogError> {
        let value = self.get(key).ok_or_else(|| self.missing(key))?;
        positive(value).ok_or_else(|| self.invalid(key, "must be a positive integer"))
    }

    /// Each item of the list at `key`, read by `item`, when the list is given.
    fn list<T>(&self, key: &str, item: impl Fn(&Value) -> Result<T, String>) -> Result<Option<Vec<T>>, CatalogError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::Array(items)) => items
                .iter()
                .map(|value| item(value).map_err(|why| self.invalid(key, &why)))
                .collect::<Result<_, _>>()
                .map(Some),
            Some(other) => Err(self.wrong_type(key, "an array", other)),
        }
    }

    fn milestones(&self) -> Result<Option<Vec<SpecMilestoneView>>, CatalogError> {
        self.list("milestones", |value| {
            let fields = object_of(value, &["id", "title", "status", "summary"])?;
            let text = |key: &str| field_text(fields, key);
            milestone(
                &text("id")?.unwrap_or_default(),
                &text("title")?.unwrap_or_default(),
                text("status")?.as_deref(),
                text("summary")?.as_deref(),
            )
        })
    }
}

/// `value` as an object holding no field but `allowed`.
fn object_of<'v>(value: &'v Value, allowed: &[&str]) -> Result<&'v Map<String, Value>, String> {
    let Value::Object(fields) = value else {
        return Err(format!("each item must be an object, not {}", type_of(value)));
    };
    if fields.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("an item has a field other than {}", allowed.join(", ")));
    }
    Ok(fields)
}

fn field_text(fields: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match fields.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(other) => Err(format!("an item's {key} must be a string, not {}", type_of(other))),
    }
}

/// The board call of the `spec_*` tool `tool`, its arguments read strictly. The caller has already
/// checked that the tool is offered to the member's role.
pub(crate) fn call_for(tool: &str, given: &Value) -> Result<BoardCall, CatalogError> {
    let schema = tool_schema(tool);
    let Some(takes) = schema["inputSchema"]["properties"].as_object() else {
        return Err(CatalogError::new(
            CatalogError::UNKNOWN_TOOL,
            format!("the board has no tool named {tool} for this team member"),
        ));
    };
    let args = ToolArgs::of(tool, takes, given)?;
    let slug = || args.need("slug", slug_of);
    let set_status = |status| Ok::<_, CatalogError>(BoardCall::NativeSpecSetStatus { slug: slug()?, status });
    Ok(match tool {
        "spec_list" => BoardCall::NativeSpecList { status: args.read("status", status_of)? },
        "spec_get" => BoardCall::NativeSpecGet { slug: slug()? },
        "spec_create" => BoardCall::NativeSpecCreate {
            slug: slug()?,
            title: args.need("title", title_of)?,
            priority: args.read("priority", priority_of)?.unwrap_or_default(),
            objective: args.text("objective")?.unwrap_or_default(),
            body_md: args.text("body_md")?.unwrap_or_default(),
            milestones: args.milestones()?.unwrap_or_default(),
            criteria: args
                .list("criteria", |value| match value {
                    Value::String(text) => new_criterion(text),
                    other => Err(format!("each item must be a string, not {}", type_of(other))),
                })?
                .unwrap_or_default(),
        },
        "spec_update" => {
            let slug = slug()?;
            let title = args.read("title", title_of)?;
            let priority = args.read("priority", priority_of)?;
            let objective = args.text("objective")?;
            let body_md = args.text("body_md")?;
            let milestones = args.milestones()?;
            let criteria = args
                .list("criteria", |value| {
                    let fields = object_of(value, &["seq", "text"])?;
                    let seq = match fields.get("seq") {
                        None => None,
                        Some(seq) => Some(positive(seq).ok_or("an item's seq must be a positive integer")?),
                    };
                    let text = field_text(fields, "text")?.ok_or("each item needs text")?;
                    Ok(SpecCriterionInput { seq, ..new_criterion(&text)? })
                })?
                .map(distinct_criteria)
                .transpose()
                .map_err(|why| args.invalid("criteria", &why))?;
            let recheck_seqs = args
                .list("recheck_seqs", |value| {
                    positive(value).ok_or_else(|| "each item must be a positive integer".to_owned())
                })?
                .unwrap_or_default();
            if title.is_none()
                && priority.is_none()
                && objective.is_none()
                && body_md.is_none()
                && milestones.is_none()
                && criteria.is_none()
                && recheck_seqs.is_empty()
            {
                return Err(CatalogError::new(
                    CatalogError::MISSING_ARGUMENT,
                    "spec_update needs title, priority, objective, body_md, milestones, criteria or recheck_seqs. \
                     Nothing was done.",
                ));
            }
            BoardCall::NativeSpecUpdate {
                slug,
                title,
                priority,
                objective,
                body_md,
                milestones,
                criteria,
                recheck_seqs,
            }
        }
        "spec_pause" => set_status(NativeSpecStatus::Paused)?,
        "spec_resume" => set_status(NativeSpecStatus::Active)?,
        "spec_status" => BoardCall::NativeSpecSetStatus { slug: slug()?, status: args.need("status", status_of)? },
        "spec_accept" => BoardCall::NativeSpecCriterionAccept {
            slug: slug()?,
            seq: args.need_seq("seq")?,
            accepted: args.flag("accepted")?.unwrap_or(true),
        },
        "spec_link_task" => BoardCall::NativeSpecLinkTask { slug: slug()?, task_id: args.need("task_id", task_id_of)? },
        "spec_unlink_task" => {
            BoardCall::NativeSpecUnlinkTask { slug: slug()?, task_id: args.need("task_id", task_id_of)? }
        }
        "spec_link_memory" => {
            BoardCall::NativeSpecLinkMemory { slug: slug()?, handle: args.need("handle", memory_handle_of)? }
        }
        "spec_unlink_memory" => {
            BoardCall::NativeSpecUnlinkMemory { slug: slug()?, handle: args.need("handle", memory_handle_of)? }
        }
        "spec_export" => BoardCall::NativeSpecExport { slug: args.read("slug", slug_of)? },
        "spec_import_preview" | "spec_import_apply" => {
            let (source, collision, slugs) = parse_import_args(&args)?;
            if tool == "spec_import_preview" {
                BoardCall::NativeSpecImportPreview { source, collision, slugs }
            } else {
                BoardCall::NativeSpecImportApply { source, collision, slugs }
            }
        }
        other => unreachable!("{other} has a schema, so it is a spec tool"),
    })
}

/// The source, collision policy and slugs of `spec_import_preview` or `spec_import_apply`:
/// `files` with `source: portableBundle` alone, `folder` with a legacy folder alone.
fn parse_import_args(
    args: &ToolArgs<'_>,
) -> Result<(SpecImportSource, SpecImportCollisionPolicy, Vec<String>), CatalogError> {
    let folder = args.read("folder", legacy_folder_of)?;
    let files = args.list("files", |value| {
        let fields = object_of(value, &["path", "content"])?;
        let path = field_text(fields, "path")?.ok_or("each item needs path")?;
        let content = field_text(fields, "content")?.ok_or("each item needs content")?;
        if path.trim().is_empty() || export_path(&path).is_none() {
            return Err("an item's path must be a plain relative path".to_owned());
        }
        Ok(SpecExportFile { path, content })
    })?;
    let source = match (args.text("source")?.as_deref(), files) {
        (None | Some("legacyFolder"), None) => SpecImportSource::LegacyFolder { folder },
        (None | Some("legacyFolder"), Some(_)) => {
            return Err(args.invalid("files", "is only allowed when source is portableBundle"))
        }
        (Some("portableBundle"), _) if folder.is_some() => {
            return Err(args.invalid("folder", "is only allowed when source is legacyFolder"))
        }
        (Some("portableBundle"), Some(files)) => SpecImportSource::PortableBundle { files },
        (Some("portableBundle"), None) => {
            return Err(CatalogError::new(
                CatalogError::MISSING_ARGUMENT,
                format!("{} needs files when source is portableBundle", args.tool),
            ))
        }
        (Some(_), _) => return Err(args.invalid("source", "must be legacyFolder or portableBundle")),
    };
    let collision = args.read("collision", collision_of)?.unwrap_or_default();
    let given_slugs = args.list("slugs", |value| match value {
        Value::String(raw) => slug_of(raw),
        other => Err(format!("each item must be a string, not {}", type_of(other))),
    })?;
    let mut slugs = Vec::new();
    for slug in given_slugs.unwrap_or_default() {
        if !slugs.contains(&slug) {
            slugs.push(slug);
        }
    }
    Ok((source, collision, slugs))
}

// ---------------------------------------------------------------------------------------------
// Replies.
// ---------------------------------------------------------------------------------------------

/// `1/3 criteria accepted, 1 to recheck · 2/5 tasks finished`.
fn progress_line(progress: &SpecProgressView) -> String {
    let mut line = format!("{}/{} criteria accepted", progress.criteria_accepted, progress.criteria_total);
    if progress.criteria_recheck > 0 {
        let _ = write!(line, ", {} to recheck", progress.criteria_recheck);
    }
    let _ = write!(line, " · {}/{} tasks finished", progress.tasks_finished, progress.tasks_total);
    for (count, what) in [(progress.tasks_active, "active"), (progress.tasks_cancelled, "cancelled")] {
        if count > 0 {
            let _ = write!(line, ", {count} {what}");
        }
    }
    line
}

/// The item a spec call that `cf4 spec` takes in a list is about: `(4)`, `T-9`, `M-2`.
pub(crate) fn item_of(call: &BoardCall) -> Option<String> {
    match call {
        BoardCall::NativeSpecCriterionAccept { seq, .. } => Some(format!("({seq})")),
        BoardCall::NativeSpecLinkTask { task_id, .. } | BoardCall::NativeSpecUnlinkTask { task_id, .. } => {
            Some(task_id.clone())
        }
        BoardCall::NativeSpecLinkMemory { handle, .. } | BoardCall::NativeSpecUnlinkMemory { handle, .. } => {
            Some(handle.clone())
        }
        _ => None,
    }
}

/// The items of `calls`, as [`item_of`] names them, or `none`.
fn items_of(calls: &[BoardCall]) -> String {
    let items: Vec<String> = calls.iter().filter_map(item_of).collect();
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

/// What `calls`, all of one kind, changed in a spec: `accepted criterion (4)`, `linked T-1, T-2`.
fn change_of(calls: &[BoardCall]) -> String {
    let items = items_of(calls);
    let criteria = if calls.len() == 1 { "criterion" } else { "criteria" };
    match calls.first() {
        Some(BoardCall::NativeSpecCreate { .. }) => "created".to_owned(),
        Some(BoardCall::NativeSpecUpdate { .. }) => "updated".to_owned(),
        Some(BoardCall::NativeSpecSetStatus { status: NativeSpecStatus::Paused, .. }) => "paused".to_owned(),
        Some(BoardCall::NativeSpecSetStatus { status: NativeSpecStatus::Active, .. }) => "resumed".to_owned(),
        Some(BoardCall::NativeSpecSetStatus { status, .. }) => format!("status {}", status.word()),
        Some(BoardCall::NativeSpecCriterionAccept { accepted: true, .. }) => format!("accepted {criteria} {items}"),
        Some(BoardCall::NativeSpecCriterionAccept { accepted: false, .. }) => format!("withdrew {criteria} {items}"),
        Some(BoardCall::NativeSpecLinkTask { .. } | BoardCall::NativeSpecLinkMemory { .. }) => {
            format!("linked {items}")
        }
        Some(BoardCall::NativeSpecUnlinkTask { .. } | BoardCall::NativeSpecUnlinkMemory { .. }) => {
            format!("unlinked {items}")
        }
        _ => "changed".to_owned(),
    }
}

/// A spec as `calls`, made in turn, left it: what they changed, and its progress now. Two lines,
/// never its body; `cf4 spec get` shows it whole.
pub fn render_spec_change(calls: &[BoardCall], spec: &NativeSpecView) -> String {
    format!(
        "{} [{} · {}] — {}\nProgress: {}\n",
        spec.slug,
        spec.status.word(),
        spec.priority.word(),
        change_of(calls),
        progress_line(&spec.progress)
    )
}

/// Why a list of spec calls stopped at `calls[applied]`, refused `why`: what was applied before
/// it and what was not tried.
pub(crate) fn batch_stopped(calls: &[BoardCall], applied: usize, why: &str) -> String {
    let failed = calls.get(applied).and_then(item_of).unwrap_or_default();
    let why = why.trim_end_matches('.');
    let mut said = format!("stopped at {failed}: {why}. Already applied: {}.", items_of(&calls[..applied]));
    if let Some(rest) = calls.get(applied + 1..).filter(|rest| !rest.is_empty()) {
        let _ = write!(said, " Not tried: {}.", items_of(rest));
    }
    said
}

/// A list of Native Specs, one line each.
pub fn render_specs_list(specs: &[NativeSpecSummary]) -> String {
    if specs.is_empty() {
        return "No specs in this project.\n".to_owned();
    }
    let mut out = String::new();
    for spec in specs {
        let _ = writeln!(
            out,
            "{}  [{} · {}]  {}  ({})",
            spec.slug,
            spec.status.word(),
            spec.priority.word(),
            spec.title,
            progress_line(&spec.progress)
        );
    }
    out
}

fn criterion_line(criterion: &SpecCriterionView) -> String {
    let mark = if criterion.accepted && !criterion.needs_recheck { "x" } else { " " };
    let mut line = format!("  [{mark}] ({}) {}", criterion.seq, criterion.text);
    if criterion.needs_recheck {
        line.push_str("  [recheck]");
    }
    if criterion.accepted {
        let by = criterion.accepted_by.as_deref().map(|by| format!(" by {by}")).unwrap_or_default();
        let when = if criterion.needs_recheck { " before the change" } else { "" };
        let _ = write!(line, "  (accepted{by}{when})");
    }
    line
}

/// One Native Spec. A blind task's view is its neutral header, objective and criteria alone: no
/// status, priority, progress, acceptance, milestones, body, linked task or linked memory.
pub fn render_spec_view(spec: &NativeSpecView) -> String {
    let mut out = String::new();
    if spec.blind_projected {
        let _ = writeln!(out, "{} — {}", spec.slug, spec.title);
        if !spec.objective.trim().is_empty() {
            let _ = writeln!(out, "Objective: {}", spec.objective.trim());
        }
        if !spec.criteria.is_empty() {
            let _ = writeln!(out, "Criteria:");
            for criterion in &spec.criteria {
                let _ = writeln!(out, "  ({}) {}", criterion.seq, criterion.text);
            }
        }
        return out;
    }
    let _ = writeln!(out, "{} — {} [{} · {}]", spec.slug, spec.title, spec.status.word(), spec.priority.word());
    let _ = writeln!(out, "Progress: {}", progress_line(&spec.progress));
    if !spec.objective.trim().is_empty() {
        let _ = writeln!(out, "Objective: {}", spec.objective.trim());
    }
    if !spec.milestones.is_empty() {
        let _ = writeln!(out, "Milestones:");
        for milestone in &spec.milestones {
            let status = if milestone.status.is_empty() { String::new() } else { format!(" [{}]", milestone.status) };
            let summary = milestone.summary.as_deref().map(|summary| format!(": {summary}")).unwrap_or_default();
            let _ = writeln!(out, "  {} {}{status}{summary}", milestone.id, milestone.title);
        }
    }
    if !spec.criteria.is_empty() {
        let _ = writeln!(out, "Criteria:");
        for criterion in &spec.criteria {
            let _ = writeln!(out, "{}", criterion_line(criterion));
        }
    }
    if !spec.body_md.trim().is_empty() {
        let _ = writeln!(out, "Body:\n{}", spec.body_md.trim_end());
    }
    if !spec.linked_tasks.is_empty() {
        let _ = writeln!(out, "Linked tasks:");
        for task in &spec.linked_tasks {
            let mut line = format!("  {}  {}", task.id, crate::render::state_word(task.state));
            if let Some(assignee) = &task.assignee {
                let _ = write!(line, "  {assignee}");
            }
            let _ = write!(line, "  {}", task.title);
            if let Some(outcome) = task.outcome {
                let _ = write!(line, "  (outcome {})", outcome.word());
            }
            if task.blocked_by_paused_spec {
                line.push_str("  [paused spec]");
            }
            let _ = writeln!(out, "{line}");
        }
    }
    if !spec.linked_memory.is_empty() {
        let _ = writeln!(out, "Linked memory:");
        for memory in &spec.linked_memory {
            let mut line = format!("  {}  {}/{}", memory.handle, memory.kind.word(), memory.topic.word());
            if let Some(verdict) = memory.verdict {
                let _ = write!(line, "  [{}]", verdict.word());
            }
            if let Some(attempt) = memory.attempt {
                let _ = write!(line, "  [{}]", attempt.word());
            }
            if let Some(summary) = memory.summary.as_deref().filter(|summary| !summary.trim().is_empty()) {
                let _ = write!(line, "  {}", summary.trim());
            }
            let _ = writeln!(out, "{line}");
        }
    }
    out
}

fn export_heading(bundle: &SpecExportBundle) -> String {
    format!("Exported {} spec(s) from {} ({} file(s))", bundle.spec_count, bundle.project_slug, bundle.files.len())
}

fn export_warnings(out: &mut String, bundle: &SpecExportBundle) {
    for warning in &bundle.warnings {
        let _ = writeln!(out, "Warning: {warning}");
    }
}

/// A portable export bundle with every file's contents, for a reader that keeps it (MCP, or the
/// command line with no `--out`).
pub fn render_spec_export(bundle: &SpecExportBundle) -> String {
    let mut out = format!("{}.\n", export_heading(bundle));
    export_warnings(&mut out, bundle);
    for file in &bundle.files {
        let _ = writeln!(out, "\n===== {} =====\n{}", file.path, file.content.trim_end());
    }
    out
}

/// A portable export bundle written under `dir` (`cf4 spec export --out <dir>`).
pub fn render_spec_export_written(bundle: &SpecExportBundle, dir: &Path) -> String {
    let mut out = format!("{} to {}:\n", export_heading(bundle), dir.display());
    for file in &bundle.files {
        let _ = writeln!(out, "  {}", file.path);
    }
    export_warnings(&mut out, bundle);
    out
}

/// The files an import leaves out, each with why, and what it warns of.
fn import_findings(out: &mut String, unsupported: &[SpecImportUnsupportedFile], warnings: &[String]) {
    if !unsupported.is_empty() {
        let _ = writeln!(out, "Unsupported files, not imported ({}):", unsupported.len());
        for file in unsupported {
            let _ = writeln!(out, "  - {}: {}", file.path, file.reason);
        }
    }
    if !warnings.is_empty() {
        let _ = writeln!(out, "Warnings:");
        for warning in warnings {
            let _ = writeln!(out, "  - {warning}");
        }
    }
}

/// A read-only import preview: each spec found and what importing does with it, then every file
/// it leaves out.
pub fn render_spec_import_preview(preview: &SpecImportPreview) -> String {
    let mut out = String::new();
    let validity = if preview.valid { "valid" } else { "invalid" };
    let _ = writeln!(
        out,
        "Import preview [{validity}] from {} ({} spec(s), {} file(s) scanned)",
        preview.source_label,
        preview.specs.len(),
        preview.total_files_scanned,
    );
    let history = if preview.skipped_private_history {
        "Private Board and CF4 Memory history is never imported: what the source holds of it is left out."
    } else {
        "Private Board and CF4 Memory history is never imported."
    };
    let _ = writeln!(out, "Nothing is imported yet, and the source files stay untouched. {history}");
    for spec in &preview.specs {
        let action = match (spec.will_import, spec.already_exists) {
            (false, _) => "skip",
            (true, true) => "overwrite",
            (true, false) => "import",
        };
        let _ = writeln!(
            out,
            "  [{action}] {} — {} ({}, {} criteria, {} milestones, source: {})",
            spec.slug,
            spec.title,
            spec.status.word(),
            spec.criteria_count,
            spec.milestones_count,
            spec.source_path,
        );
        if !spec.related_files.is_empty() {
            let _ = writeln!(out, "    related files: {}", spec.related_files.join(", "));
        }
        for warning in &spec.warnings {
            let _ = writeln!(out, "    warning: {warning}");
        }
    }
    import_findings(&mut out, &preview.unsupported_files, &preview.warnings);
    out
}

/// What an import did: the specs imported, overwritten and skipped, then every file it left out.
pub fn render_spec_import_apply(result: &SpecImportResult) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Imported {} spec(s), overwritten {}, skipped {}.",
        result.imported_slugs.len(),
        result.overwritten_slugs.len(),
        result.skipped_slugs.len(),
    );
    for (what, slugs) in [
        ("Imported", &result.imported_slugs),
        ("Overwritten", &result.overwritten_slugs),
        ("Skipped", &result.skipped_slugs),
    ] {
        if !slugs.is_empty() {
            let _ = writeln!(out, "  {what}: {}", slugs.join(", "));
        }
    }
    let _ =
        writeln!(out, "The source files are left untouched, and no private Board or CF4 Memory history was imported.");
    import_findings(&mut out, &result.unsupported_files, &result.warnings);
    out
}

/// `reply` with what reading `--from` left out of the bundle the host was sent, so that every file
/// not imported is said, as text and as `--json` alike. Any other reply is as it came.
pub fn with_local_findings(
    mut reply: BoardReply,
    unsupported: Vec<SpecImportUnsupportedFile>,
    warnings: Vec<String>,
) -> BoardReply {
    let (found, said) = match &mut reply {
        BoardReply::NativeSpecImportPreview { preview } => {
            let local = u32::try_from(unsupported.len()).unwrap_or(u32::MAX);
            preview.total_files_scanned = preview.total_files_scanned.saturating_add(local);
            (&mut preview.unsupported_files, &mut preview.warnings)
        }
        BoardReply::NativeSpecImportApply { result } => (&mut result.unsupported_files, &mut result.warnings),
        _ => return reply,
    };
    found.extend(unsupported);
    found.sort_by(|a, b| a.path.cmp(&b.path));
    said.extend(warnings);
    reply
}

// ---------------------------------------------------------------------------------------------
// `cf4 spec import --from <dir|zip>`: a portable bundle read from disk, never changed.
// ---------------------------------------------------------------------------------------------

/// Folders read below the `--from` folder: no file read sits inside more than this many.
const MAX_DEPTH: usize = 6;
/// Files and folders read from `--from`, together; more refuses the whole import.
const MAX_ENTRIES: usize = 400;
/// The largest file read; a larger one is said, not imported.
const MAX_FILE_BYTES: u64 = 512 * 1024;
/// The bytes of every file read, together (a `.zip` unpacked); more refuses the whole import.
const MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024;

const SYMLINK: &str = "symbolic link is not imported";
const TOO_LARGE: &str = "file is larger than 512 KiB";
const UNREADABLE: &str = "file could not be read";
const NOT_A_ZIP: &str = "the file given to --from is not a .zip archive that can be read: nothing was imported";

/// A portable bundle read from `--from`, with each file left out of it and why (`[NS-05]`).
#[derive(Debug)]
pub struct LoadedImportSource {
    pub source: SpecImportSource,
    pub local_unsupported: Vec<SpecImportUnsupportedFile>,
    pub local_warnings: Vec<String>,
}

/// Reads `--from <dir|zip>`, `from` as given and `cwd` where a relative one starts, into a
/// [`SpecImportSource::PortableBundle`], opening nothing in it but to read. Every file the host is
/// not sent is in `local_unsupported`, but the operating system's own (`.DS_Store`, `Thumbs.db`),
/// which are only counted in `local_warnings`. A UTF-8 file goes whole; any other but Markdown goes
/// empty, for the host to name as unsupported. No name in `from` may be a link: not the source
/// (`linked`, `linked/`, `linked/.`) nor a folder on the way to it (`alias/specs`), for a source
/// reached through a link is read from somewhere else. Refusals are in fixed words.
pub fn read_import_source(cwd: &Path, from: &Path) -> Result<LoadedImportSource, String> {
    let (path, found) = unlinked_source(cwd, from)?;
    let mut bundle = BundleReader::default();
    if found.is_dir() {
        bundle.read_folder(&path, "", 0)?;
    } else if found.is_file() && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("zip")) {
        bundle.read_zip(&path)?;
    } else {
        return Err(
            "the import source given to --from must be a folder or a .zip archive: nothing was imported".to_owned()
        );
    }
    Ok(bundle.finish())
}

/// The path `from` names, from `cwd` when it is relative, and what is there: each name in `from`
/// looked at and none followed, refused when one is a link but the folders macOS links at the root
/// of the disk. `cwd`, where the command runs, is not looked at.
fn unlinked_source(cwd: &Path, from: &Path) -> Result<(PathBuf, std::fs::Metadata), String> {
    let unreadable =
        |e: std::io::Error| format!("the import source given to --from could not be read ({e}): nothing was imported");
    let mut path = if from.is_absolute() { PathBuf::new() } else { cwd.to_path_buf() };
    let mut parts = from.components().peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        if !matches!(part, Component::Normal(_)) {
            continue;
        }
        let found = std::fs::symlink_metadata(&path).map_err(unreadable)?;
        if found.file_type().is_symlink() && !is_macos_root_alias(&path) {
            return Err(if parts.peek().is_none() {
                "the import source given to --from is a symbolic link: nothing was imported"
            } else {
                "the import source given to --from is inside a symbolic link: nothing was imported"
            }
            .to_owned());
        }
    }
    let found = std::fs::symlink_metadata(&path).map_err(unreadable)?;
    Ok((path, found))
}

/// Whether `path` is one of the folders macOS links at the root of the disk (`/var`, `/tmp` and
/// `/etc`, each to `private/` and its own name): every temporary folder there is reached through one.
fn is_macos_root_alias(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    cfg!(target_os = "macos")
        && path.parent() == Some(Path::new("/"))
        && matches!(name, "var" | "tmp" | "etc")
        && std::fs::read_link(path).is_ok_and(|target| target == Path::new("private").join(name))
}

/// Names the operating system leaves in folders, never imported nor said one by one.
fn is_os_junk(name: &str) -> bool {
    matches!(name, ".DS_Store" | "Thumbs.db")
}

fn is_markdown(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

/// A name Windows keeps for a device (`CON`, `nul.md`, `com1.txt`), whatever follows its first dot.
fn windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().to_ascii_uppercase();
    match stem.as_bytes() {
        b"CON" | b"PRN" | b"AUX" | b"NUL" => true,
        [b'C', b'O', b'M', digit] | [b'L', b'P', b'T', digit] => (b'1'..=b'9').contains(digit),
        _ => false,
    }
}

/// A file's path in the bundle, as given (a leading `./` dropped): plain and relative, no name
/// Windows keeps, inside at most [`MAX_DEPTH`] folders. Why not, when it is not.
fn bundle_path(raw: &str) -> Result<String, &'static str> {
    let mut path = raw;
    while let Some(rest) = path.strip_prefix("./") {
        path = rest;
    }
    if export_path(path).is_none() {
        return Err("path is not a plain relative path (absolute, a drive, a backslash, `..` or a control character)");
    }
    if path.split('/').any(windows_reserved) {
        return Err("path uses a name Windows reserves (CON, PRN, AUX, NUL, COM1-9, LPT1-9)");
    }
    if path.split('/').count() > MAX_DEPTH + 1 {
        return Err("file is inside more than 6 nested folders");
    }
    Ok(path.to_owned())
}

/// `path` as it can be shown: each control character is `\u{FFFD}`, so a name never moves the terminal.
fn shown_path(path: &str) -> String {
    path.chars().map(|c| if c.is_control() { char::REPLACEMENT_CHARACTER } else { c }).collect()
}

/// What one record of a `.zip` archive's central directory says of its entry, as written.
struct CentralRecord<'a> {
    /// Where the record starts in the archive: how [`zip::ZipArchive`]'s entry for it is found.
    at: u64,
    name: &'a [u8],
    encrypted: bool,
    /// A link by the Unix mode in its external attributes, whatever system the archive says made it.
    symlink: bool,
    /// Whether it says it holds data, packed or unpacked.
    holds_data: bool,
}

fn le16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// How many records the central directory of the `.zip` archive `bytes` holds and where it is, as
/// its end record says; `None` when there is no end record, or the archive is on more disks than
/// one, needs ZIP64 (no bundle does) or has its directory end anywhere but where that record starts.
fn central_directory(bytes: &[u8]) -> Option<(usize, std::ops::Range<usize>)> {
    const END_LEN: usize = 22;
    let last = bytes.len().checked_sub(END_LEN)?;
    // The end record is the one its comment takes to the end of the file.
    let end = (last.saturating_sub(usize::from(u16::MAX))..=last).rev().find(|&at| {
        bytes[at..].starts_with(b"PK\x05\x06")
            && le16(bytes, at + 20).is_some_and(|comment| at + END_LEN + usize::from(comment) == bytes.len())
    })?;
    let (disk, directory_disk) = (le16(bytes, end + 4)?, le16(bytes, end + 6)?);
    let (on_this_disk, count) = (le16(bytes, end + 8)?, le16(bytes, end + 10)?);
    let size = usize::try_from(le32(bytes, end + 12)?).ok()?;
    let start = usize::try_from(le32(bytes, end + 16)?).ok()?;
    (disk == 0 && directory_disk == 0 && on_this_disk == count && start.checked_add(size)? == end)
        .then_some((usize::from(count), start..end))
}

/// The `count` records of the central directory at `directory` in the `.zip` archive `bytes`;
/// `None` when they do not fill it exactly or one needs ZIP64.
fn central_records(bytes: &[u8], count: usize, directory: std::ops::Range<usize>) -> Option<Vec<CentralRecord<'_>>> {
    const RECORD_LEN: usize = 46;
    let mut records = Vec::with_capacity(count);
    let mut at = directory.start;
    for _ in 0..count {
        if !bytes.get(at..)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        let (packed, unpacked) = (le32(bytes, at + 20)?, le32(bytes, at + 24)?);
        if packed == u32::MAX || unpacked == u32::MAX || le32(bytes, at + 42)? == u32::MAX {
            return None;
        }
        let name_len = usize::from(le16(bytes, at + 28)?);
        let others_len = usize::from(le16(bytes, at + 30)?) + usize::from(le16(bytes, at + 32)?);
        let mode = le32(bytes, at + 38)? >> 16;
        records.push(CentralRecord {
            at: u64::try_from(at).ok()?,
            name: bytes.get(at + RECORD_LEN..at + RECORD_LEN + name_len)?,
            encrypted: le16(bytes, at + 8)? & 1 != 0,
            symlink: mode & 0o170_000 == 0o120_000,
            holds_data: packed > 0 || unpacked > 0,
        });
        at += RECORD_LEN + name_len + others_len;
    }
    (at == directory.end).then_some(records)
}

/// One import source read so far: what goes to the host, and what does not and why.
#[derive(Default)]
struct BundleReader {
    files: Vec<SpecExportFile>,
    unsupported: Vec<SpecImportUnsupportedFile>,
    entries: usize,
    total_bytes: u64,
    os_junk: usize,
}

impl BundleReader {
    /// `count` more files and folders; past [`MAX_ENTRIES`], the import is refused.
    fn count_entries(&mut self, count: usize) -> Result<(), String> {
        self.entries += count;
        if self.entries > MAX_ENTRIES {
            return Err(format!(
                "the import source given to --from holds more than {MAX_ENTRIES} files and folders: nothing was \
                 imported"
            ));
        }
        Ok(())
    }

    fn unsupported(&mut self, path: &str, reason: &str) {
        self.unsupported.push(SpecImportUnsupportedFile { path: shown_path(path), reason: reason.to_owned() });
    }

    /// A file's bytes, read through [`MAX_FILE_BYTES`] and one more, and whether the read went to
    /// its end: every byte read counts toward [`MAX_TOTAL_BYTES`], whatever becomes of the file. Sent
    /// whole when UTF-8, sent empty for the host to name when not and not Markdown; said otherwise.
    fn take(&mut self, path: String, bytes: Vec<u8>, read: Result<(), &'static str>) -> Result<(), String> {
        self.total_bytes += bytes.len() as u64;
        if self.total_bytes > MAX_TOTAL_BYTES {
            return Err(
                "the import source given to --from holds more than 16 MiB of files: nothing was imported".to_owned()
            );
        }
        if let Err(why) = read {
            self.unsupported(&path, why);
            return Ok(());
        }
        if bytes.len() as u64 > MAX_FILE_BYTES {
            self.unsupported(&path, TOO_LARGE);
            return Ok(());
        }
        if is_markdown(&path) && bytes.contains(&0) {
            self.unsupported(&path, "Markdown file contains binary NUL bytes");
            return Ok(());
        }
        match String::from_utf8(bytes) {
            Ok(content) => self.files.push(SpecExportFile { path, content }),
            Err(_) if is_markdown(&path) => self.unsupported(&path, "Markdown file is not UTF-8 text"),
            Err(_) => self.files.push(SpecExportFile { path, content: String::new() }),
        }
        Ok(())
    }

    /// The files of `folder`, `prefix` its path in the bundle and `depth` the folders it is
    /// inside; links and anything but files and folders are said, never followed nor opened.
    fn read_folder(&mut self, folder: &Path, prefix: &str, depth: usize) -> Result<(), String> {
        let listed = std::fs::read_dir(folder).and_then(|entries| entries.collect::<Result<Vec<_>, _>>());
        let mut entries = match listed {
            Ok(entries) => entries,
            Err(e) if prefix.is_empty() => {
                return Err(format!("the folder given to --from could not be listed ({e}): nothing was imported"))
            }
            Err(_) => {
                self.unsupported(&format!("{prefix}/"), "folder could not be listed");
                return Ok(());
            }
        };
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            self.count_entries(1)?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                let lossy = name.to_string_lossy();
                let path = if prefix.is_empty() { lossy.into_owned() } else { format!("{prefix}/{lossy}") };
                self.unsupported(&path, "file name is not UTF-8");
                continue;
            };
            if is_os_junk(name) {
                self.os_junk += 1;
                continue;
            }
            let path = if prefix.is_empty() { name.to_owned() } else { format!("{prefix}/{name}") };
            let Ok(found) = std::fs::symlink_metadata(entry.path()) else {
                self.unsupported(&path, UNREADABLE);
                continue;
            };
            if found.file_type().is_symlink() {
                self.unsupported(&path, SYMLINK);
            } else if found.is_dir() && depth == MAX_DEPTH {
                self.unsupported(&format!("{path}/"), "folder is nested more than 6 deep and is not read");
            } else if found.is_dir() {
                self.read_folder(&entry.path(), &path, depth + 1)?;
            } else if !found.is_file() {
                self.unsupported(&path, "not a regular file");
            } else if let Err(why) = bundle_path(&path) {
                self.unsupported(&path, why);
            } else if found.len() > MAX_FILE_BYTES {
                self.unsupported(&path, TOO_LARGE);
            } else {
                let mut bytes = Vec::new();
                let read = std::fs::File::open(entry.path())
                    .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes));
                self.take(path, bytes, read.map(drop).map_err(|_| UNREADABLE))?;
            }
        }
        Ok(())
    }

    /// The files of the `.zip` archive at `path`, stored or deflated. The archive is read whole (at
    /// most 16 MiB) and its central directory looked at record by record before anything is
    /// unpacked: every record counts toward [`MAX_ENTRIES`], a path named more than once is
    /// unpacked from no copy, and a link (whatever system the archive says made it), an encrypted
    /// entry, a folder named outside the bundle or holding data, or a file named outside it is said,
    /// not unpacked. Each file is read through [`MAX_FILE_BYTES`] and one more, whatever its header
    /// says, and every byte unpacked counts toward [`MAX_TOTAL_BYTES`].
    fn read_zip(&mut self, path: &Path) -> Result<(), String> {
        let mut archive_bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(MAX_TOTAL_BYTES + 1).read_to_end(&mut archive_bytes))
            .map_err(|_| NOT_A_ZIP.to_owned())?;
        if archive_bytes.len() as u64 > MAX_TOTAL_BYTES {
            return Err("the .zip archive given to --from is larger than 16 MiB: nothing was imported".to_owned());
        }
        let (count, directory) = central_directory(&archive_bytes).ok_or(NOT_A_ZIP)?;
        self.count_entries(count)?;
        let records = central_records(&archive_bytes, count, directory.clone()).ok_or(NOT_A_ZIP)?;

        // The files to unpack, and how many records name each path.
        let mut wanted = Vec::new();
        let mut named = HashMap::<String, usize>::new();
        for record in records {
            let Ok(name) = std::str::from_utf8(record.name) else {
                self.unsupported(&String::from_utf8_lossy(record.name), "file name is not UTF-8");
                continue;
            };
            if let Some(folder) = name.strip_suffix('/') {
                // A folder holds nothing of its own: each of its files is an entry too.
                match bundle_path(folder) {
                    Err(why) => self.unsupported(name, why),
                    Ok(_) if record.holds_data => {
                        self.unsupported(name, "directory entry unexpectedly contains file data");
                    }
                    Ok(_) => {}
                }
                continue;
            }
            if name.rsplit('/').next().is_some_and(is_os_junk) {
                self.os_junk += 1;
                continue;
            }
            let path = match bundle_path(name) {
                Ok(path) => path,
                Err(why) => {
                    self.unsupported(name, why);
                    continue;
                }
            };
            *named.entry(path.clone()).or_default() += 1;
            if record.symlink {
                self.unsupported(&path, SYMLINK);
            } else if record.encrypted {
                self.unsupported(&path, "encrypted file is not imported");
            } else {
                wanted.push((path, record.at));
            }
        }

        // Unpacked from the central directory looked at above, each entry found by where its record is.
        let mut archive =
            zip::ZipArchive::new(std::io::Cursor::new(&archive_bytes[..])).map_err(|_| NOT_A_ZIP.to_owned())?;
        if archive.offset() != 0 || archive.central_directory_start() != directory.start as u64 {
            return Err(NOT_A_ZIP.to_owned());
        }
        let index_of: HashMap<u64, usize> = (0..archive.len())
            .filter_map(|index| Some((archive.by_index_raw(index).ok()?.central_header_start(), index)))
            .collect();
        for (path, at) in wanted {
            match named.remove(&path) {
                Some(1) => {}
                Some(_) => {
                    self.unsupported(&path, "the archive names this file more than once");
                    continue;
                }
                // Another copy of a path named more than once, said already.
                None => continue,
            }
            let mut bytes = Vec::new();
            let read = match index_of.get(&at).map(|&index| archive.by_index(index)) {
                Some(Ok(entry)) => {
                    entry.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes).map(drop).map_err(|_| UNREADABLE)
                }
                Some(Err(zip::result::ZipError::UnsupportedArchive(_))) => Err("compression method is not supported"),
                Some(Err(_)) | None => Err(UNREADABLE),
            };
            self.take(path, bytes, read)?;
        }
        Ok(())
    }

    fn finish(mut self) -> LoadedImportSource {
        self.files.sort_by(|a, b| a.path.cmp(&b.path));
        self.unsupported.sort_by(|a, b| a.path.cmp(&b.path));
        let local_warnings = (self.os_junk > 0)
            .then(|| {
                format!(
                    "{} operating-system file(s) (.DS_Store, Thumbs.db) in the source are not imported",
                    self.os_junk
                )
            })
            .into_iter()
            .collect();
        LoadedImportSource {
            source: SpecImportSource::PortableBundle { files: self.files },
            local_unsupported: self.unsupported,
            local_warnings,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// `cf4 spec export --out <dir>`.
// ---------------------------------------------------------------------------------------------

/// `path` as a plain relative path: `/`-separated names, none empty, `.` or `..`; no leading
/// `/`, backslash, colon (drive letter or stream) or control character.
fn export_path(path: &str) -> Option<PathBuf> {
    if path.starts_with('/') || path.contains(['\\', ':']) || path.chars().any(char::is_control) {
        return None;
    }
    let mut relative = PathBuf::new();
    for name in path.split('/') {
        if name.is_empty() || name == "." || name == ".." {
            return None;
        }
        relative.push(name);
    }
    Some(relative)
}

/// Normalizes trailing separators and trailing/inner `.` segments from an `--out` or `--from`
/// root so `std::fs::symlink_metadata` inspects the link entry itself (e.g. `linked/` and
/// `linked/.` both normalize to `linked` instead of following the symlink on POSIX).
fn normalize_root(dir: &Path) -> PathBuf {
    if dir.as_os_str().is_empty() {
        return PathBuf::new();
    }
    dir.components().collect()
}

/// Whether a folder is at `path`, the name itself never followed if it is a link: `Ok(false)`
/// when nothing is there; why not, when something else is.
fn folder_at(path: &Path) -> Result<bool, &'static str> {
    match std::fs::symlink_metadata(path) {
        Ok(found) if found.file_type().is_symlink() => Err("is a link"),
        Ok(found) if found.is_dir() => Ok(true),
        Ok(_) => Err("is a file, not a folder"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err("could not be read"),
    }
}

/// The folders under `dir` on the way to `relative`, outermost first.
fn folders_to(dir: &Path, relative: &Path) -> Vec<PathBuf> {
    let mut at = dir.to_path_buf();
    let names = relative.parent().into_iter().flat_map(Path::components);
    names
        .map(|name| {
            at.push(name);
            at.clone()
        })
        .collect()
}

/// Writes every file of `bundle` under `dir`, making the folders it needs, and never over
/// anything already there. Everything is checked before anything is written: every path is
/// plain and relative, each named once and none inside another (letter case aside); `dir` and
/// every folder on the way to a file is a folder, not a link or a file; and no file is there
/// yet, not even a link. Each
/// folder is checked again just before it is used, and each file is created new (`create_new`,
/// which never follows a link at its name). The host's paths are never repeated in what is said.
pub fn write_export(bundle: &SpecExportBundle, dir: &Path) -> Result<(), String> {
    let dir = normalize_root(dir);
    let root = |why| format!("the folder given to --out {why}: nothing was written");
    if dir.as_os_str().is_empty() {
        return Err(root("is empty"));
    }
    let mut seen = HashSet::new();
    let mut targets = Vec::with_capacity(bundle.files.len());
    for (at, file) in bundle.files.iter().enumerate() {
        let number = at + 1;
        let relative = export_path(&file.path).ok_or_else(|| {
            format!(
                "the export's file {number} is not a plain relative path (absolute, a drive, a backslash, `.` or \
                 `..`): nothing was written"
            )
        })?;
        if !seen.insert(file.path.to_lowercase()) {
            return Err(format!("the export names its file {number} twice: nothing was written"));
        }
        targets.push((number, relative, file.content.as_bytes()));
    }
    for (at, file) in bundle.files.iter().enumerate() {
        let path = file.path.to_lowercase();
        if path.match_indices('/').any(|(end, _)| seen.contains(&path[..end])) {
            return Err(format!(
                "the export's file {} would be written inside another of its files: nothing was written",
                at + 1
            ));
        }
    }
    folder_at(&dir).map_err(root)?;
    for (number, relative, _) in &targets {
        for folder in folders_to(&dir, relative) {
            folder_at(&folder).map_err(|why| {
                format!("a folder on the way to the export's file {number} {why}: nothing was written")
            })?;
        }
        match std::fs::symlink_metadata(dir.join(relative)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(format!("the export's file {number} could not be checked: nothing was written")),
            Ok(_) => {
                return Err(format!(
                    "refusing to overwrite existing file at export destination (the export's file {number}); pass \
                     a fresh empty directory to --out. Nothing was written"
                ))
            }
        }
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not create the folder given to --out: {e}"))?;
    if !folder_at(&dir).map_err(root)? {
        return Err(root("is gone"));
    }
    for (number, relative, content) in targets {
        let failed = |e: &dyn std::fmt::Display| {
            format!("could not write the export's file {number} ({e}); the files before it were written")
        };
        for folder in folders_to(&dir, &relative) {
            if !folder_at(&folder).map_err(|why| failed(&format!("a folder on the way {why}")))? {
                std::fs::create_dir(&folder).map_err(|e| failed(&e))?;
            }
        }
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(&relative))
            .map_err(|e| failed(&e))?;
        file.write_all(content).map_err(|e| failed(&e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use cf_proto::{
        BrowserAction, BrowserDiagnosticKind, BrowserTarget, MemoryAttempt, MemoryBasis, MemoryKind, MemoryLimitation,
        MemoryTopic, MemoryVerdict, SpecExportFile, SpecImportItemPreview, SpecLinkedMemoryView, SpecLinkedTaskView,
        TaskOutcome, TaskState,
    };

    use super::*;

    fn criterion(seq: u32, text: &str, accepted: bool, needs_recheck: bool) -> SpecCriterionView {
        SpecCriterionView {
            seq,
            text: text.to_owned(),
            accepted,
            accepted_by: accepted.then(|| "chief".to_owned()),
            accepted_at_ms: accepted.then_some(10),
            needs_recheck,
            updated_at_ms: 10,
        }
    }

    /// A spec with something in every field.
    fn full_view() -> NativeSpecView {
        NativeSpecView {
            slug: "native-specs".into(),
            title: "Native Specs".into(),
            status: NativeSpecStatus::Paused,
            priority: NativeSpecPriority::High,
            objective: "Host-stored specs".into(),
            body_md: "## Design\n\n```mermaid\ngraph TD; A-->B\n```\n".into(),
            milestones: vec![SpecMilestoneView {
                id: "m1".into(),
                title: "Schema".into(),
                status: "done".into(),
                summary: Some("Layout 46".into()),
            }],
            criteria: vec![
                criterion(1, "Isolated per project", true, false),
                criterion(2, "Blind views stay neutral", true, true),
                criterion(3, "Export is portable", false, false),
            ],
            linked_tasks: vec![SpecLinkedTaskView {
                id: "T-7".into(),
                title: "Build the guard".into(),
                state: TaskState::Queued,
                assignee: Some("w1".into()),
                outcome: Some(TaskOutcome::Partial),
                blocked_by_paused_spec: true,
            }],
            linked_memory: vec![SpecLinkedMemoryView {
                handle: "M-4".into(),
                kind: MemoryKind::Verification,
                topic: MemoryTopic::Test,
                author: "w1".into(),
                author_role: "worker".into(),
                created_at_ms: 5,
                summary: Some("Guard suite passes".into()),
                basis: MemoryBasis::Observed,
                limitation: MemoryLimitation::NoneStated,
                verdict: Some(MemoryVerdict::Pass),
                attempt: Some(MemoryAttempt::Succeeded),
            }],
            progress: SpecProgressView {
                criteria_total: 3,
                criteria_accepted: 1,
                criteria_recheck: 1,
                tasks_total: 5,
                tasks_finished: 2,
                tasks_active: 1,
                tasks_cancelled: 1,
            },
            created_at_ms: 1,
            updated_at_ms: 10,
            blind_projected: false,
        }
    }

    #[test]
    fn a_spec_is_shown_whole_with_its_criteria_links_and_derived_progress() {
        let shown = render_spec_view(&full_view());
        for says in [
            "native-specs — Native Specs [paused · high]\n",
            "Progress: 1/3 criteria accepted, 1 to recheck · 2/5 tasks finished, 1 active, 1 cancelled\n",
            "Objective: Host-stored specs\n",
            "Milestones:\n  m1 Schema [done]: Layout 46\n",
            "  [x] (1) Isolated per project  (accepted by chief)\n",
            "  [ ] (2) Blind views stay neutral  [recheck]  (accepted by chief before the change)\n",
            "  [ ] (3) Export is portable\n",
            "Body:\n## Design\n\n```mermaid\ngraph TD; A-->B\n```\n",
            "Linked tasks:\n  T-7  queued  w1  Build the guard  (outcome partial)  [paused spec]\n",
            "Linked memory:\n  M-4  verification/test  [pass]  [succeeded]  Guard suite passes\n",
        ] {
            assert!(shown.contains(says), "missing {says:?} in:\n{shown}");
        }
    }

    #[test]
    fn a_blind_view_shows_only_the_neutral_objective_and_criteria() {
        // Whatever reaches it, a blind view says nothing but its slug, title, objective and criteria.
        let shown = render_spec_view(&NativeSpecView { blind_projected: true, ..full_view() });
        assert_eq!(
            shown,
            "native-specs — Native Specs\nObjective: Host-stored specs\nCriteria:\n  (1) Isolated per project\n  \
             (2) Blind views stay neutral\n  (3) Export is portable\n"
        );
        for never in [
            "paused",
            "high",
            "Progress",
            "accepted",
            "chief",
            "recheck",
            "[x]",
            "T-7",
            "w1",
            "M-4",
            "Milestones",
            "Design",
        ] {
            assert!(!shown.contains(never), "blind view leaks {never:?}:\n{shown}");
        }
    }

    #[test]
    fn the_list_says_each_specs_progress_in_one_line() {
        assert_eq!(render_specs_list(&[]), "No specs in this project.\n");
        let view = full_view();
        let summary = NativeSpecSummary {
            slug: view.slug,
            title: view.title,
            status: NativeSpecStatus::Active,
            priority: NativeSpecPriority::Low,
            objective: view.objective,
            progress: SpecProgressView {
                criteria_total: 2,
                criteria_accepted: 2,
                tasks_total: 1,
                ..Default::default()
            },
            created_at_ms: 1,
            updated_at_ms: 2,
        };
        assert_eq!(
            render_specs_list(&[summary]),
            "native-specs  [active · low]  Native Specs  (2/2 criteria accepted · 0/1 tasks finished)\n"
        );
    }

    #[test]
    fn criteria_and_milestones_read_their_numbers_and_keep_their_colons() {
        let read = |raw: &str| criterion_of(raw).unwrap();
        assert_eq!(read("2: Ships offline"), SpecCriterionInput { seq: Some(2), text: "Ships offline".into() });
        assert_eq!(read("Ratio 3:1 holds"), SpecCriterionInput { seq: None, text: "Ratio 3:1 holds".into() });
        assert_eq!(read("Note: keep it"), SpecCriterionInput { seq: None, text: "Note: keep it".into() });
        assert_eq!(read("4:a:b"), SpecCriterionInput { seq: Some(4), text: "a:b".into() });
        assert_eq!(read(":leading colon"), SpecCriterionInput { seq: None, text: ":leading colon".into() });
        // A prefix that is not a positive number is text: zero, too large, or signed.
        for text in ["0:zero", "99999999999:overflow", "+3:signed"] {
            assert_eq!(read(text), SpecCriterionInput { seq: None, text: text.into() });
        }
        for bad in ["2:", " 2 :  ", "  "] {
            assert!(criterion_of(bad).is_err(), "{bad:?}");
        }
        assert!(distinct_criteria(vec![read("1:a"), read("b"), read("1:c")]).is_err());
        assert_eq!(distinct_criteria(vec![read("1:a"), read("b"), read("c")]).unwrap().len(), 3);

        assert_eq!(
            milestone_of("m2:Export:in-progress:Bundle: links kept").unwrap(),
            SpecMilestoneView {
                id: "m2".into(),
                title: "Export".into(),
                status: "in-progress".into(),
                summary: Some("Bundle: links kept".into()),
            }
        );
        assert_eq!(
            milestone_of("m1:Schema").unwrap(),
            SpecMilestoneView { id: "m1".into(), title: "Schema".into(), status: String::new(), summary: None }
        );
        assert!(milestone_of("m1").unwrap_err().contains("<id>:<title>"));
        assert!(milestone_of(":Title").is_err());

        assert_eq!(seqs_of("1,3").unwrap(), vec![1, 3]);
        assert!(seqs_of("1,,3").is_err() && seqs_of("0").is_err());
        assert_eq!(task_id_of("t-12").unwrap(), "T-12");
        assert_eq!(memory_handle_of("M-3").unwrap(), "M-3");
        assert!(task_id_of("M-3").is_err() && memory_handle_of("T-3").is_err());
    }

    /// `T-1819`: a list is read whole, each item once where it first comes; one empty item, or one
    /// that does not read, refuses all of it without repeating it.
    #[test]
    fn a_list_reads_each_item_once_in_order_or_not_at_all() {
        assert_eq!(seqs_of(" 3, 1 ,3,2").unwrap(), vec![3, 1, 2]);
        assert_eq!(list_of("t-1,T-2,1", task_id_of).unwrap(), ["T-1", "T-2"]);
        assert_eq!(list_of("m-4", memory_handle_of).unwrap(), ["M-4"]);
        for (raw, says) in [
            ("", "none of them empty"),
            (",", "none of them empty"),
            ("1, ,2", "none of them empty"),
            ("2,", "none of them empty"),
            ("1,PRIVATE_CANARY", "positive integer"),
        ] {
            let refused = seqs_of(raw).unwrap_err();
            assert!(refused.contains(says) && !refused.contains("PRIVATE_CANARY"), "{raw:?}: {refused}");
        }
        assert!(list_of("T-1,M-2", task_id_of).is_err());
    }

    /// `T-1819`: a change is said in two lines, what it did and the progress since, never the body;
    /// several calls of one kind name their items together.
    #[test]
    fn a_change_is_said_in_two_lines_never_with_the_body() {
        let spec = full_view();
        let slug = || "native-specs".to_owned();
        let accept = |seq, accepted| BoardCall::NativeSpecCriterionAccept { slug: slug(), seq, accepted };
        let task = |id: &str| id.to_owned();
        let progress = "Progress: 1/3 criteria accepted, 1 to recheck · 2/5 tasks finished, 1 active, 1 cancelled\n";
        for (calls, change) in [
            (
                vec![BoardCall::NativeSpecCreate {
                    slug: slug(),
                    title: "Native Specs".into(),
                    priority: NativeSpecPriority::High,
                    objective: String::new(),
                    body_md: String::new(),
                    milestones: Vec::new(),
                    criteria: Vec::new(),
                }],
                "created",
            ),
            (
                vec![BoardCall::NativeSpecUpdate {
                    slug: slug(),
                    title: None,
                    priority: None,
                    objective: Some("x".into()),
                    body_md: None,
                    milestones: None,
                    criteria: None,
                    recheck_seqs: Vec::new(),
                }],
                "updated",
            ),
            (vec![BoardCall::NativeSpecSetStatus { slug: slug(), status: NativeSpecStatus::Paused }], "paused"),
            (vec![BoardCall::NativeSpecSetStatus { slug: slug(), status: NativeSpecStatus::Active }], "resumed"),
            (
                vec![BoardCall::NativeSpecSetStatus { slug: slug(), status: NativeSpecStatus::Completed }],
                "status completed",
            ),
            (vec![accept(4, true)], "accepted criterion (4)"),
            (vec![accept(4, false)], "withdrew criterion (4)"),
            (vec![accept(1, true), accept(3, true)], "accepted criteria (1), (3)"),
            (vec![BoardCall::NativeSpecLinkTask { slug: slug(), task_id: task("T-1807") }], "linked T-1807"),
            (
                vec![
                    BoardCall::NativeSpecUnlinkTask { slug: slug(), task_id: task("T-1") },
                    BoardCall::NativeSpecUnlinkTask { slug: slug(), task_id: task("T-2") },
                ],
                "unlinked T-1, T-2",
            ),
            (vec![BoardCall::NativeSpecLinkMemory { slug: slug(), handle: "M-12".into() }], "linked M-12"),
            (vec![BoardCall::NativeSpecUnlinkMemory { slug: slug(), handle: "M-12".into() }], "unlinked M-12"),
        ] {
            let said = render_spec_change(&calls, &spec);
            assert_eq!(said, format!("native-specs [paused · high] — {change}\n{progress}"), "{calls:?}");
        }
    }

    /// `T-1819`: a list stopped by the host says where, why, what was applied and what was not tried.
    #[test]
    fn a_stopped_list_says_what_was_applied_and_what_was_not_tried() {
        let link = |id: &str| BoardCall::NativeSpecLinkTask { slug: "s".into(), task_id: id.into() };
        let calls = [link("T-1"), link("T-9"), link("T-2"), link("T-3")];
        assert_eq!(
            batch_stopped(&calls, 1, "no task T-9 in this project."),
            "stopped at T-9: no task T-9 in this project. Already applied: T-1. Not tried: T-2, T-3."
        );
        assert_eq!(
            batch_stopped(&calls, 0, "refused"),
            "stopped at T-1: refused. Already applied: none. Not tried: T-9, T-2, T-3."
        );
        assert_eq!(batch_stopped(&calls, 3, "refused"), "stopped at T-3: refused. Already applied: T-1, T-9, T-2.");
    }

    #[test]
    fn an_export_is_written_only_when_every_path_is_plain_and_relative() {
        let bundle = |paths: &[&str]| SpecExportBundle {
            project_slug: "demo".into(),
            exported_at_ms: 10,
            spec_count: 1,
            files: paths
                .iter()
                .map(|path| SpecExportFile { path: (*path).to_owned(), content: format!("# {path}\n") })
                .collect(),
            warnings: vec!["One attachment is not exported".into()],
        };
        let good = bundle(&["native-specs/SPEC.md", "native-specs/reports/review.md"]);
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out");
        write_export(&good, &out).unwrap();
        assert_eq!(
            std::fs::read_to_string(out.join("native-specs/reports/review.md")).unwrap(),
            "# native-specs/reports/review.md\n"
        );
        let written = render_spec_export_written(&good, &out);
        assert!(written.starts_with("Exported 1 spec(s) from demo (2 file(s)) to "), "{written}");
        assert!(
            written.contains("  native-specs/SPEC.md\n") && written.contains("Warning: One attachment"),
            "{written}"
        );
        let returned = render_spec_export(&good);
        assert!(returned.contains("\n===== native-specs/SPEC.md =====\n# native-specs/SPEC.md\n"), "{returned}");

        for bad in [
            "../escape.md",
            "a/../../escape.md",
            "/etc/passwd",
            "C:/specs/x.md",
            "c:x.md",
            "a\\b.md",
            "./a.md",
            "a//b.md",
            "a/",
            "",
            "a\u{1b}[31m.md",
        ] {
            let dir = tmp.path().join("refused");
            let why = write_export(&bundle(&["fine.md", bad]), &dir).unwrap_err();
            assert!(why.contains("file 2") && why.contains("nothing was written"), "{bad:?}: {why}");
            assert!(!why.contains(bad) || bad.is_empty(), "{bad:?} echoed: {why}");
            assert!(!dir.exists(), "{bad:?} wrote something");
        }
        let why = write_export(&bundle(&["a/SPEC.md", "A/spec.md"]), &tmp.path().join("twice")).unwrap_err();
        assert!(why.contains("twice"), "{why}");
        for paths in [&["a", "a/b.md"][..], &["A/B/c.md", "a/b"]] {
            let inside = tmp.path().join("inside");
            let why = write_export(&bundle(paths), &inside).unwrap_err();
            assert!(why.contains("inside another of its files") && why.contains("nothing was written"), "{why}");
            assert!(!inside.exists(), "{paths:?} wrote something");
        }
    }

    /// `[T-1568 #3]`: an export never writes over a file, nor through a link, under `--out`; and
    /// when it refuses, it writes nothing at all.
    #[test]
    fn an_export_never_writes_over_or_through_what_is_already_there() {
        let bundle = SpecExportBundle {
            project_slug: "demo".into(),
            exported_at_ms: 10,
            spec_count: 2,
            files: ["INDEX.md", "alpha/SPEC.md", "beta/SPEC.md"]
                .iter()
                .map(|path| SpecExportFile { path: (*path).to_owned(), content: format!("# new {path}\n") })
                .collect(),
            warnings: Vec::new(),
        };
        let tmp = tempfile::tempdir().unwrap();
        let refused = |out: &Path, says: &str| {
            let why = write_export(&bundle, out).unwrap_err();
            assert!(why.contains(says) && why.to_lowercase().contains("nothing was written"), "{why}");
            assert!(!why.contains("SPEC.md") && !why.contains("INDEX.md"), "a path is repeated: {why}");
        };

        // An existing folder with other specs takes the export; one that has its files keeps them.
        let specs = tmp.path().join(".specs");
        std::fs::create_dir_all(specs.join("gamma")).unwrap();
        std::fs::write(specs.join("gamma/SPEC.md"), "gamma stays").unwrap();
        write_export(&bundle, &specs).unwrap();
        assert_eq!(std::fs::read_to_string(specs.join("beta/SPEC.md")).unwrap(), "# new beta/SPEC.md\n");
        assert_eq!(std::fs::read_to_string(specs.join("gamma/SPEC.md")).unwrap(), "gamma stays");
        let again = tmp.path().join("again");
        std::fs::create_dir_all(again.join("beta")).unwrap();
        std::fs::write(again.join("beta/SPEC.md"), b"hand-written \xff bytes").unwrap();
        refused(&again, "refusing to overwrite existing file at export destination (the export's file 3)");
        assert_eq!(std::fs::read(again.join("beta/SPEC.md")).unwrap(), b"hand-written \xff bytes");
        assert!(!again.join("INDEX.md").exists() && !again.join("alpha").exists(), "something was written");

        // A file where a folder goes, `--out` itself included.
        let file_in_way = tmp.path().join("file-in-way");
        std::fs::create_dir_all(&file_in_way).unwrap();
        std::fs::write(file_in_way.join("alpha"), "a file").unwrap();
        refused(&file_in_way, "a folder on the way to the export's file 2 is a file, not a folder");
        assert!(!file_in_way.join("INDEX.md").exists());
        refused(&file_in_way.join("alpha"), "the folder given to --out is a file, not a folder");

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let elsewhere = tmp.path().join("elsewhere");
            std::fs::create_dir_all(&elsewhere).unwrap();
            let untouched = |what: &str| {
                assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0, "{what} wrote through a link");
            };
            // `--out` is a link, including with trailing separator or `.` spellings (`linked-out/`, `linked-out/.`).
            let linked_out = tmp.path().join("linked-out");
            symlink(&elsewhere, &linked_out).unwrap();
            refused(&linked_out, "the folder given to --out is a link");
            let linked_out_slash = PathBuf::from(format!("{}/", linked_out.display()));
            refused(&linked_out_slash, "the folder given to --out is a link");
            let linked_out_dot = linked_out.join(".");
            refused(&linked_out_dot, "the folder given to --out is a link");
            let linked_out_dots = PathBuf::from(format!("{}/./.", linked_out.display()));
            refused(&linked_out_dots, "the folder given to --out is a link");
            untouched("a linked --out");
            // A folder on the way is a link.
            let linked_folder = tmp.path().join("linked-folder");
            std::fs::create_dir_all(&linked_folder).unwrap();
            symlink(&elsewhere, linked_folder.join("beta")).unwrap();
            refused(&linked_folder, "a folder on the way to the export's file 3 is a link");
            untouched("a linked folder");
            assert!(!linked_folder.join("INDEX.md").exists());
            // A file's own name is a link: to a file elsewhere, or to nothing yet.
            let target = tmp.path().join("target.md");
            std::fs::write(&target, "target stays").unwrap();
            for (name, points_at) in [("to-file", target.clone()), ("dangling", elsewhere.join("later.md"))] {
                let out = tmp.path().join(name);
                std::fs::create_dir_all(out.join("alpha")).unwrap();
                symlink(&points_at, out.join("alpha/SPEC.md")).unwrap();
                refused(&out, "refusing to overwrite existing file at export destination (the export's file 2)");
                assert!(!out.join("INDEX.md").exists());
            }
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "target stays");
            untouched("a dangling link");
        }
    }

    #[test]
    fn every_spec_call_needs_the_native_specs_capability() {
        let s = || "native-specs".to_owned();
        for call in [
            BoardCall::NativeSpecList { status: None },
            BoardCall::NativeSpecGet { slug: s() },
            BoardCall::NativeSpecExport { slug: None },
            BoardCall::NativeSpecCreate {
                slug: s(),
                title: s(),
                priority: NativeSpecPriority::Medium,
                objective: String::new(),
                body_md: String::new(),
                milestones: Vec::new(),
                criteria: Vec::new(),
            },
            BoardCall::NativeSpecUpdate {
                slug: s(),
                title: Some(s()),
                priority: None,
                objective: None,
                body_md: None,
                milestones: None,
                criteria: None,
                recheck_seqs: Vec::new(),
            },
            BoardCall::NativeSpecSetStatus { slug: s(), status: NativeSpecStatus::Paused },
            BoardCall::NativeSpecCriterionAccept { slug: s(), seq: 1, accepted: true },
            BoardCall::NativeSpecLinkTask { slug: s(), task_id: "T-1".into() },
            BoardCall::NativeSpecUnlinkTask { slug: s(), task_id: "T-1".into() },
            BoardCall::NativeSpecLinkMemory { slug: s(), handle: "M-1".into() },
            BoardCall::NativeSpecUnlinkMemory { slug: s(), handle: "M-1".into() },
        ] {
            let needs = crate::needs_of(&call);
            assert_eq!(needs.len(), 1, "{call:?}");
            assert_eq!(needs[0].capability, cf_proto::NATIVE_SPECS_CAPABILITY, "{call:?}");
        }

        let browser_needs =
            crate::needs_of(&BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect });
        assert_eq!(browser_needs.len(), 1);
        assert_eq!(browser_needs[0].capability, cf_proto::BROWSER_USE_CAPABILITY);
        let diag_needs = crate::needs_of(&BoardCall::BrowserDiagnose {
            target: BrowserTarget::Isolated,
            kind: BrowserDiagnosticKind::InternalTraceMetrics,
            url: None,
        });
        assert_eq!(diag_needs.len(), 1);
        assert_eq!(diag_needs[0].capability, cf_proto::BROWSER_USE_CAPABILITY);
    }

    // -----------------------------------------------------------------------------------------
    // `cf4 spec import --from <dir|zip>`.
    // -----------------------------------------------------------------------------------------

    /// Every entry under `dir`, links never followed, with a file's bytes: what a read must leave as
    /// it found it.
    fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()).collect();
        paths.sort();
        let mut found = Vec::new();
        for path in paths {
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                found.extend(snapshot(&path));
            } else if meta.is_file() {
                let bytes = std::fs::read(&path).unwrap();
                found.push((path, bytes));
            } else {
                found.push((path, Vec::new()));
            }
        }
        found
    }

    fn sent(loaded: &LoadedImportSource) -> Vec<(&str, &str)> {
        let SpecImportSource::PortableBundle { files } = &loaded.source else {
            panic!("not a bundle: {:?}", loaded.source);
        };
        files.iter().map(|file| (file.path.as_str(), file.content.as_str())).collect()
    }

    fn left_out(loaded: &LoadedImportSource) -> Vec<(&str, &str)> {
        loaded.local_unsupported.iter().map(|file| (file.path.as_str(), file.reason.as_str())).collect()
    }

    fn sorted<'a>(mut pairs: Vec<(&'a str, &'a str)>) -> Vec<(&'a str, &'a str)> {
        pairs.sort();
        pairs
    }

    const NOT_PLAIN: &str =
        "path is not a plain relative path (absolute, a drive, a backslash, `..` or a control character)";
    const RESERVED: &str = "path uses a name Windows reserves (CON, PRN, AUX, NUL, COM1-9, LPT1-9)";
    const NESTED: &str = "file is inside more than 6 nested folders";
    const NOT_UTF8_MD: &str = "Markdown file is not UTF-8 text";
    const NUL_MD: &str = "Markdown file contains binary NUL bytes";
    const NAMED_TWICE: &str = "the archive names this file more than once";
    const TOO_MUCH: &str = "the import source given to --from holds more than 16 MiB of files: nothing was imported";
    #[cfg(unix)]
    const LINKED: &str = "the import source given to --from is a symbolic link: nothing was imported";
    #[cfg(unix)]
    const INSIDE_LINK: &str = "the import source given to --from is inside a symbolic link: nothing was imported";
    const ONE_OS_FILE: &str = "1 operating-system file(s) (.DS_Store, Thumbs.db) in the source are not imported";

    fn write_file(root: &Path, path: &str, bytes: &[u8]) {
        let at = root.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, bytes).unwrap();
    }

    /// `[NS-05]`: a bundle folder is read whole and left as it was; Markdown, HTML and scripts go to
    /// the host as text, a binary attachment goes empty for the host to name, and every file left
    /// out here is said with why: none is dropped in silence.
    #[test]
    fn a_bundle_folder_is_read_untouched_and_says_every_file_it_leaves_out() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("export");
        for (path, bytes) in [
            ("INDEX.md", &b"# Index\n"[..]),
            ("alpha/SPEC.md", b"# Alpha\n"),
            ("alpha/view.html", b"<p>alpha</p>"),
            ("alpha/app.js", b"console.log(1)"),
            ("alpha/diagram.png", b"\x89PNG\r\n\x1a\n\xff\x00"),
            ("alpha/empty.md", b""),
            ("alpha/latin1.md", b"caf\xe9"),
            ("alpha/nul-byte.md", b"# Alpha\x00"),
            ("alpha/.DS_Store", b"\x00\x01"),
            ("a/b/c/d/e/f/ok.md", b"six folders deep"),
            ("a/b/c/d/e/f/g/deep.md", b"seven folders deep"),
        ] {
            write_file(&src, path, bytes);
        }
        write_file(&src, "alpha/big.md", &vec![b'a'; MAX_FILE_BYTES as usize + 1]);
        write_file(&src, "alpha/edge.md", &vec![b'e'; MAX_FILE_BYTES as usize]);
        let before = snapshot(&src);

        let loaded = read_import_source(tmp.path(), Path::new("export")).unwrap();
        let edge = "e".repeat(MAX_FILE_BYTES as usize);
        assert_eq!(
            sent(&loaded),
            [
                ("INDEX.md", "# Index\n"),
                ("a/b/c/d/e/f/ok.md", "six folders deep"),
                ("alpha/SPEC.md", "# Alpha\n"),
                ("alpha/app.js", "console.log(1)"),
                ("alpha/diagram.png", ""),
                ("alpha/edge.md", edge.as_str()),
                ("alpha/empty.md", ""),
                ("alpha/view.html", "<p>alpha</p>"),
            ]
        );
        assert_eq!(
            left_out(&loaded),
            [
                ("a/b/c/d/e/f/g/", "folder is nested more than 6 deep and is not read"),
                ("alpha/big.md", TOO_LARGE),
                ("alpha/latin1.md", NOT_UTF8_MD),
                ("alpha/nul-byte.md", NUL_MD),
            ]
        );
        assert_eq!(loaded.local_warnings, [ONE_OS_FILE]);
        assert_eq!(snapshot(&src), before, "reading the bundle changed it");
        // Given whole from anywhere, the same folder reads the same.
        assert_eq!(sent(&read_import_source(Path::new("/"), &src).unwrap()), sent(&loaded));

        // Past 400 files and folders, nothing is imported.
        let many = tmp.path().join("many");
        for at in 0..=MAX_ENTRIES {
            write_file(&many, &format!("f{at}.md"), b"x");
        }
        let why = read_import_source(tmp.path(), &many).unwrap_err();
        assert!(why.contains("more than 400 files and folders") && why.contains("nothing was imported"), "{why}");

        // A source that is no folder nor `.zip`, or nothing at all, is refused in fixed words.
        let canary = tmp.path().join("PRIVATE_CANARY");
        std::fs::create_dir_all(&canary).unwrap();
        std::fs::write(canary.join("notes.txt"), "text").unwrap();
        std::fs::write(canary.join("fake.zip"), "not a zip").unwrap();
        for (given, says) in [
            (canary.join("notes.txt"), "must be a folder or a .zip archive"),
            (canary.join("missing"), "could not be read"),
            (canary.join("fake.zip"), "is not a .zip archive that can be read"),
        ] {
            let why = read_import_source(tmp.path(), &given).unwrap_err();
            assert!(why.contains(says) && why.contains("nothing was imported"), "{why}");
            assert!(!why.contains("PRIVATE_CANARY"), "a path is repeated: {why}");
        }
    }

    /// `[NS-05]`: links are never followed, at `--from` itself (`linked/` and `linked/.` too) or
    /// inside it; a name the host cannot take, or anything but a file or folder, is said, not sent.
    #[cfg(unix)]
    #[test]
    fn a_bundle_folder_never_follows_a_link_and_says_each_name_it_cannot_send() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("export");
        write_file(&src, "alpha/SPEC.md", b"# Alpha\n");
        for name in ["con.md", "back\\slash.md", "colon:stream.md", "esc\u{1b}[31m.md"] {
            write_file(&src, &format!("alpha/{name}"), b"named oddly");
        }
        let outside = tmp.path().join("outside");
        write_file(&outside, "secret.md", b"# Outside\n");
        symlink(outside.join("secret.md"), src.join("alpha/link.md")).unwrap();
        symlink(&outside, src.join("alpha/linked-folder")).unwrap();
        // A socket: no file to read, and one that would block whoever opened it.
        let _socket = std::os::unix::net::UnixListener::bind(src.join("alpha/sock")).unwrap();
        let before = snapshot(&src);

        let loaded = read_import_source(tmp.path(), &src).unwrap();
        assert_eq!(sent(&loaded), [("alpha/SPEC.md", "# Alpha\n")]);
        assert_eq!(
            left_out(&loaded),
            sorted(vec![
                ("alpha/back\\slash.md", NOT_PLAIN),
                ("alpha/colon:stream.md", NOT_PLAIN),
                ("alpha/con.md", RESERVED),
                ("alpha/esc\u{FFFD}[31m.md", NOT_PLAIN),
                ("alpha/link.md", SYMLINK),
                ("alpha/linked-folder", SYMLINK),
                ("alpha/sock", "not a regular file"),
            ])
        );
        assert!(loaded.local_warnings.is_empty());
        assert_eq!(snapshot(&src), before, "reading the bundle changed it");
        assert!(
            loaded.local_unsupported.iter().all(|file| !file.path.contains('\u{1b}')),
            "a control character is shown"
        );

        // The source a link, however spelled, relative to where the command runs or whole.
        let linked = tmp.path().join("linked");
        symlink(&src, &linked).unwrap();
        let linked_zip = tmp.path().join("linked.zip");
        symlink(src.join("alpha/SPEC.md"), &linked_zip).unwrap();
        for spelled in [
            linked.clone(),
            PathBuf::from(format!("{}/", linked.display())),
            linked.join("."),
            PathBuf::from(format!("{}/./.", linked.display())),
            linked_zip,
            PathBuf::from("linked"),
            PathBuf::from("linked/"),
            PathBuf::from("linked/."),
            PathBuf::from("./linked"),
            PathBuf::from("linked.zip"),
        ] {
            assert_eq!(read_import_source(tmp.path(), &spelled).unwrap_err(), LINKED, "{spelled:?}");
        }

        // A folder on the way to the source a link: `alias/specs` reads what `alias` points to.
        let elsewhere = tmp.path().join("elsewhere");
        write_file(&elsewhere, "specs/alpha/SPEC.md", b"# Elsewhere\n");
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        put(&mut zip, "alpha/SPEC.md", b"# Elsewhere\n", zip::CompressionMethod::Stored);
        zip_at(&elsewhere, "bundle.zip", &zip.finish().unwrap().into_inner());
        symlink(&elsewhere, tmp.path().join("alias")).unwrap();
        for spelled in
            ["alias/specs", "alias/specs/", "alias/bundle.zip", "alias/specs/alpha", "./alias/../elsewhere/specs"]
        {
            for given in [PathBuf::from(spelled), tmp.path().join(spelled)] {
                assert_eq!(read_import_source(tmp.path(), &given).unwrap_err(), INSIDE_LINK, "{given:?}");
            }
        }
        // Reached without the link, the same sources read.
        for spelled in ["elsewhere/specs", "elsewhere/bundle.zip"] {
            for given in [PathBuf::from(spelled), tmp.path().join(spelled)] {
                let loaded = read_import_source(tmp.path(), &given).unwrap();
                assert_eq!(sent(&loaded), [("alpha/SPEC.md", "# Elsewhere\n")], "{given:?}");
            }
        }
    }

    type ZipBuilder = zip::ZipWriter<std::io::Cursor<Vec<u8>>>;

    fn put(zip: &mut ZipBuilder, name: &str, bytes: &[u8], method: zip::CompressionMethod) {
        use std::io::Write as _;
        zip.start_file(name, zip::write::SimpleFileOptions::default().compression_method(method)).unwrap();
        zip.write_all(bytes).unwrap();
    }

    /// Where the fields of a local or central header are, from its signature on.
    struct Header {
        flags: usize,
        name: usize,
        central: bool,
    }

    /// Changes each header, local and central, of the entries whose names `named` picks in a
    /// finished archive: what no writer would write, as a hostile archive might. How many it changed.
    fn patch_headers(archive: &mut [u8], named: impl Fn(&[u8]) -> bool, patch: impl Fn(&mut [u8], &Header)) -> usize {
        let read_u16 = |bytes: &[u8], at: usize| usize::from(u16::from_le_bytes([bytes[at], bytes[at + 1]]));
        let mut patched = 0;
        for at in 0..archive.len().saturating_sub(46) {
            let (name_len_at, header) = match &archive[at..at + 4] {
                b"PK\x03\x04" => (26, Header { flags: 6, name: 30, central: false }),
                b"PK\x01\x02" => (28, Header { flags: 8, name: 46, central: true }),
                _ => continue,
            };
            let len = read_u16(archive, at + name_len_at);
            if archive.get(at + header.name..at + header.name + len).is_some_and(&named) {
                patch(&mut archive[at..], &header);
                patched += 1;
            }
        }
        patched
    }

    /// [`patch_headers`] for the one entry `name`.
    fn patch_entry(archive: &mut [u8], name: &str, patch: impl Fn(&mut [u8], &Header)) {
        let patched = patch_headers(archive, |found| found == name.as_bytes(), patch);
        assert_eq!(patched, 2, "{name}: its local and central headers");
    }

    /// Names the entry `from` `to`, of the same length, in both its headers: a name no writer
    /// would take, such as one the archive holds already.
    fn rename_entry(archive: &mut [u8], from: &str, to: &str) {
        assert_eq!(from.len(), to.len());
        patch_entry(archive, from, |header, at| header[at.name..at.name + to.len()].copy_from_slice(to.as_bytes()));
    }

    fn zip_at(dir: &Path, name: &str, archive: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, archive).unwrap();
        path
    }

    /// `[NS-05]`: a `.zip` bundle, stored (as the app exports it) or deflated, is read without being
    /// unpacked or changed. An entry named outside the bundle, a link, an encrypted entry, one too
    /// large whatever its header says, or a path named twice (no copy of it) is said, never
    /// unpacked; none is dropped.
    #[test]
    fn a_zip_bundle_is_read_stored_or_deflated_and_says_every_entry_it_leaves_out() {
        use zip::CompressionMethod::{Deflated, Stored};
        let review = "# Review\n".repeat(50);
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.add_directory("alpha/", zip::write::SimpleFileOptions::default()).unwrap();
        put(&mut zip, "alpha/SPEC.md", b"# Alpha\n", Stored);
        put(&mut zip, "alpha/reports/review.md", review.as_bytes(), Deflated);
        put(&mut zip, "./beta/SPEC.md", b"# Beta\n", Deflated);
        put(&mut zip, "beta/SPEC.md", b"# Beta, again\n", Stored);
        put(&mut zip, "alpha/view.html", b"<p>alpha</p>", Deflated);
        put(&mut zip, "alpha/diagram.png", b"\x89PNG\r\n\x1a\n\xff\x00", Stored);
        put(&mut zip, "alpha/latin1.md", b"caf\xe9", Stored);
        put(&mut zip, "alpha/nul-byte.md", b"# Alpha\x00", Deflated);
        put(&mut zip, "alpha/big.md", &vec![b'a'; MAX_FILE_BYTES as usize + 1], Deflated);
        put(&mut zip, "alpha/liar.md", &vec![b'b'; 600 * 1024], Deflated);
        put(&mut zip, "alpha/secret.md", b"# Secret\n", Stored);
        put(&mut zip, "a/b/c/d/e/f/ok.md", b"six folders deep", Deflated);
        put(&mut zip, "a/b/c/d/e/f/g/deep.md", b"seven folders deep", Deflated);
        put(&mut zip, ".DS_Store", b"\x00\x01", Stored);
        for name in ["../evil.md", "/abs.md", "C:/drive.md", "a\\b.md", "nul.txt", "esc\u{1b}[31m.md"] {
            put(&mut zip, name, b"named oddly", Stored);
        }
        zip.add_symlink("alpha/link.md", "../../etc/passwd", zip::write::SimpleFileOptions::default()).unwrap();
        let mut archive = zip.finish().unwrap().into_inner();
        // Encrypted, as its general-purpose flag says; and a deflated entry whose header says 10 bytes.
        patch_entry(&mut archive, "alpha/secret.md", |header, at| header[at.flags] |= 1);
        patch_entry(&mut archive, "alpha/liar.md", |header, at| {
            // The uncompressed size is 16 bytes after the flags in both headers.
            header[at.flags + 16..at.flags + 20].copy_from_slice(&10u32.to_le_bytes());
        });

        // The archive holds what the test says it does: traversal written raw, both methods.
        let mut written = zip::ZipArchive::new(std::io::Cursor::new(archive.clone())).unwrap();
        let names: Vec<&str> = written.file_names().collect();
        assert!(names.contains(&"../evil.md") && names.contains(&"/abs.md"), "{names:?}");
        let method = |written: &mut zip::ZipArchive<_>, name: &str| written.by_name(name).unwrap().compression();
        assert_eq!(method(&mut written, "alpha/SPEC.md"), Stored);
        assert_eq!(method(&mut written, "alpha/reports/review.md"), Deflated);

        let tmp = tempfile::tempdir().unwrap();
        let path = zip_at(tmp.path(), "bundle.ZIP", &archive);
        let loaded = read_import_source(tmp.path(), &path).unwrap();
        assert_eq!(
            sent(&loaded),
            [
                ("a/b/c/d/e/f/ok.md", "six folders deep"),
                ("alpha/SPEC.md", "# Alpha\n"),
                ("alpha/diagram.png", ""),
                ("alpha/reports/review.md", review.as_str()),
                ("alpha/view.html", "<p>alpha</p>"),
            ]
        );
        assert_eq!(
            left_out(&loaded),
            sorted(vec![
                ("../evil.md", NOT_PLAIN),
                ("/abs.md", NOT_PLAIN),
                ("C:/drive.md", NOT_PLAIN),
                ("a\\b.md", NOT_PLAIN),
                ("esc\u{FFFD}[31m.md", NOT_PLAIN),
                ("nul.txt", RESERVED),
                ("a/b/c/d/e/f/g/deep.md", NESTED),
                ("alpha/big.md", TOO_LARGE),
                ("alpha/liar.md", TOO_LARGE),
                ("alpha/latin1.md", NOT_UTF8_MD),
                ("alpha/link.md", SYMLINK),
                ("alpha/nul-byte.md", NUL_MD),
                ("alpha/secret.md", "encrypted file is not imported"),
                ("beta/SPEC.md", NAMED_TWICE),
            ])
        );
        assert_eq!(loaded.local_warnings, [ONE_OS_FILE]);
        assert_eq!(std::fs::read(&path).unwrap(), archive, "reading the archive changed it");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1, "something was unpacked");
    }

    /// `[NS-05]`: a `.zip` that unpacks past 16 MiB (its files too large to send counted too),
    /// that is itself larger, or whose central directory holds more than 400 records (one name
    /// over and over included) imports nothing.
    #[test]
    fn a_zip_bomb_imports_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let bomb = |parts: usize, part_len: usize| {
            let mut bomb = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            for at in 0..parts {
                put(&mut bomb, &format!("part-{at}.md"), &vec![b'z'; part_len], zip::CompressionMethod::Deflated);
            }
            bomb.finish().unwrap().into_inner()
        };
        // Files each small enough to send, together too much.
        let sendable = bomb(40, MAX_FILE_BYTES as usize);
        assert!(sendable.len() < 1024 * 1024, "the bomb is {} bytes", sendable.len());
        let why = read_import_source(tmp.path(), &zip_at(tmp.path(), "bomb.zip", &sendable)).unwrap_err();
        assert_eq!(why, TOO_MUCH);
        // Files each too large to send: what is read of them before they are left out counts too.
        let too_large = bomb(33, 520 * 1024);
        let why = read_import_source(tmp.path(), &zip_at(tmp.path(), "large.zip", &too_large)).unwrap_err();
        assert_eq!(why, TOO_MUCH);
        let fewer = bomb(31, 520 * 1024);
        let loaded = read_import_source(tmp.path(), &zip_at(tmp.path(), "fewer.zip", &fewer)).unwrap();
        assert_eq!(left_out(&loaded).len(), 31);

        let huge = tmp.path().join("huge.zip");
        std::fs::File::create(&huge).unwrap().set_len(MAX_TOTAL_BYTES + 1).unwrap();
        let why = read_import_source(tmp.path(), &huge).unwrap_err();
        assert_eq!(why, "the .zip archive given to --from is larger than 16 MiB: nothing was imported");

        let mut crowd = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for at in 0..=MAX_ENTRIES {
            put(&mut crowd, &format!("f{at:03}.md"), b"x", zip::CompressionMethod::Stored);
        }
        let mut crowd = crowd.finish().unwrap().into_inner();
        let why = read_import_source(tmp.path(), &zip_at(tmp.path(), "crowd.zip", &crowd)).unwrap_err();
        assert!(why.contains("more than 400 files and folders") && why.contains("nothing was imported"), "{why}");
        // The same 401 records, all named `f000.md`: one entry to the `zip` crate, 401 here.
        let renamed = patch_headers(
            &mut crowd,
            |name| name.starts_with(b"f"),
            |header, at| {
                header[at.name..at.name + 7].copy_from_slice(b"f000.md");
            },
        );
        assert_eq!(renamed, 2 * (MAX_ENTRIES + 1));
        assert_eq!(zip::ZipArchive::new(std::io::Cursor::new(crowd.clone())).unwrap().len(), 1);
        let why = read_import_source(tmp.path(), &zip_at(tmp.path(), "same.zip", &crowd)).unwrap_err();
        assert!(why.contains("more than 400 files and folders") && why.contains("nothing was imported"), "{why}");
    }

    /// `[NS-05]`: a path a `.zip` names more than once, spelled the same or not, is unpacked from
    /// no copy: the `zip` crate would keep the last of the same name and say nothing.
    #[test]
    fn a_zip_path_named_twice_is_imported_from_no_copy() {
        use std::io::Read as _;
        use zip::CompressionMethod::Stored;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        put(&mut zip, "abc/SPEC.md", b"# first", Stored);
        put(&mut zip, "abc/SPEC.zz", b"# last", Stored);
        put(&mut zip, "./beta.md", b"# Beta", Stored);
        put(&mut zip, "beta.md", b"# Beta, again", Stored);
        put(&mut zip, "ok.md", b"# Ok", Stored);
        let mut archive = zip.finish().unwrap().into_inner();
        rename_entry(&mut archive, "abc/SPEC.zz", "abc/SPEC.md");

        let mut written = zip::ZipArchive::new(std::io::Cursor::new(archive.clone())).unwrap();
        assert_eq!(written.len(), 4, "the zip crate sees one abc/SPEC.md");
        let mut last = String::new();
        written.by_name("abc/SPEC.md").unwrap().read_to_string(&mut last).unwrap();
        assert_eq!(last, "# last");

        let tmp = tempfile::tempdir().unwrap();
        let loaded = read_import_source(tmp.path(), &zip_at(tmp.path(), "twice.zip", &archive)).unwrap();
        assert_eq!(sent(&loaded), [("ok.md", "# Ok")]);
        assert_eq!(left_out(&loaded), [("abc/SPEC.md", NAMED_TWICE), ("beta.md", NAMED_TWICE)]);
    }

    /// `[NS-05]`: a `.zip` entry whose mode says link is one, whatever system the archive says made
    /// it; a folder entry named outside the bundle or holding data is said, never passed over.
    #[test]
    fn a_zip_link_or_odd_folder_is_said_whatever_made_the_archive() {
        use zip::CompressionMethod::Stored;
        let options = zip::write::SimpleFileOptions::default();
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.add_directory("alpha/", options).unwrap();
        put(&mut zip, "alpha/SPEC.md", b"# Alpha\n", Stored);
        zip.add_symlink("sym/SPEC.md", "../../etc/passwd", options).unwrap();
        put(&mut zip, "../badx", b"", Stored);
        put(&mut zip, "CONx", b"", Stored);
        put(&mut zip, "alpha/dirx", b"payload", Stored);
        let mut archive = zip.finish().unwrap().into_inner();
        // Made on DOS (version made by 2.0, host 0), its mode a link's all the same.
        patch_entry(&mut archive, "sym/SPEC.md", |header, at| {
            if at.central {
                header[4..6].copy_from_slice(&20u16.to_le_bytes());
                header[38..42].copy_from_slice(&(0o120_777u32 << 16).to_le_bytes());
            }
        });
        rename_entry(&mut archive, "../badx", "../bad/");
        rename_entry(&mut archive, "CONx", "CON/");
        rename_entry(&mut archive, "alpha/dirx", "alpha/dir/");

        let mut written = zip::ZipArchive::new(std::io::Cursor::new(archive.clone())).unwrap();
        assert!(!written.by_name("sym/SPEC.md").unwrap().is_symlink(), "the zip crate sees a DOS link as a file");

        let tmp = tempfile::tempdir().unwrap();
        let loaded = read_import_source(tmp.path(), &zip_at(tmp.path(), "odd.zip", &archive)).unwrap();
        assert_eq!(sent(&loaded), [("alpha/SPEC.md", "# Alpha\n")]);
        assert_eq!(
            left_out(&loaded),
            [
                ("../bad/", NOT_PLAIN),
                ("CON/", RESERVED),
                ("alpha/dir/", "directory entry unexpectedly contains file data"),
                ("sym/SPEC.md", SYMLINK),
            ]
        );
    }

    #[test]
    fn bundle_paths_are_plain_portable_and_shallow() {
        assert_eq!(bundle_path("./././alpha/SPEC.md").unwrap(), "alpha/SPEC.md");
        assert_eq!(bundle_path("a/b/c/d/e/f/x.md").unwrap(), "a/b/c/d/e/f/x.md");
        assert_eq!(bundle_path("console.md").unwrap(), "console.md");
        assert_eq!(bundle_path("com10.md").unwrap(), "com10.md");
        for (raw, why) in [
            ("../evil.md", NOT_PLAIN),
            ("a/../../evil.md", NOT_PLAIN),
            ("/etc/passwd", NOT_PLAIN),
            ("C:\\x.md", NOT_PLAIN),
            ("a//b.md", NOT_PLAIN),
            ("", NOT_PLAIN),
            ("CON", RESERVED),
            ("docs/Aux.md", RESERVED),
            ("lpt9.txt/x.md", RESERVED),
            ("COM1.tar.gz", RESERVED),
            ("a/b/c/d/e/f/g/x.md", NESTED),
        ] {
            assert_eq!(bundle_path(raw), Err(why), "{raw:?}");
        }
    }

    fn item(slug: &str, already_exists: bool, will_import: bool) -> SpecImportItemPreview {
        SpecImportItemPreview {
            slug: slug.to_owned(),
            title: slug.to_uppercase(),
            status: NativeSpecStatus::Active,
            priority: NativeSpecPriority::Medium,
            objective: String::new(),
            criteria_count: 3,
            milestones_count: 2,
            related_files: Vec::new(),
            source_path: format!("{slug}/SPEC.md"),
            already_exists,
            will_import,
            warnings: Vec::new(),
        }
    }

    fn host_unsupported() -> Vec<SpecImportUnsupportedFile> {
        vec![SpecImportUnsupportedFile { path: "alpha/diagram.png".into(), reason: "binary attachment".into() }]
    }

    fn local_unsupported() -> Vec<SpecImportUnsupportedFile> {
        vec![SpecImportUnsupportedFile { path: "alpha/big.md".into(), reason: TOO_LARGE.into() }]
    }

    /// `[NS-05]`: a preview says, for each spec, what importing does with it, its criteria,
    /// milestones and related files; then every file left out, the host's and the reader's alike,
    /// as text and as `--json`; and that nothing was written nor any private history taken.
    #[test]
    fn an_import_preview_says_each_spec_and_every_file_left_out() {
        let preview = SpecImportPreview {
            source_label: "portable bundle".into(),
            specs: vec![
                SpecImportItemPreview {
                    related_files: vec!["alpha/reports/review.md".into(), "alpha/view.html".into()],
                    ..item("alpha", false, true)
                },
                SpecImportItemPreview { warnings: vec!["criterion 2 is empty".into()], ..item("beta", true, true) },
                item("gamma", true, false),
            ],
            unsupported_files: host_unsupported(),
            warnings: Vec::new(),
            skipped_private_history: false,
            total_files_scanned: 5,
            valid: true,
        };
        let merged = with_local_findings(
            BoardReply::NativeSpecImportPreview { preview },
            local_unsupported(),
            vec![ONE_OS_FILE.to_owned()],
        );
        let BoardReply::NativeSpecImportPreview { preview } = &merged else { panic!("{merged:?}") };
        assert_eq!(
            render_spec_import_preview(preview),
            "Import preview [valid] from portable bundle (3 spec(s), 6 file(s) scanned)\n\
             Nothing is imported yet, and the source files stay untouched. Private Board and CF4 Memory history is \
             never imported.\n\
             \x20 [import] alpha — ALPHA (active, 3 criteria, 2 milestones, source: alpha/SPEC.md)\n\
             \x20   related files: alpha/reports/review.md, alpha/view.html\n\
             \x20 [overwrite] beta — BETA (active, 3 criteria, 2 milestones, source: beta/SPEC.md)\n\
             \x20   warning: criterion 2 is empty\n\
             \x20 [skip] gamma — GAMMA (active, 3 criteria, 2 milestones, source: gamma/SPEC.md)\n\
             Unsupported files, not imported (2):\n\
             \x20 - alpha/big.md: file is larger than 512 KiB\n\
             \x20 - alpha/diagram.png: binary attachment\n\
             Warnings:\n\
             \x20 - 1 operating-system file(s) (.DS_Store, Thumbs.db) in the source are not imported\n"
        );
        let json = crate::json_of(&merged);
        for says in ["alpha/big.md", "alpha/diagram.png", ONE_OS_FILE, "\"totalFilesScanned\": 6"] {
            assert!(json.contains(says), "--json lacks {says:?}:\n{json}");
        }
        let found = SpecImportPreview { skipped_private_history: true, ..preview.clone() };
        assert!(render_spec_import_preview(&found).contains(
            "Private Board and CF4 Memory history is never imported: what the source holds of it is left out.\n"
        ));
    }

    #[test]
    fn an_import_result_says_what_it_did_and_every_file_left_out() {
        let result = SpecImportResult {
            imported_slugs: vec!["alpha".into()],
            skipped_slugs: vec!["gamma".into()],
            overwritten_slugs: vec!["beta".into()],
            warnings: Vec::new(),
            unsupported_files: host_unsupported(),
        };
        let merged = with_local_findings(BoardReply::NativeSpecImportApply { result }, local_unsupported(), Vec::new());
        let BoardReply::NativeSpecImportApply { result } = &merged else { panic!("{merged:?}") };
        assert_eq!(
            render_spec_import_apply(result),
            "Imported 1 spec(s), overwritten 1, skipped 1.\n\
             \x20 Imported: alpha\n\
             \x20 Overwritten: beta\n\
             \x20 Skipped: gamma\n\
             The source files are left untouched, and no private Board or CF4 Memory history was imported.\n\
             Unsupported files, not imported (2):\n\
             \x20 - alpha/big.md: file is larger than 512 KiB\n\
             \x20 - alpha/diagram.png: binary attachment\n"
        );
        assert!(crate::json_of(&merged).contains("alpha/big.md"));
        // Any other reply is as it came.
        let other = BoardReply::NativeSpecs { specs: Vec::new() };
        assert_eq!(with_local_findings(other.clone(), local_unsupported(), vec!["w".into()]), other);
    }

    /// `[NS-05]`: the import tools take no field but those they list, at the root and in each file;
    /// `null` is no value; and no refusal repeats what was given.
    #[test]
    fn the_import_tools_read_strictly_and_never_repeat_what_was_given() {
        const CANARY: &str = "PRIVATE_CANARY";
        for tool in ["spec_import_preview", "spec_import_apply"] {
            let schema = tool_schema(tool);
            assert_eq!(schema["inputSchema"]["additionalProperties"], json!(false), "{tool}");
            assert_eq!(schema["inputSchema"]["properties"]["files"]["items"]["additionalProperties"], json!(false));

            let read = call_for(
                tool,
                &json!({
                    "source": "portableBundle",
                    "files": [{ "path": "alpha/SPEC.md", "content": "# Alpha" }, { "path": "alpha/x.png", "content": "" }],
                    "collision": "overwriteExisting",
                    "slugs": ["alpha", "alpha", "beta"]
                }),
            )
            .unwrap();
            let source = SpecImportSource::PortableBundle {
                files: vec![
                    SpecExportFile { path: "alpha/SPEC.md".into(), content: "# Alpha".into() },
                    SpecExportFile { path: "alpha/x.png".into(), content: String::new() },
                ],
            };
            let (collision, slugs) =
                (SpecImportCollisionPolicy::OverwriteExisting, vec!["alpha".into(), "beta".into()]);
            assert_eq!(
                read,
                if tool == "spec_import_preview" {
                    BoardCall::NativeSpecImportPreview { source, collision, slugs }
                } else {
                    BoardCall::NativeSpecImportApply { source, collision, slugs }
                }
            );
            let legacy = call_for(tool, &Value::Null).unwrap();
            assert!(
                matches!(
                    legacy,
                    BoardCall::NativeSpecImportPreview { source: SpecImportSource::LegacyFolder { folder: None }, .. }
                        | BoardCall::NativeSpecImportApply {
                            source: SpecImportSource::LegacyFolder { folder: None },
                            ..
                        }
                ),
                "{legacy:?}"
            );

            let bundle = |files: Value| json!({ "source": "portableBundle", "files": files });
            for (given, code, says) in [
                (
                    json!({ CANARY: 1 }),
                    CatalogError::INVALID_ARGUMENT,
                    "takes no field but collision, files, folder, slugs, source",
                ),
                (json!(CANARY), CatalogError::INVALID_ARGUMENT, "must be an object, not string"),
                (json!({ "source": null }), CatalogError::INVALID_ARGUMENT, "not null (leave it out for none)"),
                (json!({ "source": CANARY }), CatalogError::INVALID_ARGUMENT, "must be legacyFolder or portableBundle"),
                (json!({ "folder": null }), CatalogError::INVALID_ARGUMENT, "not null (leave it out for none)"),
                (
                    json!({ "folder": "../PRIVATE_CANARY" }),
                    CatalogError::INVALID_ARGUMENT,
                    "cannot contain `.` or `..`",
                ),
                (json!({ "collision": null }), CatalogError::INVALID_ARGUMENT, "not null (leave it out for none)"),
                (
                    json!({ "collision": CANARY }),
                    CatalogError::INVALID_ARGUMENT,
                    "skipExisting (skip) or overwriteExisting",
                ),
                (json!({ "slugs": null }), CatalogError::INVALID_ARGUMENT, "not null (leave it out for none)"),
                (json!({ "slugs": [null] }), CatalogError::INVALID_ARGUMENT, "each item must be a string, not null"),
                (json!({ "slugs": ["PRIVATE_CANARY/x"] }), CatalogError::INVALID_ARGUMENT, "path separators"),
                (json!({ "files": [] }), CatalogError::INVALID_ARGUMENT, "only allowed when source is portableBundle"),
                (json!({ "source": "portableBundle" }), CatalogError::MISSING_ARGUMENT, "needs files"),
                (
                    json!({ "source": "portableBundle", "files": [], "folder": ".specs" }),
                    CatalogError::INVALID_ARGUMENT,
                    "only allowed when source is legacyFolder",
                ),
                (bundle(Value::Null), CatalogError::INVALID_ARGUMENT, "not null (leave it out for none)"),
                (bundle(json!([null])), CatalogError::INVALID_ARGUMENT, "each item must be an object, not null"),
                (
                    bundle(json!([{ "path": "a.md", "content": "x", CANARY: 1 }])),
                    CatalogError::INVALID_ARGUMENT,
                    "an item has a field other than path, content",
                ),
                (
                    bundle(json!([{ "path": "a.md", "content": null }])),
                    CatalogError::INVALID_ARGUMENT,
                    "content must be a string, not null",
                ),
                (bundle(json!([{ "path": "a.md" }])), CatalogError::INVALID_ARGUMENT, "each item needs content"),
                (bundle(json!([{ "content": CANARY }])), CatalogError::INVALID_ARGUMENT, "each item needs path"),
                (
                    bundle(json!([{ "path": "../PRIVATE_CANARY.md", "content": CANARY }])),
                    CatalogError::INVALID_ARGUMENT,
                    "an item's path must be a plain relative path",
                ),
                (
                    bundle(json!([{ "path": "  ", "content": "x" }])),
                    CatalogError::INVALID_ARGUMENT,
                    "an item's path must be a plain relative path",
                ),
            ] {
                let refused = call_for(tool, &given).unwrap_err();
                assert_eq!(refused.code, code, "{tool} {given}: {}", refused.message);
                assert!(refused.message.contains(says), "{tool} {given}: {}", refused.message);
                assert!(!refused.message.contains(CANARY), "{tool} repeats what was given: {}", refused.message);
            }
        }
    }
}
